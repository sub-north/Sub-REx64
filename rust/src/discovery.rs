use crate::snapshot::Repo;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::LazyLock,
};
pub static WORDS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("messages.json")).expect("static text resources")
});
const AGENT_DIRECTORIES: &[&str] = &[
    ".claude", ".codex", ".cursor", ".gemini", ".windsurf", ".roo", ".cline",
    ".clinerules", ".continue", ".aider", ".agents", ".opencode", ".kiro",
    ".amazonq", ".junie", ".qwen",
];
const AGENT_FILES: &[&str] = &[
    "claude.md", "claude.local.md", "agents.md", "agents.override.md", "agent.md",
    "gemini.md", "qwen.md", ".cursorrules", ".windsurfrules", ".clinerules",
    ".roomodes", ".goosehints", ".mcp.json", ".aider.conf.yml", "opencode.json",
    "opencode.jsonc",
];
const TOP_TOOL_DIRECTORIES: &[&str] = &[
    ".github", ".gitlab", ".gitea", ".forgejo", ".circleci", ".buildkite",
    ".woodpecker", ".vscode", ".idea", ".zed", ".devcontainer", ".husky",
    ".githooks", ".lefthook",
];
const TOP_TOOL_FILES: &[&str] = &[
    ".gitlab-ci.yml", ".travis.yml", "appveyor.yml", ".appveyor.yml",
    "azure-pipelines.yml", "bitbucket-pipelines.yml", ".drone.yml",
    ".woodpecker.yml", ".woodpecker.yaml", ".gitpod.yml", ".devcontainer.json",
    "jenkinsfile", ".pre-commit-config.yaml", ".pre-commit-config.yml",
    "lefthook.yml", "lefthook.yaml", "lefthook.toml", "lefthook.json",
    ".lefthook.yml", ".lefthook.yaml", ".lefthook.toml", ".lefthook.json",
];
pub(crate) fn acted_on(path: &str) -> bool {
    let parts: Vec<String> = path
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if parts.is_empty() {
        return false;
    }
    let last = parts.last().unwrap().as_str();
    if AGENT_FILES.contains(&last)
        || parts[..parts.len() - 1]
            .iter()
            .any(|part| AGENT_DIRECTORIES.contains(&part.as_str()))
    {
        return true;
    }
    if parts.len() == 1 {
        TOP_TOOL_FILES.contains(&last)
    } else {
        TOP_TOOL_DIRECTORIES.contains(&parts[0].as_str())
    }
}
fn parent(s: &str) -> &str {
    s.rsplit_once('/').map_or("", |(p, _)| p)
}
fn modules(repo: &Repo) -> (BTreeMap<String, Vec<String>>, HashMap<String, String>) {
    let packages: BTreeSet<_> = repo
        .rows
        .iter()
        .filter(|r| r.path.ends_with("/__init__.py"))
        .map(|r| parent(&r.path))
        .collect();
    let mut modules = BTreeMap::<String, Vec<String>>::new();
    let mut names = HashMap::new();
    for r in repo.rows.iter().filter(|r| r.facts.is_some()) {
        let path = r.path.rsplit_once('.').unwrap().0;
        let mut dir = parent(path);
        while !dir.is_empty() && packages.contains(dir) {
            dir = parent(dir);
        }
        let mut options = vec![path.strip_prefix("src/").unwrap_or(path)];
        if dir != parent(path) {
            options.push(path[dir.len()..].trim_start_matches('/'));
        }
        for opt in options {
            let name = opt
                .strip_suffix("/__init__")
                .unwrap_or(opt)
                .replace('/', ".");
            if name.is_empty() || name == "__init__" {
                continue;
            }
            names.entry(r.path.clone()).or_insert_with(|| name.clone());
            let files = modules.entry(name).or_default();
            if !files.contains(&r.path) {
                files.push(r.path.clone());
            }
        }
    }
    (modules, names)
}
pub fn discover(repo: &Repo) -> Value {
    let (modules, names) = modules(repo);
    let roots: BTreeSet<_> = modules
        .keys()
        .filter_map(|name| name.split('.').next())
        .collect();
    let mut groups = serde_json::Map::new();
    let mut docs = vec![];
    let mut tests = vec![];
    let mut tools: Vec<String> = vec![];
    let mut symbols = vec![];
    let mut imports = vec![];
    let mut regs = vec![];
    let mut risks = vec![];
    let mut candidates = vec![];
    let mut hints = vec![];
    let mut suffixes = BTreeSet::new();
    let mut total = 0;
    let inventory = repo.inventory();
    let scripts = repo
        .rows
        .iter()
        .find(|r| r.path == "pyproject.toml")
        .and_then(|f| f.text.as_deref())
        .unwrap_or("");
    let metadata = toml::from_str::<toml::Table>(scripts).unwrap_or_default();
    let cli: BTreeSet<_> = metadata
        .get("project")
        .and_then(|t| t.get("scripts"))
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|t| t.values())
        .filter_map(|v| v.as_str()?.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    for e in &repo.rows {
        let path = &e.path;
        let base = path.rsplit('/').next().unwrap().to_ascii_lowercase();
        if docs.len() < 12
            && e.bytes <= 262144
            && ["readme", "getting_started", "getting-started"]
                .iter()
                .any(|s| base.starts_with(s))
        {
            docs.push(json!({"path":path,"excerpt":e.text.as_deref().unwrap_or_default().replace("\r\n","\n").chars().take(4000).collect::<String>()}));
        }
        if e.test {
            tests.push(path)
        }
        if !e.source {
            continue;
        }
        total += e.lines;
        let parts: Vec<_> = path.split('/').take(3).collect();
        let group = if parts.len() > 2 {
            parts[..2].join("/")
        } else {
            parts[0].to_string()
        };
        let lines = groups.entry(group).or_insert(json!(0));
        *lines = json!(lines.as_u64().unwrap() + e.lines as u64);
        if !matches!(e.ext.as_str(), ".py" | ".pyi") {
            suffixes.insert(e.ext.as_str());
        }
        let Some(f) = &e.facts else { continue };
        let tagged = |row: &Value| {
            let mut result = json!({"path":path});
            result
                .as_object_mut()
                .unwrap()
                .extend(row.as_object().unwrap().clone());
            result
        };
        symbols.extend(f.symbols.iter().map(tagged));
        regs.extend(f.registrations.iter().map(tagged));
        let module = names.get(path).map_or("", String::as_str);
        if f.main || cli.contains(module) {
            candidates.push(json!({"path":path,"reason":if f.main{"Python __main__ guard"}else{"pyproject.toml [project.scripts]"}}));
            if hints.len() < 40 {
                let argv = if !module.is_empty() && f.imports.iter().any(|i| i["level"] != 0) {
                    json!(["python", "-B", "-m", module, "--help"])
                } else {
                    json!(["python", "-B", path, "--help"])
                };
                hints.push(json!({"path":path,"argv":argv,"authorization_required":true,"executed":false,"reason":"Review this entrypoint and authorize its argv before execution. Module invocation may require installing the project. --help support is unverified and may have import-time side effects."}));
            }
        }
        for row in &f.imports {
            let raw = row["module"].as_str().unwrap_or_default();
            let level = row["level"].as_u64().unwrap_or(0) as usize;
            let resolved = if level == 0 {
                raw.to_owned()
            } else {
                let mut parts: Vec<_> = module.split('.').collect();
                if !matches!(base.as_str(), "__init__.py" | "__init__.pyi") {
                    parts.pop();
                }
                if level > parts.len() {
                    String::new()
                } else {
                    parts.truncate(parts.len() - level + 1);
                    if !raw.is_empty() {
                        parts.push(raw)
                    }
                    parts.join(".")
                }
            };
            let mut targets: BTreeSet<_> = modules.get(&resolved).into_iter().flatten().collect();
            let mut unknown = vec![];
            for symbol in row["names"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let child = if resolved.is_empty() {
                    symbol.to_string()
                } else {
                    format!("{resolved}.{symbol}")
                };
                if let Some(paths) = modules.get(&child) {
                    targets.extend(paths)
                } else if raw.is_empty() && level > 0 && symbol != "*" {
                    unknown.push(symbol)
                }
            }
            let local = level > 0 || roots.contains(resolved.split('.').next().unwrap());
            let mut item = tagged(row);
            item["resolved_module"] = json!(resolved);
            item["local_targets"] = json!(targets);
            item["local"] = json!(local);
            if local && (targets.is_empty() || !unknown.is_empty()) {
                let mut risk = item.clone();
                risk["kind"] = json!("unresolved_local_import");
                risk["unresolved_names"] = json!(unknown);
                risk["review_required"] = json!(true);
                risk["reason"] = json!(
                    "No static module target, or an imported name may be a missing submodule. Re-exports, namespace packages, native extensions and dynamic registration require review."
                );
                risks.push(risk);
            }
            imports.push(item);
        }
    }
    tools = repo
        .rows
        .iter()
        .filter(|e| !e.test && acted_on(&e.path))
        .map(|e| e.path.clone())
        .collect();
    tools.sort();
    let mut groups: Vec<_> = groups
        .into_iter()
        .map(|(path, lines)| json!({"path":path,"lines":lines}))
        .collect();
    groups.sort_by_key(|r| std::cmp::Reverse(r["lines"].as_u64()));
    let mut limits = WORDS["discovery_limits"].as_array().unwrap().clone();
    let js = crate::node::append(repo, &mut imports, &mut risks);
    if !js.is_empty() {
        suffixes.retain(|s| !js.contains(s));
        limits.push(json!(format!("TypeScript and JavaScript source of a Node package (a package.json above it) is read for its imports alone (static_evidence.imports, import_risks); no symbol, registration or entrypoint of it is found: {}",js.into_iter().collect::<Vec<_>>().join(", "))));
    }
    if !suffixes.is_empty() {
        limits.push(json!(format!(
            "Non-Python source is inventoried only; no semantic analysis: {}",
            suffixes.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    if !repo.omitted.is_empty() {
        limits.push(json!(format!(
            "Not inspected, measured or rewritten (kept unchanged): {}",
            repo.omitted.iter().cloned().collect::<Vec<_>>().join(", ")
        )));
    }
    let mut result = json!({"schema_version":1,"operation":"capability_discovery","root":repo.root,"git_head":repo.head,
        "complete":repo.warnings.is_empty(),"warnings":repo.warnings,"source_files":inventory.as_object().unwrap().len(),"source_lines":total,
        "inventory":inventory,"tool_files":tools,"test_files":tests,"groups":groups,"evidence":docs,"requires_agent_mapping":true,
        "static_evidence":{"symbols":symbols,"imports":imports,"registrations":regs},"entrypoints":{"selected":[],"candidates":candidates},
        "smoke_hints":hints,"import_risks":risks,"next_step":WORDS["next_step"],"limitations":limits});
    if !repo.notes.is_empty() {
        result["notes"] = json!(repo.notes)
    }
    result
}
