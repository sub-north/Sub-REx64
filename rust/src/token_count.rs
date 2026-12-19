use crate::{absolute, flag, positional, print_json};
use anyhow::{Result, anyhow, bail};
use encoding_rs::Encoding;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_FILES: usize = 10000;
const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MESSAGES: usize = 40;
const CONTROL: &str = ".nanolize-rewrite";
const VERIFIER_FILES: &str = "verifier-files.json";
const REPORT_MAPPING: &str = "nanolize-report-mapping.json";

const SKIP_DIRS: &[&str] = &[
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

const SOURCE_SUFFIXES: &[&str] = &[
    ".cu", ".cuh", ".cc", ".cxx", ".hxx", ".css", ".bash", ".py", ".pyi", ".js", ".jsx", ".ts",
    ".tsx", ".mjs", ".cjs", ".go", ".rs", ".c", ".h", ".cpp", ".hpp", ".java", ".kt", ".rb",
    ".sh", ".metal",
];

fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name) || name == ".nanolize" || name == ".lma" || name.starts_with(".nanolize-")
}

fn suffix(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rfind('.') {
        // PurePosixPath: a leading dot alone is a name, not a suffix, and a trailing dot is none.
        Some(index) if index > 0 && index + 1 < base.len() => base[index..].to_lowercase(),
        _ => String::new(),
    }
}

fn is_source(name: &str) -> bool {
    SOURCE_SUFFIXES.contains(&suffix(name).as_str())
}

fn expand_user(path: &str) -> String {
    if path == "~" || path.starts_with("~/") || path.starts_with("~\\") {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let home = home.to_string_lossy();
            return format!("{}{}", home, &path[1..]);
        }
    }
    path.to_owned()
}

struct Walked {
    names: Vec<String>,
    left_out: Vec<String>,
    warnings: Vec<String>,
}

fn io_error_name(error: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match error.kind() {
        PermissionDenied => "PermissionError",
        NotFound => "FileNotFoundError",
        AlreadyExists => "FileExistsError",
        NotADirectory => "NotADirectoryError",
        IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

fn visit(base: &Path, prefix: &str, out: &mut Walked) {
    let entries = match fs::read_dir(base) {
        Ok(entries) => entries,
        Err(error) => {
            out.warnings.push(format!(
                "Cannot enumerate directory: {}: {}",
                base.to_string_lossy(),
                io_error_name(&error)
            ));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                out.warnings.push(format!(
                    "Cannot enumerate directory: {}: {}",
                    base.to_string_lossy(),
                    io_error_name(&error)
                ));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) => {
                // The entry was listed and vanished (or could not be inspected).
                // os.walk puts it among files, and _files leaves it out when it is no file.
                let _ = error;
                out.left_out.push(rel);
                continue;
            }
        };
        let is_symlink = meta.file_type().is_symlink();
        let target = fs::metadata(&path).ok();
        let listed_as_directory = meta.is_dir() || (is_symlink && target.as_ref().is_some_and(|m| m.is_dir()));
        if listed_as_directory {
            if is_skipped_dir(&name) || is_symlink {
                out.left_out.push(format!("{rel}/"));
            } else {
                visit(&path, &rel, out);
            }
        } else {
            let regular = target.as_ref().is_some_and(|m| m.is_file());
            if is_skipped_dir(&name) || rel == REPORT_MAPPING || is_symlink || !regular {
                out.left_out.push(rel);
            } else {
                out.names.push(rel);
            }
        }
    }
}

fn walk(root: &Path) -> Walked {
    let mut out = Walked {
        names: Vec::new(),
        left_out: Vec::new(),
        warnings: Vec::new(),
    };
    visit(root, "", &mut out);
    out.names.sort();
    out.left_out.sort();
    out
}

fn splitlines_len(data: &[u8]) -> usize {
    let mut lines = 0;
    let mut i = 0;
    let len = data.len();
    while i < len {
        while i < len && data[i] != b'\n' && data[i] != b'\r' {
            i += 1;
        }
        if i < len {
            if data[i] == b'\r' && i + 1 < len && data[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        }
        lines += 1;
    }
    lines
}

#[derive(Clone, Copy)]
enum Codec {
    Utf8,
    Utf8Sig,
    Latin1,
    Ascii,
    Utf16Le,
    Utf16Be,
    Other(&'static Encoding),
}

fn clean_label(raw: &str) -> String {
    raw.to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn parse_codec(raw: &str) -> Option<Codec> {
    let key = clean_label(raw);
    match key.as_str() {
        "utf8" => return Some(Codec::Utf8),
        "utf8sig" => return Some(Codec::Utf8Sig),
        "latin1" | "latin" | "l1" | "iso88591" | "iso8859" | "8859" | "cp819" | "ibm819"
        | "csisolatin1" | "isolatin1" => return Some(Codec::Latin1),
        "ascii" | "usascii" | "646" | "us" | "ansix341968" | "iso646us" | "csascii" => {
            return Some(Codec::Ascii)
        }
        "utf16le" => return Some(Codec::Utf16Le),
        "utf16be" => return Some(Codec::Utf16Be),
        "cp1252" | "windows1252" => return Some(Codec::Other(encoding_rs::WINDOWS_1252)),
        "cp1250" | "windows1250" => return Some(Codec::Other(encoding_rs::WINDOWS_1250)),
        "cp1251" | "windows1251" => return Some(Codec::Other(encoding_rs::WINDOWS_1251)),
        "cp1253" | "windows1253" => return Some(Codec::Other(encoding_rs::WINDOWS_1253)),
        "cp1254" | "windows1254" => return Some(Codec::Other(encoding_rs::WINDOWS_1254)),
        "cp1255" | "windows1255" => return Some(Codec::Other(encoding_rs::WINDOWS_1255)),
        "cp1256" | "windows1256" => return Some(Codec::Other(encoding_rs::WINDOWS_1256)),
        "cp1257" | "windows1257" => return Some(Codec::Other(encoding_rs::WINDOWS_1257)),
        "cp1258" | "windows1258" => return Some(Codec::Other(encoding_rs::WINDOWS_1258)),
        _ => {}
    }
    Encoding::for_label(raw.trim().as_bytes()).map(Codec::Other)
}

fn decode_with(codec: Codec, data: &[u8]) -> Result<String, &'static str> {
    match codec {
        Codec::Utf8 => std::str::from_utf8(data)
            .map(str::to_owned)
            .map_err(|_| "UnicodeDecodeError"),
        Codec::Utf8Sig => {
            let body = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
            std::str::from_utf8(body)
                .map(str::to_owned)
                .map_err(|_| "UnicodeDecodeError")
        }
        Codec::Latin1 => Ok(data.iter().map(|&byte| byte as char).collect()),
        Codec::Ascii => {
            if data.iter().all(|&byte| byte < 0x80) {
                Ok(data.iter().map(|&byte| byte as char).collect())
            } else {
                Err("UnicodeDecodeError")
            }
        }
        Codec::Utf16Le | Codec::Utf16Be => {
            let little = matches!(codec, Codec::Utf16Le);
            let body = if data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe && !little {
                &data[2..]
            } else if data.len() >= 2 && data[0] == 0xfe && data[1] == 0xff && little {
                &data[2..]
            } else {
                data
            };
            if body.len() % 2 != 0 {
                return Err("UnicodeDecodeError");
            }
            let units: Vec<u16> = body
                .chunks_exact(2)
                .map(|pair| {
                    if little {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            let mut text = String::new();
            for decoded in char::decode_utf16(units) {
                match decoded {
                    Ok(ch) => text.push(ch),
                    Err(_) => return Err("UnicodeDecodeError"),
                }
            }
            Ok(text)
        }
        Codec::Other(encoding) => {
            let (text, _, had_errors) = encoding.decode(data);
            if had_errors {
                Err("UnicodeDecodeError")
            } else {
                Ok(text.into_owned())
            }
        }
    }
}

static COOKIE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t\x0c]*#.*?coding[:=][ \t]*([A-Za-z0-9_.-]+)").expect("cookie pattern")
});

fn normalize_cookie(orig: &str) -> String {
    let enc: String = orig.chars().take(12).collect::<String>().to_lowercase().replace('_', "-");
    if enc == "utf-8" || enc.starts_with("utf-8-") {
        return "utf-8".into();
    }
    if enc == "latin-1"
        || enc == "iso-8859-1"
        || enc == "iso-latin-1"
        || enc.starts_with("latin-1-")
        || enc.starts_with("iso-8859-1-")
        || enc.starts_with("iso-latin-1-")
    {
        return "iso-8859-1".into();
    }
    orig.to_owned()
}

fn read_line<'a>(data: &'a [u8], pos: &mut usize) -> &'a [u8] {
    if *pos >= data.len() {
        return &[];
    }
    let start = *pos;
    while *pos < data.len() {
        let byte = data[*pos];
        *pos += 1;
        if byte == b'\n' {
            break;
        }
    }
    &data[start..*pos]
}

fn blank_line(line: &[u8]) -> bool {
    let mut i = 0;
    while i < line.len() && matches!(line[i], b' ' | b'\t' | b'\x0c') {
        i += 1;
    }
    i >= line.len() || matches!(line[i], b'#' | b'\r' | b'\n')
}

fn find_cookie(line: &[u8], bom_found: bool) -> Result<Option<String>, &'static str> {
    let text = std::str::from_utf8(line).map_err(|_| "SyntaxError")?;
    let Some(captures) = COOKIE.captures(text) else {
        return Ok(None);
    };
    let candidate = normalize_cookie(&captures[1]);
    if parse_codec(&candidate).is_none() {
        return Err("SyntaxError");
    }
    if bom_found {
        if candidate != "utf-8" {
            return Err("SyntaxError");
        }
        return Ok(Some("utf-8-sig".into()));
    }
    Ok(Some(candidate))
}

fn detect_encoding(data: &[u8]) -> Result<Option<String>, &'static str> {
    let mut pos = 0;
    let mut bom_found = false;
    let mut default = "utf-8";
    let original = read_line(data, &mut pos);
    let first = if original.starts_with(b"\xef\xbb\xbf") {
        bom_found = true;
        default = "utf-8-sig";
        &original[3..]
    } else {
        original
    };
    if first.is_empty() {
        return Ok(Some(default.into()));
    }
    if let Some(encoding) = find_cookie(first, bom_found)? {
        return Ok(Some(encoding));
    }
    if !blank_line(first) {
        return Ok(Some(default.into()));
    }
    let second = read_line(data, &mut pos);
    if second.is_empty() {
        return Ok(Some(default.into()));
    }
    if let Some(encoding) = find_cookie(second, bom_found)? {
        return Ok(Some(encoding));
    }
    Ok(Some(default.into()))
}

fn decode_file(data: &[u8], is_python: bool) -> Result<String, &'static str> {
    let encoding = if is_python {
        match detect_encoding(data)? {
            Some(encoding) => encoding,
            None => "utf-8".into(),
        }
    } else {
        "utf-8".into()
    };
    let codec = parse_codec(&encoding).ok_or("SyntaxError")?;
    let text = decode_with(codec, data)?;
    if text.contains('\0') {
        return Err("UnicodeError");
    }
    Ok(text)
}

fn json_nonnegative_int(value: &Value) -> Option<i128> {
    let number = value.as_number()?;
    if let Some(value) = number.as_u64() {
        return Some(value as i128);
    }
    if let Some(value) = number.as_i64() {
        return (value >= 0).then_some(value as i128);
    }
    None
}

fn target(root: &Path) -> Option<Value> {
    let text = fs::read_to_string(root.join(CONTROL).join("contract.json")).ok()?;
    let document: Value = serde_json::from_str(&text).ok()?;
    let budget = document.get("source_budget")?.as_object()?;
    let tokens_value = budget.get("target_tokens")?;
    let percent_value = budget.get("target_percent")?;
    let original_value = budget.get("baseline_tokens")?;
    let tokens = json_nonnegative_int(tokens_value)?;
    json_nonnegative_int(original_value)?;
    if percent_value.as_number().is_none() {
        return None;
    }
    let mut found = Map::new();
    found.insert("tokens".into(), tokens_value.clone());
    found.insert("percent".into(), percent_value.clone());
    found.insert("original_tokens".into(), original_value.clone());
    let held = (|| -> Option<i128> {
        let text = fs::read_to_string(root.join(CONTROL).join(VERIFIER_FILES)).ok()?;
        let document: Value = serde_json::from_str(&text).ok()?;
        json_nonnegative_int(document.get("size")?.get("tokens")?).filter(|held| *held > 0)
    })();
    if let Some(held) = held {
        found.insert("verifier_tokens".into(), json!(held as i64));
        if held < tokens {
            found.insert("workspace_tokens".into(), json!((tokens - held) as i64));
        }
    }
    Some(Value::Object(found))
}

fn note(catalog: &Value, id: &str, slots: &[(&str, &str)]) -> String {
    let mut text = crate::entry_text(&catalog["prompts"][id]["text"]);
    for (slot, value) in slots {
        text = text.replace(&format!("${{{slot}}}"), value);
    }
    text
}

fn notes() -> Vec<String> {
    let catalog: Value =
        serde_json::from_str(include_str!("../data/prompts.json")).expect("embedded prompts catalog");
    let tokenizer = &crate::discovery::WORDS["tokenizer"];
    let library = tokenizer["library"].as_str().unwrap_or("");
    let version = tokenizer["version"].as_str().unwrap_or("");
    let encoding = tokenizer["encoding"].as_str().unwrap_or("");
    vec![
        note(
            &catalog,
            "author.token_count.note.counted",
            &[("library", library), ("version", version), ("encoding", encoding)],
        ),
        note(&catalog, "author.token_count.note.decides", &[]),
    ]
}

pub fn run(args: &[String]) -> Result<()> {
    let raw_path = positional(args, &[]).unwrap_or_else(|| ".".into());
    let expanded = expand_user(&raw_path);
    let metadata = match fs::metadata(&expanded) {
        Ok(metadata) => metadata,
        Err(_) => bail!("No file or directory to count: {raw_path}"),
    };
    if !metadata.is_dir() && !metadata.is_file() {
        bail!("No file or directory to count: {raw_path}");
    }
    let given: PathBuf = absolute(&expanded)?;
    let given_meta = fs::metadata(&given)?;
    let is_directory = given_meta.is_dir();
    let root = if is_directory {
        given.clone()
    } else {
        given
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| anyhow!("No file or directory to count: {raw_path}"))?
    };
    let (names, left_out, enumeration_warnings) = if is_directory {
        let walked = walk(&root);
        (walked.names, walked.left_out, walked.warnings)
    } else {
        let name = given
            .file_name()
            .ok_or_else(|| anyhow!("No file or directory to count: {raw_path}"))?
            .to_string_lossy()
            .into_owned();
        (vec![name], Vec::new(), Vec::new())
    };
    let mut total_bytes: u64 = 0;
    let mut sizes: Vec<u64> = Vec::with_capacity(names.len());
    for name in &names {
        let size = fs::metadata(root.join(name))?.len();
        sizes.push(size);
        total_bytes = total_bytes.saturating_add(size);
    }
    if names.len() > MAX_FILES || total_bytes > MAX_TOTAL_BYTES {
        bail!(
            "{} holds more than a job measures ({} files, {} bytes); name a directory inside it",
            given.to_string_lossy(),
            MAX_FILES,
            MAX_TOTAL_BYTES
        );
    }
    let encoder = tiktoken_rs::cl100k_base()?;
    let mut warnings: Vec<String> = enumeration_warnings
        .into_iter()
        .take(MAX_MESSAGES)
        .collect();
    let mut files = Map::new();
    let mut unmeasured: Vec<String> = Vec::new();
    let mut source: u64 = 0;
    let mut configuration: u64 = 0;
    for (name, size) in names.iter().zip(sizes.iter()) {
        let data = match fs::File::open(root.join(name)).and_then(|mut file| {
            use std::io::Read;
            let mut data = Vec::new();
            file.by_ref().take(size.saturating_add(1)).read_to_end(&mut data)?;
            Ok(data)
        }) {
            Ok(data) => data,
            Err(error) => {
                warnings.push(format!(
                    "Token measurement unavailable for {name}: {}",
                    io_error_name(&error)
                ));
                unmeasured.push(name.clone());
                continue;
            }
        };
        if data.len() as u64 > *size {
            warnings.push(format!(
                "Token measurement unavailable for {name}: ValueError"
            ));
            unmeasured.push(name.clone());
            continue;
        }
        if data.len() as u64 != *size {
            warnings.push(format!(
                "Token measurement unavailable for {name}: ValueError"
            ));
            unmeasured.push(name.clone());
            continue;
        }
        let file_suffix = suffix(name);
        let is_python = file_suffix == ".py" || file_suffix == ".pyi";
        let text = match decode_file(&data, is_python) {
            Ok(text) => text,
            Err(kind) => {
                warnings.push(format!("Token measurement unavailable for {name}: {kind}"));
                unmeasured.push(name.clone());
                continue;
            }
        };
        let tokens = encoder.encode_ordinary(&text).len() as u64;
        let category = if is_source(name) { "source" } else { "configuration" };
        if category == "source" {
            source += tokens;
        } else {
            configuration += tokens;
        }
        files.insert(
            name.clone(),
            json!({
                "category": category,
                "tokens": tokens,
                "lines": splitlines_len(&data),
                "bytes": data.len(),
            }),
        );
    }
    unmeasured.sort();
    let complete = warnings.is_empty();
    let mut output = Map::new();
    output.insert("schema_version".into(), json!(1));
    output.insert("operation".into(), json!("count_tokens"));
    output.insert("path".into(), json!(given.to_string_lossy()));
    output.insert("total_tokens".into(), json!(source + configuration));
    output.insert("source_tokens".into(), json!(source));
    output.insert("configuration_tokens".into(), json!(configuration));
    output.insert("complete".into(), json!(complete));
    if is_directory {
        if let Some(found) = target(&root) {
            output.insert("target".into(), found);
        }
    }
    let file_count = files.len();
    output.insert("files".into(), Value::Object(files));
    output.insert("unmeasured".into(), json!(unmeasured));
    output.insert("left_out".into(), json!(left_out));
    output.insert("warnings".into(), json!(warnings));
    output.insert("tokenizer".into(), crate::discovery::WORDS["tokenizer"].clone());
    output.insert("notes".into(), json!(notes()));
    let output = Value::Object(output);
    if flag(args, "--json") {
        print_json(&output)?;
    } else {
        println!(
            "{} tokens in {} files of {}: source {}, configuration {}",
            output["total_tokens"], file_count, output["path"], source, configuration
        );
    }
    if !complete {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(1);
    }
    Ok(())
}
