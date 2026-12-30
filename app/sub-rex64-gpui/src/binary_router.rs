//! Binary-type router and multi-binary / folder expander for Sub-REx64.
//!
//! Detects:
//! - `.NET` single-file bundles (32-byte bundle signature)
//! - `.NET` managed assemblies (PE OptionalHeader DataDirectory[14] CLR header)
//! - Native PE binaries (sent to Zword)
//!
//! Filters out runtime assemblies (`System.*`, `Microsoft.*`, `Presentation*`)
//! and provides an `ilspycmd` decompile helper for `.NET` targets.
//!
//! Zero `unsafe`, zero hardcoded paths or caps.

use anyhow::{Context, Result, anyhow};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Official .NET Core / .NET 5+ single-file bundle placeholder signature (32 bytes).
pub const DOTNET_SINGLE_FILE_SIGNATURE: [u8; 32] = [
    0x8b, 0x12, 0x02, 0xb9, 0x6a, 0x61, 0x20, 0x38, 0x72, 0x7b, 0x93, 0x02, 0x14, 0xd7, 0xa0, 0x32,
    0x13, 0xf5, 0xb9, 0xe6, 0xef, 0xae, 0x33, 0x18, 0xee, 0x3b, 0x2d, 0xce, 0x24, 0xb3, 0x6a, 0xae,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryKind {
    NativePe,
    DotNetAssembly,
    DotNetSingleFile,
    Unknown,
}

impl BinaryKind {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            BinaryKind::NativePe => "Native PE",
            BinaryKind::DotNetAssembly => ".NET Assembly",
            BinaryKind::DotNetSingleFile => ".NET Single-File Bundle",
            BinaryKind::Unknown => "Unknown",
        }
    }

    pub fn is_dotnet(self) -> bool {
        matches!(
            self,
            BinaryKind::DotNetAssembly | BinaryKind::DotNetSingleFile
        )
    }
}

/// Classifies raw PE bytes without touching disk.
pub fn classify_bytes(bytes: &[u8]) -> BinaryKind {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return BinaryKind::Unknown;
    }

    // Check for .NET single-file bundle signature first (single-file apphost EXEs
    // are native PE stubs whose CLR DataDirectory[14] is zero).
    if find_subslice(bytes, &DOTNET_SINGLE_FILE_SIGNATURE).is_some() {
        return BinaryKind::DotNetSingleFile;
    }

    let pe_offset = u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
    if pe_offset + 24 > bytes.len() || &bytes[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return BinaryKind::Unknown;
    }

    let opt_offset = pe_offset + 24;
    if opt_offset + 2 > bytes.len() {
        return BinaryKind::NativePe;
    }

    let magic = u16::from_le_bytes([bytes[opt_offset], bytes[opt_offset + 1]]);
    let (num_rva_off, data_dir_off) = match magic {
        0x010b => (opt_offset + 92, opt_offset + 96),  // PE32
        0x020b => (opt_offset + 108, opt_offset + 112), // PE32+
        _ => return BinaryKind::NativePe,
    };

    if num_rva_off + 4 > bytes.len() {
        return BinaryKind::NativePe;
    }
    let num_rva_and_sizes = u32::from_le_bytes([
        bytes[num_rva_off],
        bytes[num_rva_off + 1],
        bytes[num_rva_off + 2],
        bytes[num_rva_off + 3],
    ]);

    // DataDirectory[14] is the CLR Runtime Header (each entry is 8 bytes: RVA u32, Size u32).
    if num_rva_and_sizes > 14 {
        let clr_off = data_dir_off + 14 * 8;
        if clr_off + 8 <= bytes.len() {
            let clr_rva = u32::from_le_bytes([
                bytes[clr_off],
                bytes[clr_off + 1],
                bytes[clr_off + 2],
                bytes[clr_off + 3],
            ]);
            let clr_size = u32::from_le_bytes([
                bytes[clr_off + 4],
                bytes[clr_off + 5],
                bytes[clr_off + 6],
                bytes[clr_off + 7],
            ]);
            if clr_rva != 0 && clr_size != 0 {
                return BinaryKind::DotNetAssembly;
            }
        }
    }

    BinaryKind::NativePe
}

/// Classifies a binary file on disk.
pub fn classify_file(path: &Path) -> BinaryKind {
    match fs::read(path) {
        Ok(bytes) => classify_bytes(&bytes),
        Err(_) => BinaryKind::Unknown,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

/// Returns `true` for standard .NET runtime, framework, and third-party redistributable
/// DLLs that should be skipped when scanning a folder or unpacking managed code.
pub fn is_runtime_assembly(name: &str) -> bool {
    let file_name = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(name);
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with("system.")
        || lower == "system.dll"
        || lower.starts_with("microsoft.")
        || lower.starts_with("presentation")
        || lower == "windowsbase.dll"
        || lower == "mscorlib.dll"
        || lower == "netstandard.dll"
        || lower.ends_with("_cor3.dll")
        || lower.starts_with("vcruntime")
        || lower == "ucrtbase.dll"
        || lower.starts_with("steam_api")
        || lower.starts_with("d3dcompiler")
        || lower.starts_with("wpfgfx")
        || lower.starts_with("penimc")
        || lower == "accessibility.dll"
        || lower == "directwriteforwarder.dll"
        || lower.starts_with("uiautomation")
        || lower == "reachframework.dll"
        || lower == "windowsformsintegration.dll"
}

/// Expands a user input string containing one or more file/folder paths
/// (separated by `;`, `\n`, or `,` when multiple paths exist) into a deduplicated,
/// sorted list of `.exe`/`.dll` files. When `include_runtime` is `false`, runtime DLLs
/// are excluded from the returned list.
pub fn expand_binary_inputs(raw: &str) -> Vec<PathBuf> {
    expand_binary_inputs_with_options(raw, false)
}

pub fn expand_binary_inputs_with_options(raw: &str, include_runtime: bool) -> Vec<PathBuf> {
    let mut tokens: Vec<String> = Vec::new();
    for line in raw.lines() {
        for part in line.split(';') {
            let trimmed = part.trim().trim_matches('"');
            if trimmed.is_empty() {
                continue;
            }
            // Also support comma-separated paths if the whole segment doesn't exist as a path.
            let p = Path::new(trimmed);
            if p.exists() {
                tokens.push(trimmed.to_string());
            } else if trimmed.contains(',') {
                for cpart in trimmed.split(',') {
                    let ct = cpart.trim().trim_matches('"');
                    if !ct.is_empty() {
                        tokens.push(ct.to_string());
                    }
                }
            } else {
                tokens.push(trimmed.to_string());
            }
        }
    }

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tok in tokens {
        let p = PathBuf::from(&tok);
        if p.is_dir() {
            collect_binaries_recursive(&p, include_runtime, &mut seen, &mut out);
        } else if p.is_file() {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(p);
            }
        } else {
            // Skip non-existent paths instead of passing a bad folder name to Zword/ILSpy.
            continue;
        }
    }
    out.sort();
    out
}

fn collect_binaries_recursive(
    dir: &Path,
    include_runtime: bool,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_binaries_recursive(&path, include_runtime, seen, out);
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            if matches!(ext.as_deref(), Some("exe" | "dll")) {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if !include_runtime && is_runtime_assembly(name) {
                    continue;
                }
                let key = path.to_string_lossy().to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(path);
                }
            }
        }
    }
}

/// Returns the `ilspycmd` executable path if present on `~/.dotnet/tools` or `PATH`.
pub fn find_ilspycmd() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let candidate = PathBuf::from(home)
            .join(".dotnet")
            .join("tools")
            .join(if cfg!(windows) {
                "ilspycmd.cmd"
            } else {
                "ilspycmd"
            });
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        let name = if cfg!(windows) { "ilspycmd.cmd" } else { "ilspycmd" };
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Returns the `zword` executable path if present via `ZWORD_BIN`, next to the
/// running executable (`zword.exe` or `zword/zword.exe`), or on `PATH`.
pub fn find_zword_exe() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let env_bin = std::env::var_os("ZWORD_BIN").map(PathBuf::from);
    let path_env = std::env::var_os("PATH");
    resolve_zword_from(
        env_bin.as_deref(),
        exe_dir.as_deref(),
        path_env.as_deref(),
        |p| p.is_file(),
    )
}

fn resolve_zword_from<F>(
    env_bin: Option<&Path>,
    exe_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    mut exists: F,
) -> Option<PathBuf>
where
    F: FnMut(&Path) -> bool,
{
    if let Some(p) = env_bin.filter(|p| !p.as_os_str().is_empty())
        && exists(p)
    {
        return Some(p.to_path_buf());
    }
    let name = if cfg!(windows) { "zword.exe" } else { "zword" };
    if let Some(dir) = exe_dir {
        for cand in [dir.join(name), dir.join("zword").join(name)] {
            if exists(&cand) {
                return Some(cand);
            }
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let cand = dir.join(name);
            if exists(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// Parses `ilspycmd` single-file bundle output (`Managed entries: ...`).
/// When `include_runtime` is `false`, skips locale subfolders, `*.resources.dll`,
/// and runtime/framework DLLs.
pub fn parse_bundle_entries(text: &str) -> Vec<String> {
    parse_bundle_entries_with_options(text, false)
}

pub fn parse_bundle_entries_with_options(text: &str, include_runtime: bool) -> Vec<String> {
    let mut in_entries = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !in_entries {
            if trimmed.contains("Managed entries:") {
                in_entries = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        // Skip localized resource folders (e.g. `cs/System.Windows.Forms.resources.dll`)
        if !include_runtime && (trimmed.contains('/') || trimmed.contains('\\')) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        // Only decompile managed `.dll` entries inside a single-file bundle
        // (skip native `.exe` apphost entries and non-DLL files).
        if !lower.ends_with(".dll") {
            continue;
        }
        if !include_runtime && (lower.ends_with(".resources.dll") || is_runtime_assembly(trimmed)) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

/// Decompiles a `.NET` assembly or single-file bundle using `ilspycmd`.
/// For single-file bundles (where `ilspycmd` requires `--bundle-entry <name>`),
/// lists the managed entries, filters out runtime/resource DLLs, and decompiles
/// each app assembly into its own subfolder.
/// Returns all extracted `.cs` source files (excluding `Properties/` / `obj/` / `bin/` boilerplate).
pub fn decompile_dotnet_with_ilspy(binary: &Path, out_dir: &Path) -> Result<Vec<PathBuf>> {
    decompile_dotnet_with_ilspy_options(binary, out_dir, false)
}

pub fn decompile_dotnet_with_ilspy_options(
    binary: &Path,
    out_dir: &Path,
    include_runtime: bool,
) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(out_dir)
        .with_context(|| format!("create ilspy output dir {}", out_dir.display()))?;
    let ilspy = find_ilspycmd().ok_or_else(|| anyhow!("ilspycmd not found"))?;
    let mut cmd = Command::new(&ilspy);
    cmd.arg("-p")
        .arg("-o")
        .arg(out_dir)
        .arg(binary)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .with_context(|| format!("run ilspycmd on {}", binary.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let combined = format!("{stdout}\n{stderr}");
        if combined.contains("--bundle-entry") && combined.contains("Managed entries:") {
            let entries = parse_bundle_entries_with_options(&combined, include_runtime);
            if entries.is_empty() {
                return Err(anyhow!(
                    "no app managed assemblies found in single-file bundle {}",
                    binary.display()
                ));
            }
            for entry in &entries {
                let stem: String = Path::new(entry)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("entry")
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            c.to_ascii_lowercase()
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let entry_out = out_dir.join(&stem);
                fs::create_dir_all(&entry_out)?;
                let mut ecmd = Command::new(&ilspy);
                ecmd.arg("--disable-updatecheck")
                    .arg("--bundle-entry")
                    .arg(entry)
                    .arg("-p")
                    .arg("-o")
                    .arg(&entry_out)
                    .arg(binary)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                #[cfg(windows)]
                ecmd.creation_flags(CREATE_NO_WINDOW);
                let eout = ecmd
                    .output()
                    .with_context(|| format!("run ilspycmd --bundle-entry {entry}"))?;
                if !eout.status.success() {
                    let estderr = String::from_utf8_lossy(&eout.stderr);
                    // WPF single-file bundles can hit BamlDecompiler -> native DLL resolution errors
                    // in `-p` project mode; retry without `-p` so we still extract the C# source.
                    if estderr.contains("BamlDecompiler")
                        || estderr.contains("MetadataFileNotSupportedException")
                        || estderr.contains("does not contain any managed metadata")
                    {
                        let mut rcmd = Command::new(&ilspy);
                        rcmd.arg("--disable-updatecheck")
                            .arg("--bundle-entry")
                            .arg(entry)
                            .arg("-o")
                            .arg(&entry_out)
                            .arg(binary)
                            .stdin(Stdio::null())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped());
                        #[cfg(windows)]
                        rcmd.creation_flags(CREATE_NO_WINDOW);
                        let _ = rcmd.output();
                        continue;
                    }
                    return Err(anyhow!(
                        "ilspycmd failed on bundle entry '{entry}' in {}: {}",
                        binary.display(),
                        estderr.trim()
                    ));
                }
            }
        } else {
            return Err(anyhow!(
                "ilspycmd failed on {}: {}",
                binary.display(),
                stderr.trim()
            ));
        }
    }

    let mut cs_files = Vec::new();
    collect_cs_files(out_dir, &mut cs_files);
    cs_files.sort();
    Ok(cs_files)
}

fn collect_cs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name == "properties" || name == "obj" || name == "bin" {
                continue;
            }
            collect_cs_files(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cs"))
        {
            out.push(path);
        }
    }
}

/// Live status shared between the background Phase-1 graph indexer and the top-bar LEDs.
#[derive(Debug, Clone, Default)]
pub struct IndexingStatus {
    pub active: bool,
    pub zword_busy: bool,
    pub zword_msg: Option<String>,
    pub zword_error: Option<String>,
    pub ilspy_busy: bool,
    pub ilspy_msg: Option<String>,
    pub ilspy_error: Option<String>,
    pub finished_run_dir: Option<PathBuf>,
    pub failed_error: Option<String>,
}

/// User-controlled options for Phase-1 connected capability graph building.
#[derive(Debug, Clone)]
pub struct BuildGraphOptions {
    pub sweep_native: bool,
    pub unpack_dotnet: bool,
    pub skip_native_host_on_dotnet: bool,
    pub include_runtime: bool,
    pub group_by_classes: bool,
}

impl Default for BuildGraphOptions {
    fn default() -> Self {
        Self {
            sweep_native: true,
            unpack_dotnet: true,
            skip_native_host_on_dotnet: true,
            include_runtime: false,
            group_by_classes: true,
        }
    }
}

/// Extracts the declared C# namespace (`namespace Foo.Bar;` or `namespace Foo.Bar {`).
pub fn extract_csharp_namespace(content: &str) -> Option<String> {
    for line in content.lines().take(80) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("namespace ") {
            let ns: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            if !ns.is_empty() {
                return Some(ns);
            }
        }
    }
    None
}

/// Extracts identifier references to sibling C# types inside the same assembly.
pub fn extract_csharp_callees(
    content: &str,
    known_types: &BTreeMap<String, String>,
    self_id: &str,
) -> Vec<String> {
    let mut hits = BTreeSet::new();
    let mut cur = String::new();
    for ch in content.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cur.push(ch);
        } else if !cur.is_empty() {
            if cur.len() >= 4
                && let Some(target_id) = known_types.get(&cur)
                && target_id != self_id
            {
                hits.insert(target_id.clone());
            }
            cur.clear();
        }
    }
    if cur.len() >= 4
        && let Some(target_id) = known_types.get(&cur)
        && target_id != self_id
    {
        hits.insert(target_id.clone());
    }
    hits.into_iter().collect()
}

fn sanitize_id_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn default_zword_store() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".zword"))
}

/// Runs Zword `sweep-prepare` + `sweep-page` on ONE native PE binary, reporting live
/// progress as `(fetched, total)`. Returns `(group_label, addr_hex, func_label)`.
pub fn sweep_native_binary_with_zword(
    binary: &Path,
    zword: &Path,
    store: &Path,
    group_by_classes: bool,
    on_progress: impl Fn(usize, usize),
) -> Result<Vec<(String, String, String)>> {
    let _ = fs::create_dir_all(store);
    let mut prep = Command::new(zword);
    prep.arg("sweep-prepare")
        .arg(binary)
        .arg("--store")
        .arg(store)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    prep.creation_flags(CREATE_NO_WINDOW);
    let prep_out = prep
        .output()
        .with_context(|| format!("run zword sweep-prepare on {}", binary.display()))?;
    if !prep_out.status.success() {
        let stderr = String::from_utf8_lossy(&prep_out.stderr);
        let stdout = String::from_utf8_lossy(&prep_out.stdout);
        let code = prep_out
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into());
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else if !stdout.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            "no stderr/stdout output".into()
        };
        return Err(anyhow!(
            "zword sweep-prepare failed (exit {code}): {detail}"
        ));
    }
    let pv: serde_json::Value = serde_json::from_slice(&prep_out.stdout)
        .with_context(|| "parse zword sweep-prepare JSON")?;
    let binary_id = pv
        .get("binary_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("sweep-prepare missing binary_id"))?
        .to_string();
    let sweep_id = pv
        .get("sweep_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("sweep-prepare missing sweep_id"))?
        .to_string();
    let total = pv
        .get("candidate_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as usize;

    let mut out = Vec::with_capacity(total.min(65536));
    let mut offset = 0usize;
    let page_limit = 32usize;
    while offset < total {
        let mut pg = Command::new(zword);
        pg.arg("sweep-page")
            .arg(&binary_id)
            .arg(&sweep_id)
            .arg("--offset")
            .arg(offset.to_string())
            .arg("--limit")
            .arg(page_limit.to_string())
            .arg("--store")
            .arg(store)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        pg.creation_flags(CREATE_NO_WINDOW);
        let pout = pg.output().with_context(|| "run zword sweep-page")?;
        if !pout.status.success() {
            break;
        }
        let v: serde_json::Value = match serde_json::from_slice(&pout.stdout) {
            Ok(v) => v,
            Err(_) => break,
        };
        let rows = v
            .get("entries")
            .or_else(|| v.get("items"))
            .or_else(|| v.get("candidates"))
            .and_then(serde_json::Value::as_array);
        let Some(rows) = rows else {
            break;
        };
        if rows.is_empty() {
            break;
        }
        for row in rows {
            let cand = row.get("candidate").unwrap_or(row);
            let result = row.get("result");
            let addr_raw = cand
                .get("address")
                .or_else(|| cand.get("start"))
                .or_else(|| cand.get("addr"))
                .or_else(|| row.get("address"))
                .or_else(|| row.get("start"))
                .and_then(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .or_else(|| x.as_u64().map(|n| format!("0x{n:x}")))
                });
            let Some(addr) = addr_raw else {
                continue;
            };
            let addr_norm = if addr.starts_with("0x") || addr.starts_with("0X") {
                addr.to_ascii_lowercase()
            } else {
                format!("0x{}", addr.to_ascii_lowercase())
            };
            let raw_name = result
                .and_then(|r| r.get("name").or_else(|| r.get("symbol")).or_else(|| r.get("label")))
                .or_else(|| cand.get("name").or_else(|| cand.get("symbol")).or_else(|| cand.get("label")))
                .or_else(|| row.get("name").or_else(|| row.get("symbol")).or_else(|| row.get("label")))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let label = raw_name
                .map(str::to_string)
                .unwrap_or_else(|| format!("sub_{}", addr_norm.trim_start_matches("0x")));

            let group = if group_by_classes {
                if let Some(sym) = raw_name {
                    if let Some((cls, _)) = sym.split_once("::") {
                        cls.to_string()
                    } else if let Some((ns, _)) = sym.split_once('.') {
                        ns.to_string()
                    } else {
                        page_bucket_label(&addr_norm)
                    }
                } else {
                    page_bucket_label(&addr_norm)
                }
            } else {
                page_bucket_label(&addr_norm)
            };
            out.push((group, addr_norm, label));
        }
        offset += rows.len();
        on_progress(offset.min(total), total);
        if rows.len() < page_limit {
            break;
        }
    }
    Ok(out)
}

fn page_bucket_label(addr_hex: &str) -> String {
    let raw = addr_hex.trim_start_matches("0x");
    if let Ok(val) = u64::from_str_radix(raw, 16) {
        let base = val & !0x000f_ffff;
        format!("Page 0x{base:x}")
    } else {
        "Code".into()
    }
}

/// Phase 1: builds the complete connected capability graph JSON for ALL binaries
/// in `expanded` up front:
/// `Root -> Binary/DLL Hub -> Namespace / Class / Address Page -> Target`
/// with real `callers` / `callees` edges and `stage: "discovered"`.
pub fn build_connected_graph_nodes(
    display_title: &str,
    expanded: &[PathBuf],
    out_dir: &Path,
    opts: &BuildGraphOptions,
    progress: Option<&Arc<Mutex<IndexingStatus>>>,
) -> Result<Vec<serde_json::Value>> {
    let mut nodes = vec![serde_json::json!({
        "id": "root",
        "parent": null,
        "label": display_title,
        "data_ref": true
    })];
    let dotnet_out_root = out_dir.join("dotnet_decompiled");
    let zword_exe = find_zword_exe();
    let store_dir = default_zword_store();
    let total_bins = expanded.len();

    for (b_idx, bpath) in expanded.iter().enumerate() {
        let bin_name = bpath
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary")
            .to_string();
        let hub_id = format!("bin_{b_idx}_{}", sanitize_id_part(&bin_name));
        let kind = classify_file(bpath);
        let bpath_str = bpath.to_string_lossy().to_string();

        nodes.push(serde_json::json!({
            "id": hub_id,
            "parent": "root",
            "label": bin_name,
            "binary_path": bpath_str,
            "data_ref": true
        }));

        // 1) Managed .NET unpacking via ILSpy (grouped by C# namespace when group_by_classes=true)
        if kind.is_dotnet() && opts.unpack_dotnet {
            if let Some(p) = progress
                && let Ok(mut st) = p.lock()
            {
                st.ilspy_busy = true;
                st.ilspy_msg = Some(format!("Unpacking {bin_name} ({}/{total_bins})...", b_idx + 1));
            }
            let bin_out = dotnet_out_root.join(&hub_id);
            match decompile_dotnet_with_ilspy_options(bpath, &bin_out, opts.include_runtime) {
                Ok(cs_files) => {
                    // First pass: collect class IDs & contents to build real callees/callers edges.
                    struct CsRec {
                        id: String,
                        label: String,
                        namespace: String,
                        rel: String,
                        content: String,
                    }
                    let mut recs: Vec<CsRec> = Vec::with_capacity(cs_files.len());
                    let mut known_types: BTreeMap<String, String> = BTreeMap::new();
                    for (t_idx, cs_path) in cs_files.into_iter().enumerate() {
                        let rel = cs_path
                            .strip_prefix(out_dir)
                            .unwrap_or(&cs_path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        let label = cs_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("class")
                            .to_string();
                        let content = fs::read_to_string(&cs_path).unwrap_or_default();
                        let namespace = if opts.group_by_classes {
                            extract_csharp_namespace(&content)
                                .unwrap_or_else(|| "Global".into())
                        } else {
                            "Managed Classes".into()
                        };
                        let id = format!("{hub_id}_cs_{t_idx}");
                        known_types.entry(label.clone()).or_insert_with(|| id.clone());
                        recs.push(CsRec {
                            id,
                            label,
                            namespace,
                            rel,
                            content,
                        });
                    }

                    // Build callers/callees map from sibling type references.
                    let mut callees_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
                    let mut callers_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
                    for r in &recs {
                        let callees = extract_csharp_callees(&r.content, &known_types, &r.id);
                        for ce in &callees {
                            callers_map.entry(ce.clone()).or_default().push(r.id.clone());
                        }
                        callees_map.insert(r.id.clone(), callees);
                    }

                    // Emit namespace hubs and target nodes (starting as Discovered, NEVER Selected!).
                    let mut ns_hubs: BTreeSet<String> = BTreeSet::new();
                    for r in recs {
                        let ns_hub_id = format!("{hub_id}_ns_{}", sanitize_id_part(&r.namespace));
                        if ns_hubs.insert(ns_hub_id.clone()) {
                            nodes.push(serde_json::json!({
                                "id": ns_hub_id,
                                "parent": hub_id,
                                "label": r.namespace,
                                "data_ref": true
                            }));
                        }
                        let callees = callees_map.remove(&r.id).unwrap_or_default();
                        let callers = callers_map.remove(&r.id).unwrap_or_default();
                        nodes.push(serde_json::json!({
                            "id": r.id,
                            "parent": ns_hub_id,
                            "label": r.label,
                            "binary_path": bpath_str,
                            "is_target": true,
                            "stage": "discovered",
                            "decompiled": true,
                            "callers": callers,
                            "callees": callees,
                            "artifacts": { "decompile": r.rel }
                        }));
                    }
                }
                Err(err) => {
                    if let Some(p) = progress
                        && let Ok(mut st) = p.lock()
                    {
                        st.ilspy_error = Some(format!("{bin_name}: {err}"));
                    }
                    return Err(anyhow!(
                        "Cannot unpack .NET binary '{bin_name}': {err}. Install ilspycmd via `dotnet tool install -g ilspycmd`."
                    ));
                }
            }
            if let Some(p) = progress
                && let Ok(mut st) = p.lock()
            {
                st.ilspy_busy = false;
                st.ilspy_msg = Some(format!("Unpacked {bin_name}"));
            }
        }

        // 2) Native PE sweep via Zword — attached strictly UNDER this binary's own hub!
        let should_sweep_native = opts.sweep_native
            && (!kind.is_dotnet() || !opts.skip_native_host_on_dotnet);
        if should_sweep_native {
            let (Some(zw), Some(st_dir)) = (zword_exe.as_deref(), store_dir.as_deref()) else {
                if let Some(p) = progress
                    && let Ok(mut st) = p.lock()
                {
                    st.zword_error = Some("zword.exe not found (set ZWORD_BIN or add to PATH)".into());
                }
                continue;
            };
            if let Some(p) = progress
                && let Ok(mut st) = p.lock()
            {
                st.zword_busy = true;
                st.zword_msg = Some(format!("Mapping {bin_name} ({}/{total_bins})...", b_idx + 1));
            }
            let bin_name_c = bin_name.clone();
            let sweep_res = sweep_native_binary_with_zword(
                bpath,
                zw,
                st_dir,
                opts.group_by_classes,
                |done, total| {
                    if let Some(p) = progress
                        && let Ok(mut st) = p.lock()
                    {
                        st.zword_msg = Some(format!("Mapping {bin_name_c}: {done}/{total}"));
                    }
                },
            );
            match sweep_res {
                Ok(items) => {
                    let owner_parent = if kind.is_dotnet() {
                        let nh_id = format!("{hub_id}_native_host");
                        nodes.push(serde_json::json!({
                            "id": nh_id,
                            "parent": hub_id,
                            "label": format!("{bin_name} (Native Host)"),
                            "data_ref": true
                        }));
                        nh_id
                    } else {
                        hub_id.clone()
                    };
                    let mut group_hubs: BTreeSet<String> = BTreeSet::new();
                    for (group_label, addr, fn_label) in items {
                        let gid = format!("{owner_parent}_g_{}", sanitize_id_part(&group_label));
                        if group_hubs.insert(gid.clone()) {
                            nodes.push(serde_json::json!({
                                "id": gid,
                                "parent": owner_parent,
                                "label": group_label,
                                "data_ref": true
                            }));
                        }
                        let raw_addr = addr.trim_start_matches("0x");
                        nodes.push(serde_json::json!({
                            "id": format!("{owner_parent}_fn_{raw_addr}"),
                            "parent": gid,
                            "label": fn_label,
                            "description": addr,
                            "binary_path": bpath_str,
                            "is_target": true,
                            "stage": "discovered"
                        }));
                    }
                }
                Err(err) => {
                    if let Some(p) = progress
                        && let Ok(mut st) = p.lock()
                    {
                        st.zword_error = Some(format!("{bin_name}: {err}"));
                    }
                }
            }
            if let Some(p) = progress
                && let Ok(mut st) = p.lock()
            {
                st.zword_busy = false;
                st.zword_msg = Some(format!("Mapped {bin_name}"));
            }
        }
    }

    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_pe64(with_clr: bool) -> Vec<u8> {
        let mut buf = vec![0u8; 512];
        // DOS header
        buf[0] = b'M';
        buf[1] = b'Z';
        let pe_off: u32 = 0x80;
        buf[0x3c..0x40].copy_from_slice(&pe_off.to_le_bytes());

        // PE signature
        let p = pe_off as usize;
        buf[p..p + 4].copy_from_slice(b"PE\0\0");

        // OptionalHeader (PE32+) starts at p + 24
        let opt = p + 24;
        buf[opt..opt + 2].copy_from_slice(&0x020bu16.to_le_bytes());
        // NumberOfRvaAndSizes = 16
        buf[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());

        if with_clr {
            // DataDirectory[14] (CLR Runtime Header)
            let clr = opt + 112 + 14 * 8;
            buf[clr..clr + 4].copy_from_slice(&0x2000u32.to_le_bytes()); // RVA
            buf[clr + 4..clr + 8].copy_from_slice(&0x48u32.to_le_bytes()); // Size
        }
        buf
    }

    #[test]
    fn classifies_native_dotnet_and_single_file() {
        assert_eq!(classify_bytes(b"not a pe"), BinaryKind::Unknown);
        assert_eq!(classify_bytes(&synthetic_pe64(false)), BinaryKind::NativePe);
        assert_eq!(
            classify_bytes(&synthetic_pe64(true)),
            BinaryKind::DotNetAssembly
        );

        let mut single_file = synthetic_pe64(false);
        single_file.extend_from_slice(&DOTNET_SINGLE_FILE_SIGNATURE);
        assert_eq!(classify_bytes(&single_file), BinaryKind::DotNetSingleFile);
    }

    #[test]
    fn resolves_bundled_zword_and_env_priority() {
        let exe_dir = Path::new(r"C:\tools\Sub-REx64");
        let flat = exe_dir.join("zword.exe");
        let nested = exe_dir.join("zword").join("zword.exe");
        let env_p = Path::new(r"C:\custom\zword.exe");
        let path_hit = Path::new(r"C:\onpath\zword.exe");
        let path_env = std::ffi::OsStr::new(r"C:\onpath");

        assert_eq!(
            resolve_zword_from(None, Some(exe_dir), None, |p| p == nested),
            Some(nested.to_path_buf())
        );
        assert_eq!(
            resolve_zword_from(None, Some(exe_dir), None, |p| p == flat || p == nested),
            Some(flat.to_path_buf())
        );
        assert_eq!(
            resolve_zword_from(Some(env_p), Some(exe_dir), None, |p| p == nested),
            Some(nested.to_path_buf()),
            "non-existent ZWORD_BIN is skipped rather than returned"
        );
        assert_eq!(
            resolve_zword_from(Some(env_p), Some(exe_dir), None, |p| p == env_p || p == nested),
            Some(env_p.to_path_buf())
        );
        assert_eq!(
            resolve_zword_from(None, None, Some(path_env), |p| p == path_hit),
            Some(path_hit.to_path_buf())
        );
        assert_eq!(resolve_zword_from(None, None, None, |_| false), None);
    }

    #[test]
    fn filters_runtime_assemblies() {
        assert!(is_runtime_assembly("System.Text.Json.dll"));
        assert!(is_runtime_assembly("C:\\app\\Microsoft.Win32.Primitives.dll"));
        assert!(is_runtime_assembly("PresentationFramework.dll"));
        assert!(is_runtime_assembly("PresentationNative_cor3.dll"));
        assert!(is_runtime_assembly("netstandard.dll"));
        assert!(is_runtime_assembly("D3DCompiler_47_cor3.dll"));
        assert!(is_runtime_assembly("vcruntime140_1.dll"));
        assert!(is_runtime_assembly("ucrtbase.dll"));
        assert!(is_runtime_assembly("steam_api64.dll"));
        assert!(is_runtime_assembly("D3DCompiler_47.dll"));
        assert!(is_runtime_assembly("wpfgfx_cor3.dll"));
        assert!(is_runtime_assembly("PenImc_cor3.dll"));
        assert!(!is_runtime_assembly("MyGame.Core.dll"));
        assert!(!is_runtime_assembly("LibertyCity.exe"));
    }

    #[test]
    fn expands_folder_and_skips_runtime_dlls() {
        let dir = std::env::temp_dir().join(format!(
            "sub_rex64_router_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Game.exe"), synthetic_pe64(false)).unwrap();
        fs::write(dir.join("MyGame.Core.dll"), synthetic_pe64(true)).unwrap();
        fs::write(dir.join("System.Runtime.dll"), synthetic_pe64(true)).unwrap();
        fs::write(dir.join("Microsoft.Extensions.dll"), synthetic_pe64(true)).unwrap();
        fs::write(dir.join("PresentationCore.dll"), synthetic_pe64(true)).unwrap();

        let expanded = expand_binary_inputs(&dir.to_string_lossy());
        let names: Vec<String> = expanded
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .collect();
        assert_eq!(names, vec!["Game.exe", "MyGame.Core.dll"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_and_filters_bundle_entries() {
        let sample = "\
error: single-file bundle; name an entry with --bundle-entry <name>. Managed entries:
  cs/Microsoft.VisualBasic.Forms.resources.dll
  de/PresentationFramework.resources.dll
  System.Text.Json.dll
  Microsoft.Extensions.Logging.dll
  PresentationCore.dll
  Accessibility.dll
  DirectWriteForwarder.dll
  UIAutomationClient.dll
  UIAutomationTypes.dll
  ReachFramework.dll
  WindowsFormsIntegration.dll
  D3DCompiler_47_cor3.dll
  IconDeck.exe
  IconDeck.resources.dll
  IconDeck.dll
  IconDeck.Core.dll
";
        let entries = parse_bundle_entries(sample);
        assert_eq!(entries, vec!["IconDeck.dll", "IconDeck.Core.dll"]);
    }

    #[test]
    fn extracts_csharp_namespace_and_callee_edges() {
        let src = "using System;\nnamespace IconDeck.Core;\npublic class MainView { TrayService _t; }\n";
        assert_eq!(extract_csharp_namespace(src).as_deref(), Some("IconDeck.Core"));

        let mut known = BTreeMap::new();
        known.insert("MainView".into(), "cs_0".into());
        known.insert("TrayService".into(), "cs_1".into());
        known.insert("AudioHost".into(), "cs_2".into());
        assert_eq!(extract_csharp_callees(src, &known, "cs_0"), vec!["cs_1"]);
    }
}
