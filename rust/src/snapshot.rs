use crate::{
    analysis::Snapshot,
    syntax::{self, Facts},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path},
    process::Command,
};
pub fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
pub struct Entry {
    pub path: String,
    pub sha: String,
    pub bytes: usize,
    pub text: Option<String>,
    pub lines: usize,
    pub kind: &'static str,
    pub source: bool,
    pub test: bool,
    pub facts: Option<Facts>,
    pub ext: String,
}
pub struct Repo {
    pub rows: Vec<Entry>,
    pub root: String,
    pub scope: String,
    pub head: Option<String>,
    pub warnings: Vec<String>,
    pub omitted: BTreeSet<String>,
    pub notes: Vec<String>,
}
pub fn quote(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    format!(
        "{q}{}{q}",
        s.replace('\\', "\\\\")
            .replace(q, &format!("\\{q}"))
            .replace('\t', "\\t")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    )
}
const SKIP: &[&str] = &[
    ".git",
    ".nanolize",
    ".lma",
    "graphify-out",
    ".codegraph",
    ".ua",
    ".understand-anything",
    ".venv",
    "venv",
    "env",
    "node_modules",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "dist",
    "build",
    "vendor",
    ".next",
    ".tox",
    ".nox",
    "site-packages",
    "target",
];
const EXT: &[&str] = &[
    "cu", "cuh", "cc", "cxx", "hxx", "css", "bash", "py", "pyi", "js", "jsx", "ts", "tsx", "mjs",
    "cjs", "go", "rs", "c", "h", "cpp", "hpp", "java", "kt", "rb", "sh", "metal",
];
fn is_test(path: &str, name: &str) -> bool {
    path.split('/').any(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "test" | "tests" | "tests-unit" | "fixtures" | "__tests__" | "testdata" | "spec"
        )
    }) || name.contains(".test.")
        || name.contains(".spec.")
        || name == "conftest.py"
        || [
            "_test.py",
            "_test.go",
            "_spec.rb",
            "Test.java",
            "Tests.java",
            "Test.kt",
            "_test.cc",
            "_test.cpp",
            "_unittest.cc",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}
fn kind(path: &str, name: &str, ext: &str) -> &'static str {
    if is_test(path, name) || name.starts_with("test_") {
        return "test";
    }
    if matches!(
        name,
        "pyproject.toml"
            | "setup.py"
            | "setup.cfg"
            | "Pipfile"
            | "Pipfile.lock"
            | "poetry.lock"
            | "uv.lock"
            | "package.json"
            | "package-lock.json"
            | "npm-shrinkwrap.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lock"
            | "bun.lockb"
            | "Cargo.toml"
            | "Cargo.lock"
            | "go.mod"
            | "go.sum"
            | "pytest.ini"
            | "tox.ini"
            | "Makefile"
            | "justfile"
            | ".python-version"
            | ".node-version"
            | ".nvmrc"
            | ".tool-versions"
    ) || (name.starts_with("requirements") && matches!(ext, "txt" | "in"))
    {
        return "dependency";
    }
    if EXT.contains(&ext) {
        "source"
    } else {
        "other"
    }
}
fn decode(bytes: &[u8], py: bool) -> Option<String> {
    if py {
        static CODING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?m)^[ \t]*#.*?coding[:=]\s*([-\w.]+)").unwrap()
        });
        let start = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
        if let Some(c) = CODING.captures(&start.lines().take(2).collect::<Vec<_>>().join("\n")) {
            let enc = encoding_rs::Encoding::for_label(c[1].as_bytes())?;
            let (text, _, err) = enc.decode(bytes);
            return (!err).then(|| text.into_owned());
        }
    }
    let bytes = if py {
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
    } else {
        bytes
    };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}
fn git_head(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.fsmonitor=false",
            "rev-parse",
            "--verify",
            "HEAD",
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}
fn private(name: &str) -> bool {
    SKIP.contains(&name)
        || name.starts_with(".nanolize-")
        || name.starts_with(".nanolize.")
        || name.starts_with(".lma-")
}
pub fn read(root: &Path, scope: &str) -> Result<Repo> {
    let sub = Path::new(scope);
    ensure!(
        !scope.is_empty()
            && sub
                .components()
                .all(|p| matches!(p, Component::Normal(_) | Component::CurDir)),
        "Scope must stay inside the repository"
    );
    let start = root.join(sub);
    let mut segment = root.to_path_buf();
    for part in sub.components() {
        segment.push(part);
        ensure!(
            fs::symlink_metadata(&segment)?.file_attributes() & 0x400 == 0,
            "Linked scope is not supported"
        );
    }
    ensure!(
        start.is_dir() && start.canonicalize()?.starts_with(root.canonicalize()?),
        "Missing or external scope"
    );
    let mut repo = Repo {
        rows: vec![],
        root: root.to_string_lossy().into_owned(),
        scope: scope.replace('\\', "/"),
        head: git_head(root),
        warnings: vec![],
        omitted: BTreeSet::new(),
        notes: vec![],
    };
    let mut paths = vec![];
    let walker = ignore::WalkBuilder::new(&start)
        .hidden(false)
        .follow_links(false)
        .git_global(false)
        .ignore(false)
        .filter_entry(|e| {
            !(e.file_type().is_some_and(|t| t.is_dir())
                && private(&e.file_name().to_string_lossy().to_ascii_lowercase()))
        })
        .build();
    for item in walker {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                repo.warnings.push(e.to_string());
                continue;
            }
        };
        let p = item.path();
        let rel = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
        if rel.split('/').any(|s| private(&s.to_ascii_lowercase())) {
            continue;
        }
        let meta = fs::symlink_metadata(p)?;
        if meta.file_attributes() & 0x400 != 0 {
            repo.warnings.push(format!("Skipped linked path: {rel}"));
            continue;
        }
        if meta.is_dir() {
            for skip in ["build", "dist", "env", "target", "vendor", ".next"] {
                if p.join(skip).is_dir() {
                    repo.omitted.insert(if rel.is_empty() {
                        skip.to_string()
                    } else {
                        format!("{rel}/{skip}")
                    });
                }
            }
        } else if meta.is_file() {
            paths.push(rel)
        }
        if paths.len() > 100000 {
            repo.warnings.push("File inventory limit exceeded".into());
            break;
        }
    }
    if repo.head.is_some() {
        paths.sort()
    } else {
        paths.sort_by(|a, b| {
            let key = |s: &str| {
                s.rsplit_once('/')
                    .map_or(String::new(), |(dir, _)| dir.to_string())
            };
            key(a).cmp(&key(b)).then(a.cmp(b))
        });
    }
    let mut bytes = 0;
    let mut count = 0;
    for path in paths {
        let name = path.rsplit('/').next().unwrap();
        let file = root.join(&path);
        let ext = file
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let kind = kind(&path, name, &ext);
        if kind != "other" {
            count += 1
        }
        let size = fs::metadata(&file)?.len();
        if count > 10000 || bytes + size > 128 * 1024 * 1024 {
            repo.warnings
                .push("Inspection exceeds 10,000 files or 128 MiB. Narrow the scope.".to_owned());
            break;
        }
        bytes += size;
        let mut raw = vec![];
        fs::File::open(&file)?
            .take(size + 1)
            .read_to_end(&mut raw)?;
        ensure!(
            raw.len() as u64 == size,
            "File changed while scanning {path}"
        );
        let py = matches!(ext.as_str(), "py" | "pyi");
        let text = decode(&raw, py);
        let facts = if py {
            let parsed = text
                .as_ref()
                .ok_or_else(|| "UnicodeDecodeError".to_owned())
                .and_then(|t| syntax::parse(&t.replace("\r\n", "\n"), &path));
            match parsed {
                Ok(f) => Some(f),
                Err(reason) => {
                    repo.warnings
                        .push(format!("Python analysis unavailable for {path}: {reason}"));
                    None
                }
            }
        } else {
            None
        };
        let nested = name.starts_with("test_")
            && path.contains('/')
            && !is_test(&path, name)
            && !facts.as_ref().is_some_and(|f| {
                f.imports.iter().any(|i| {
                    matches!(
                        i["module"].as_str().unwrap_or("").split('.').next(),
                        Some("pytest" | "unittest")
                    )
                })
            });
        let test = kind == "test" && !nested;
        let source = (kind == "source" || nested && EXT.contains(&ext.as_str()))
            && name != "noxfile.py"
            && !path.split('/').any(|s| {
                matches!(
                    s,
                    ".github"
                        | ".claude"
                        | ".agents"
                        | ".devcontainer"
                        | ".codex"
                        | ".vscode"
                        | ".gitlab"
                )
            });
        let lines = raw.iter().filter(|&&v| v == b'\n').count()
            + usize::from(!raw.is_empty() && !raw.ends_with(b"\n"));
        let ext = if ext.is_empty() {
            "(none)".into()
        } else {
            format!(".{ext}")
        };
        repo.rows.push(Entry {
            path,
            sha: sha(&raw),
            bytes: raw.len(),
            text,
            lines,
            kind,
            source,
            test,
            facts,
            ext,
        });
    }
    Ok(repo)
}
impl Repo {
    pub fn snapshot(&self) -> Result<Snapshot> {
        let rows:Vec<_>=self.rows.iter().map(|f|{
            let mut v=json!({"path":f.path,"quoted":quote(&f.path),"source":f.kind=="source","lines":f.lines,"extension":f.ext});
            if let Some(a)=&f.facts{v["imports"]=json!(a.imports);v["functions"]=json!(a.functions)}
            v
        }).collect();
        Ok(serde_json::from_value(
            json!({"root":self.root,"scope":self.scope,"git_head":self.head,"complete":self.warnings.is_empty(),"warnings":self.warnings,"unmeasured":self.omitted,"notes":self.notes,"files":rows}),
        )?)
    }
    pub fn inventory(&self) -> Value {
        Value::Object(
            self.rows
                .iter()
                .filter(|e| e.source)
                .map(|e| (e.path.clone(), json!({"lines":e.lines,"sha256":e.sha})))
                .collect(),
        )
    }
}
