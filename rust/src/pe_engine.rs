//! Native Rust adapter around the received Zword CLI (`zword.exe`).
//!
//! Every subcommand and flag in this module is mapped directly from the verified
//! `zword 0.1.0` CLI interface (`zword.exe <COMMAND> --help`) and produces typed,
//! `serde`-serializable results suitable for Round 2 MCP tool wiring.
//!
//! # Windows store path note
//! Zword enforces Windows ACL confidentiality checks (`windows_path_trust`) on
//! `--store` directories and rejects paths whose ancestors grant modification or
//! replacement rights to other principals (on some machines this includes
//! `%TEMP%` and `Documents`). Callers should supply an isolated store root under
//! an owner-controlled parent directory via [`ZwordConfig::with_store_dir`].

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Default location of the received Zword binary on Windows.
pub const DEFAULT_ZWORD_BIN: &str = "zword.exe";

/// Environment variable overriding the `zword.exe` path.
pub const ZWORD_BIN_ENV: &str = "ZWORD_BIN";

/// Default per-subprocess wall-clock timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Default per-stream (stdout / stderr) capture bound in bytes (8 MiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// Default `--budget-ms` passed to one-call Zword commands so cold PEs finish in one shot.
pub const DEFAULT_BUDGET_MS: u64 = 30_000;

/// Default maximum number of functions attempted by [`PeEngine::decompile_all`].
pub const DEFAULT_DECOMPILE_ALL_LIMIT: usize = 16;

/// Default page size used when paging PE exports/imports.
pub const DEFAULT_PAGE_LIMIT: usize = 64;

/// Maximum page size allowed for `zword find-string --limit` (CLI enforces 1..=32).
const MAX_FIND_STRING_LIMIT: usize = 32;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const HASH_BUFFER_BYTES: usize = 64 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Typed errors returned by [`PeEngine`].
#[derive(Debug)]
pub enum PeEngineError {
    /// `zword.exe` could not be found at any resolved location.
    BinaryMissing { searched: Vec<PathBuf> },
    /// Target binary does not exist on disk.
    TargetMissing { path: PathBuf },
    /// Filesystem or process I/O error.
    Io {
        context: String,
        source: io::Error,
    },
    /// Subprocess exceeded [`ZwordConfig::timeout`] and was terminated.
    Timeout {
        command: String,
        timeout: Duration,
    },
    /// Subprocess wrote more bytes than [`ZwordConfig::max_output_bytes`] on one stream.
    OutputLimitExceeded {
        command: String,
        stream: &'static str,
        limit: usize,
    },
    /// Subprocess exited with a non-zero status code (or signal termination).
    NonZeroExit {
        command: String,
        code: Option<i32>,
        stdout: String,
        stderr: String,
        message: Option<String>,
        acl_rejected: bool,
    },
    /// Subprocess stdout could not be parsed as expected JSON.
    JsonParse {
        command: String,
        raw_preview: String,
        source: serde_json::Error,
    },
    /// Caller supplied an invalid argument or selector.
    InvalidInput(String),
}

impl fmt::Display for PeEngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BinaryMissing { searched } => {
                write!(f, "zword binary not found; checked: ")?;
                for (idx, p) in searched.iter().enumerate() {
                    if idx > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p.display())?;
                }
                Ok(())
            }
            Self::TargetMissing { path } => {
                write!(f, "target binary does not exist: {}", path.display())
            }
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Timeout { command, timeout } => {
                write!(
                    f,
                    "zword command timed out after {:.2}s: {command}",
                    timeout.as_secs_f64()
                )
            }
            Self::OutputLimitExceeded {
                command,
                stream,
                limit,
            } => write!(
                f,
                "zword command exceeded {limit}-byte {stream} limit: {command}"
            ),
            Self::NonZeroExit {
                command,
                code,
                message,
                acl_rejected,
                stderr,
                ..
            } => {
                write!(f, "zword command failed (exit {:?}): {command}", code)?;
                if let Some(msg) = message {
                    write!(f, " — {msg}")?;
                } else if !stderr.trim().is_empty() {
                    write!(f, " — {}", preview_text(stderr.trim(), 240))?;
                }
                if *acl_rejected {
                    write!(
                        f,
                        " [hint: Zword rejected the --store path due to Windows ACLs; configure an owner-only store directory]"
                    )?;
                }
                Ok(())
            }
            Self::JsonParse {
                command,
                raw_preview,
                source,
            } => write!(
                f,
                "failed to parse zword JSON output for `{command}`: {source} (preview: {raw_preview})"
            ),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
        }
    }
}

impl std::error::Error for PeEngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::JsonParse { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Configuration for invoking the received `zword.exe` binary.
#[derive(Debug, Clone)]
pub struct ZwordConfig {
    /// Resolved path to `zword.exe` (or `zword` on non-Windows).
    pub bin_path: PathBuf,
    /// Optional isolated store directory passed via `--store <DIR>`.
    ///
    /// Leaving this `None` omits `--store`, causing Zword to use `./.zword` in
    /// the current working directory. Callers should normally set an isolated
    /// directory to avoid polluting any live store.
    pub store_dir: Option<PathBuf>,
    /// Per-subprocess wall-clock timeout.
    pub timeout: Duration,
    /// Maximum captured bytes per output stream (stdout and stderr independently).
    pub max_output_bytes: usize,
    /// Index-preparation budget forwarded as `--budget-ms` to one-call commands.
    pub budget_ms: u64,
}

impl ZwordConfig {
    /// Resolve `zword.exe` using priority:
    /// 1. `explicit` path (if provided)
    /// 2. `ZWORD_BIN` environment variable
    /// 3. Beside the running executable (`zword.exe`, then `zword/zword.exe` for bundled archives)
    /// 4. [`DEFAULT_ZWORD_BIN`] (`zword.exe` in the current directory if present)
    /// 5. `PATH` lookup for `zword.exe` / `zword`
    pub fn resolve(explicit: Option<&Path>) -> Self {
        let env_bin = std::env::var_os(ZWORD_BIN_ENV);
        let path_env = std::env::var_os("PATH");
        let exe_dir = current_exe_dir();
        let bin_path = resolve_zword_with_exe_dir(
            explicit,
            env_bin.as_deref(),
            exe_dir.as_deref(),
            Path::new(DEFAULT_ZWORD_BIN),
            path_env.as_deref(),
            |p| p.is_file(),
        );
        Self {
            bin_path,
            store_dir: None,
            timeout: DEFAULT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            budget_ms: DEFAULT_BUDGET_MS,
        }
    }

    /// Construct a config pinned to an explicit binary path.
    pub fn from_bin(bin_path: impl Into<PathBuf>) -> Self {
        Self {
            bin_path: bin_path.into(),
            store_dir: None,
            timeout: DEFAULT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            budget_ms: DEFAULT_BUDGET_MS,
        }
    }

    /// Use an isolated Zword store directory (`--store <dir>`).
    pub fn with_store_dir(mut self, store_dir: impl Into<PathBuf>) -> Self {
        self.store_dir = Some(store_dir.into());
        self
    }

    /// Override the per-subprocess wall-clock timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override the per-stream output capture bound.
    pub fn with_max_output_bytes(mut self, limit: usize) -> Self {
        self.max_output_bytes = limit;
        self
    }

    /// Override `--budget-ms` forwarded to one-call Zword commands.
    pub fn with_budget_ms(mut self, budget_ms: u64) -> Self {
        self.budget_ms = budget_ms;
        self
    }

    /// Return the candidate search paths that [`Self::resolve`] considers, for diagnostics.
    pub fn candidate_paths(explicit: Option<&Path>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(p) = explicit
            && !p.as_os_str().is_empty()
        {
            out.push(p.to_path_buf());
        }
        if let Some(env_val) = std::env::var_os(ZWORD_BIN_ENV)
            && !env_val.is_empty()
        {
            out.push(PathBuf::from(env_val));
        }
        out.push(PathBuf::from(DEFAULT_ZWORD_BIN));
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                for name in zword_binary_names() {
                    out.push(dir.join(name));
                }
            }
        }
        out
    }

    fn append_store_arg(&self, args: &mut Vec<String>) {
        if let Some(dir) = &self.store_dir {
            args.push("--store".to_string());
            args.push(dir.to_string_lossy().into_owned());
        }
    }
}

impl Default for ZwordConfig {
    fn default() -> Self {
        Self::resolve(None)
    }
}

fn zword_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["zword.exe", "zword"]
    }
    #[cfg(not(windows))]
    {
        &["zword", "zword.exe"]
    }
}

fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

/// Pure, side-effect-free binary path resolver (tested without mutating process env).
fn resolve_bin_path<F>(
    explicit: Option<&Path>,
    env_bin: Option<&OsStr>,
    default_path: &Path,
    path_env: Option<&OsStr>,
    mut exists: F,
) -> PathBuf
where
    F: FnMut(&Path) -> bool,
{
    if let Some(p) = explicit
        && !p.as_os_str().is_empty()
    {
        return p.to_path_buf();
    }
    if let Some(env_val) = env_bin
        && !env_val.is_empty()
    {
        return PathBuf::from(env_val);
    }
    if exists(default_path) {
        return default_path.to_path_buf();
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            for name in zword_binary_names() {
                let candidate = dir.join(name);
                if exists(&candidate) {
                    return candidate;
                }
            }
        }
    }
    default_path.to_path_buf()
}

/// Same resolution order as [`resolve_bin_path`], with bundled Zword locations
/// next to the executable (`<exe_dir>/zword.exe` and `<exe_dir>/zword/zword.exe`)
/// checked after `ZWORD_BIN` and before `default_path` / `PATH`.
fn resolve_zword_with_exe_dir<F>(
    explicit: Option<&Path>,
    env_bin: Option<&OsStr>,
    exe_dir: Option<&Path>,
    default_path: &Path,
    path_env: Option<&OsStr>,
    mut exists: F,
) -> PathBuf
where
    F: FnMut(&Path) -> bool,
{
    if let Some(p) = explicit
        && !p.as_os_str().is_empty()
    {
        return p.to_path_buf();
    }
    if let Some(env_val) = env_bin
        && !env_val.is_empty()
    {
        return PathBuf::from(env_val);
    }
    if let Some(dir) = exe_dir {
        for candidate in bundled_zword_candidates(dir) {
            if exists(&candidate) {
                return candidate;
            }
        }
    }
    resolve_bin_path(None, None, default_path, path_env, exists)
}

fn bundled_zword_candidates(exe_dir: &Path) -> [PathBuf; 2] {
    [
        exe_dir.join(zword_binary_names()[0]),
        exe_dir.join("zword").join(zword_binary_names()[0]),
    ]
}

/// Detect Zword's Windows ACL confidentiality rejection message.
pub fn is_acl_rejection(message: &str) -> bool {
    message.contains("Windows path grants replacement rights to another principal")
}

/// Compute the lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// Compute the lowercase hex SHA-256 digest of a file on disk using streaming reads.
pub fn sha256_file(path: &Path) -> Result<String, PeEngineError> {
    let mut file = File::open(path).map_err(|source| PeEngineError::Io {
        context: format!("open target for SHA-256: {}", path.display()),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUFFER_BYTES];
    loop {
        let n = file.read(&mut buf).map_err(|source| PeEngineError::Io {
            context: format!("read target for SHA-256: {}", path.display()),
            source,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_hex_address(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        false
    }
}

fn preview_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let snippet: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{snippet}...")
    } else {
        snippet
    }
}

// ---------------------------------------------------------------------------
// Argument builders (verified against `zword.exe 0.1.0`)
// ---------------------------------------------------------------------------

fn args_inspect(target: &Path) -> Vec<String> {
    vec![
        "inspect".to_string(),
        target.to_string_lossy().into_owned(),
        "--pe-detail".to_string(),
    ]
}

fn args_import(cfg: &ZwordConfig, target: &Path) -> Vec<String> {
    let mut args = vec![
        "import".to_string(),
        target.to_string_lossy().into_owned(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_pe_exports(cfg: &ZwordConfig, binary_id: &str, offset: usize, limit: usize) -> Vec<String> {
    let mut args = vec![
        "pe-exports".to_string(),
        binary_id.to_string(),
        "--offset".to_string(),
        offset.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_pe_imports(cfg: &ZwordConfig, binary_id: &str, offset: usize, limit: usize) -> Vec<String> {
    let mut args = vec![
        "pe-imports".to_string(),
        binary_id.to_string(),
        "--offset".to_string(),
        offset.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_preview_function_inventory(
    cfg: &ZwordConfig,
    target: &Path,
    offset: usize,
    limit: usize,
) -> Vec<String> {
    let mut args = vec![
        "preview-function-inventory".to_string(),
        target.to_string_lossy().into_owned(),
        "--offset".to_string(),
        offset.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_decompile(cfg: &ZwordConfig, target: &str, func: &str) -> Vec<String> {
    let mut args = vec![
        "decompile".to_string(),
        target.to_string(),
        func.to_string(),
        "--evidence".to_string(),
        "--detail".to_string(),
        "full".to_string(),
        "--budget-ms".to_string(),
        cfg.budget_ms.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_read_decompilation(
    cfg: &ZwordConfig,
    binary_id: &str,
    address: &str,
    artifact_id: &str,
    offset: usize,
    limit: usize,
) -> Vec<String> {
    let mut args = vec![
        "read-decompilation".to_string(),
        binary_id.to_string(),
        address.to_string(),
        artifact_id.to_string(),
        "--offset".to_string(),
        offset.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_read_decompilation_diagnostics(
    cfg: &ZwordConfig,
    binary_id: &str,
    address: &str,
    artifact_id: &str,
    offset: usize,
    limit: usize,
) -> Vec<String> {
    let mut args = vec![
        "read-decompilation-diagnostics".to_string(),
        binary_id.to_string(),
        address.to_string(),
        artifact_id.to_string(),
        "--offset".to_string(),
        offset.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_strings(
    cfg: &ZwordConfig,
    target: &str,
    query: Option<&str>,
    limit: usize,
) -> Vec<String> {
    let mut args = vec!["strings".to_string(), target.to_string()];
    if let Some(q) = query
        && !q.is_empty()
    {
        args.push("--query".to_string());
        args.push(q.to_string());
        args.push("--ignore-case".to_string());
    }
    args.push("--limit".to_string());
    args.push(limit.to_string());
    cfg.append_store_arg(&mut args);
    args
}

fn args_find_string(cfg: &ZwordConfig, target: &str, text: &str, limit: usize) -> Vec<String> {
    let clamped = limit.clamp(1, MAX_FIND_STRING_LIMIT);
    let mut args = vec![
        "find-string".to_string(),
        target.to_string(),
        text.to_string(),
        "--detail".to_string(),
        "full".to_string(),
        "--budget-ms".to_string(),
        cfg.budget_ms.to_string(),
        "--limit".to_string(),
        clamped.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_xrefs(cfg: &ZwordConfig, target: &str, symbol_or_addr: &str, limit: usize) -> Vec<String> {
    let mut args = vec![
        "xrefs".to_string(),
        target.to_string(),
        symbol_or_addr.to_string(),
        "--detail".to_string(),
        "full".to_string(),
        "--budget-ms".to_string(),
        cfg.budget_ms.to_string(),
        "--limit".to_string(),
        limit.to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn args_callgraph(
    subcmd: &str,
    cfg: &ZwordConfig,
    target: &str,
    func: &str,
    limit: usize,
) -> Vec<String> {
    let mut args = vec![
        subcmd.to_string(),
        target.to_string(),
        func.to_string(),
        "--detail".to_string(),
        "brief".to_string(),
        "--budget-ms".to_string(),
        cfg.budget_ms.to_string(),
        "--limit".to_string(),
        limit.clamp(1, 64).to_string(),
    ];
    cfg.append_store_arg(&mut args);
    args
}

fn extract_callgraph_addrs(raw: &Value, key: &str) -> Vec<String> {
    raw.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("address")
                        .and_then(Value::as_str)
                        .filter(|s| is_hex_address(s))
                        .map(|s| s.to_ascii_lowercase())
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Evidence selector parsing
// ---------------------------------------------------------------------------

/// Parsed selector for [`PeEngine::evidence_get`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum EvidenceSelector {
    /// Pinned read: `<0xaddr>:<64-hex artifact_id>`.
    Pinned { address: String, artifact_id: String },
    /// Live decompile with `--evidence`: function name or `0x` address.
    FunctionOrAddress(String),
}

fn validate_non_flag_arg(kind: &str, value: &str) -> Result<(), PeEngineError> {
    if value.is_empty() {
        return Err(PeEngineError::InvalidInput(format!(
            "{kind} must not be empty"
        )));
    }
    if value.starts_with('-') {
        return Err(PeEngineError::InvalidInput(format!(
            "{kind} must not start with '-' (refusing potential flag injection): {value:?}"
        )));
    }
    Ok(())
}

fn parse_evidence_selector(input: &str) -> Result<EvidenceSelector, PeEngineError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(PeEngineError::InvalidInput(
            "evidence selector must not be empty".to_string(),
        ));
    }
    if let Some((addr, art)) = trimmed.split_once(':')
        && is_hex_address(addr.trim())
        && is_sha256_hex(art.trim())
    {
        return Ok(EvidenceSelector::Pinned {
            address: addr.trim().to_string(),
            artifact_id: art.trim().to_ascii_lowercase(),
        });
    }
    if is_sha256_hex(trimmed) {
        return Err(PeEngineError::InvalidInput(
            "zword read-decompilation requires both an address and an artifact ID; pass \"<0xaddr>:<artifact_id>\" or a function name / 0x address".to_string(),
        ));
    }
    validate_non_flag_arg("evidence selector", trimmed)?;
    Ok(EvidenceSelector::FunctionOrAddress(trimmed.to_string()))
}

// ---------------------------------------------------------------------------
// Public result types
// ---------------------------------------------------------------------------

/// High-level section / segment summary parsed from `zword inspect --pe-detail`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SectionSummary {
    pub name: String,
    pub address: Option<String>,
    pub virtual_size: Option<u64>,
    pub raw_offset: Option<u64>,
    pub raw_size: Option<u64>,
    pub executable: Option<bool>,
    pub readable: Option<bool>,
    pub writable: Option<bool>,
}

/// Summary of one PE export record from `zword pe-exports`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportRecord {
    pub ordinal: Option<u64>,
    pub name: Option<String>,
    pub target_rva: Option<u64>,
    pub target_file_offset: Option<u64>,
    pub forwarder: Option<String>,
}

/// Summary of one PE import record from `zword pe-imports`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportRecord {
    pub library: Option<String>,
    pub name: Option<String>,
    pub ordinal: Option<u64>,
    pub hint: Option<u64>,
    pub iat_rva: Option<u64>,
}

/// Summary of one discovered function entry from `zword preview-function-inventory`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FunctionSummary {
    pub address: String,
    pub name: Option<String>,
    pub end: Option<String>,
    pub size: Option<u64>,
    pub confidence: Option<String>,
    pub extent: Option<String>,
    #[serde(default)]
    pub named_by: Vec<String>,
}

/// Result of [`PeEngine::inspect`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: Option<String>,
    pub kind: Option<String>,
    pub format: Option<String>,
    pub architecture: Option<String>,
    pub entry: Option<String>,
    pub file_size: Option<u64>,
    pub image_base: Option<String>,
    pub subsystem: Option<String>,
    pub sections: Vec<SectionSummary>,
    pub exports: Vec<ExportRecord>,
    pub imports: Vec<ImportRecord>,
    pub exports_next_offset: Option<u64>,
    pub imports_next_offset: Option<u64>,
    pub warnings: Vec<String>,
    pub raw_inspect: Value,
}

/// Byte-level source citation attached to a decompiled pseudocode line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LineSource {
    pub address: Option<String>,
    pub bytes: Option<String>,
    pub size: Option<u64>,
}

/// One rendered pseudocode line from `zword decompile --evidence`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompileLine {
    pub text: String,
    pub source: Option<LineSource>,
    pub control_address: Option<String>,
    pub control_source: Option<LineSource>,
}

/// Result of [`PeEngine::decompile_function`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompileResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: Option<String>,
    pub query: String,
    pub status: Option<String>,
    pub analysis_status: Option<String>,
    pub address: Option<String>,
    pub function_name: Option<String>,
    pub artifact_id: Option<String>,
    pub graph_artifact_id: Option<String>,
    pub ir_status: Option<String>,
    pub ssa_status: Option<String>,
    pub decompile_status: Option<String>,
    pub line_count: Option<u64>,
    pub lines: Vec<DecompileLine>,
    pub pseudocode: String,
    pub raw: Value,
}

/// One failed target inside a [`DecompileSweepResult`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompileFailure {
    pub target: String,
    pub error: String,
}

/// Result of [`PeEngine::decompile_all`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompileSweepResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: String,
    pub exports: Vec<ExportRecord>,
    pub functions: Vec<FunctionSummary>,
    pub attempted: usize,
    pub truncated: bool,
    pub decompiled: Vec<DecompileResult>,
    pub failures: Vec<DecompileFailure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One extracted string record from `zword strings`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StringRecord {
    pub ordinal: Option<u64>,
    pub file_offset: Option<u64>,
    pub address: Option<String>,
    pub section: Option<String>,
    pub encoding: Option<String>,
    pub byte_length: Option<u64>,
    pub chars: Option<u64>,
    pub nul_terminated: Option<bool>,
    pub evidence: Option<String>,
    pub confidence: Option<String>,
    pub text: String,
}

/// Result of [`PeEngine::strings`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StringsResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: Option<String>,
    pub status: Option<String>,
    pub query: Option<String>,
    pub total: Option<u64>,
    pub next_offset: Option<u64>,
    pub strings: Vec<StringRecord>,
    pub raw: Value,
}

/// Result of [`PeEngine::find_string_refs`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindStringRefsResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: Option<String>,
    pub status: Option<String>,
    pub query: String,
    pub total: Option<u64>,
    pub matches: Vec<Value>,
    pub raw: Value,
}

/// Result of [`PeEngine::xrefs`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XrefsResult {
    pub target_path: String,
    pub target_sha256: String,
    pub binary_id: Option<String>,
    pub query: String,
    pub status: Option<String>,
    pub subject: Value,
    pub total: Option<u64>,
    pub by_kind: BTreeMap<String, u64>,
    pub references: Vec<Value>,
    pub partial: Vec<String>,
    pub note: Option<String>,
    pub raw: Value,
}

/// Structured evidence bundle returned by [`PeEngine::evidence_get`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceBundle {
    pub source_sha256: String,
    pub target_path: String,
    pub binary_id: Option<String>,
    pub query: String,
    pub mode: String,
    pub address: Option<String>,
    pub artifact_id: Option<String>,
    pub graph_artifact_id: Option<String>,
    pub status: Option<String>,
    pub lines: Vec<DecompileLine>,
    pub diagnostics: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub raw: Value,
}

// ---------------------------------------------------------------------------
// JSON parsers (pure, unit-testable)
// ---------------------------------------------------------------------------

fn parse_inspect_value(
    target_path: &Path,
    target_sha256: String,
    raw_inspect: Value,
) -> InspectResult {
    let kind = raw_inspect
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string);
    let file_size = raw_inspect.get("size").and_then(Value::as_u64);

    let image = raw_inspect.get("image");
    let format = image
        .and_then(|i| i.get("format"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let architecture = image
        .and_then(|i| i.get("architecture"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let entry = image
        .and_then(|i| i.get("entry"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let pe_header = raw_inspect.get("pe_header");
    let image_base = pe_header
        .and_then(|h| h.get("optional"))
        .and_then(|o| o.get("image_base"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let subsystem = pe_header
        .and_then(|h| h.get("optional"))
        .and_then(|o| o.get("subsystem_name"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let sections = parse_sections(&raw_inspect);

    InspectResult {
        target_path: target_path.to_string_lossy().into_owned(),
        target_sha256,
        binary_id: None,
        kind,
        format,
        architecture,
        entry,
        file_size,
        image_base,
        subsystem,
        sections,
        exports: Vec::new(),
        imports: Vec::new(),
        exports_next_offset: None,
        imports_next_offset: None,
        warnings: Vec::new(),
        raw_inspect,
    }
}

fn parse_sections(raw: &Value) -> Vec<SectionSummary> {
    let mut seg_flags: BTreeMap<String, (Option<bool>, Option<bool>, Option<bool>, Option<String>)> =
        BTreeMap::new();
    if let Some(segs) = raw
        .get("image")
        .and_then(|i| i.get("segments"))
        .and_then(Value::as_array)
    {
        for s in segs {
            if let Some(name) = s.get("name").and_then(Value::as_str) {
                seg_flags.insert(
                    name.to_string(),
                    (
                        s.get("executable").and_then(Value::as_bool),
                        s.get("readable").and_then(Value::as_bool),
                        s.get("writable").and_then(Value::as_bool),
                        s.get("address").and_then(Value::as_str).map(str::to_string),
                    ),
                );
            }
        }
    }

    if let Some(sections) = raw
        .get("pe_header")
        .and_then(|h| h.get("sections"))
        .and_then(Value::as_array)
    {
        return sections
            .iter()
            .filter_map(|s| {
                let name = s.get("name").and_then(Value::as_str)?.to_string();
                let (exec, read, write, addr) = seg_flags
                    .get(&name)
                    .cloned()
                    .unwrap_or((None, None, None, None));
                Some(SectionSummary {
                    name,
                    address: addr,
                    virtual_size: s.get("virtual_size").and_then(Value::as_u64),
                    raw_offset: s.get("raw_offset").and_then(Value::as_u64),
                    raw_size: s.get("raw_size").and_then(Value::as_u64),
                    executable: exec.or_else(|| s.get("executable").and_then(Value::as_bool)),
                    readable: read,
                    writable: write,
                })
            })
            .collect();
    }

    raw.get("image")
        .and_then(|i| i.get("segments"))
        .and_then(Value::as_array)
        .map(|segs| {
            segs.iter()
                .filter_map(|s| {
                    let name = s.get("name").and_then(Value::as_str)?.to_string();
                    Some(SectionSummary {
                        name,
                        address: s.get("address").and_then(Value::as_str).map(str::to_string),
                        virtual_size: s.get("memory_size").and_then(Value::as_u64),
                        raw_offset: s.get("file_offset").and_then(Value::as_u64),
                        raw_size: s.get("file_size").and_then(Value::as_u64),
                        executable: s.get("executable").and_then(Value::as_bool),
                        readable: s.get("readable").and_then(Value::as_bool),
                        writable: s.get("writable").and_then(Value::as_bool),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_import_binary_id(raw: &Value) -> Option<String> {
    raw.get("binary_id")
        .or_else(|| raw.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn parse_exports_page(raw: &Value) -> (Vec<ExportRecord>, Option<u64>) {
    let next_offset = raw.get("next_offset").and_then(Value::as_u64);
    let records = raw
        .get("records")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|r| ExportRecord {
                    ordinal: r.get("ordinal").and_then(Value::as_u64),
                    name: r
                        .get("name")
                        .and_then(|n| n.get("text").or(Some(n)))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    target_rva: r.get("target_rva").and_then(Value::as_u64),
                    target_file_offset: r.get("target_file_offset").and_then(Value::as_u64),
                    forwarder: r.get("forwarder").and_then(Value::as_str).map(str::to_string),
                })
                .collect()
        })
        .unwrap_or_default();
    (records, next_offset)
}

fn parse_imports_page(raw: &Value) -> (Vec<ImportRecord>, Option<u64>) {
    let next_offset = raw.get("next_offset").and_then(Value::as_u64);
    let records = raw
        .get("records")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|r| ImportRecord {
                    library: r
                        .get("library")
                        .and_then(|l| l.get("text").or(Some(l)))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    name: r
                        .get("name")
                        .and_then(|n| n.get("text").or(Some(n)))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    ordinal: r.get("ordinal").and_then(Value::as_u64),
                    hint: r.get("hint").and_then(Value::as_u64),
                    iat_rva: r.get("iat_rva").and_then(Value::as_u64),
                })
                .collect()
        })
        .unwrap_or_default();
    (records, next_offset)
}

fn parse_function_inventory(raw: &Value) -> Vec<FunctionSummary> {
    raw.get("functions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| {
                    let address = f.get("address").and_then(Value::as_str)?.to_string();
                    let named_by = f
                        .get("named_by")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(FunctionSummary {
                        address,
                        name: f.get("name").and_then(Value::as_str).map(str::to_string),
                        end: f.get("end").and_then(Value::as_str).map(str::to_string),
                        size: f.get("size").and_then(Value::as_u64),
                        confidence: f
                            .get("confidence")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        extent: f.get("extent").and_then(Value::as_str).map(str::to_string),
                        named_by,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_line_source(val: Option<&Value>) -> Option<LineSource> {
    let obj = val?.as_object()?;
    Some(LineSource {
        address: obj.get("address").and_then(Value::as_str).map(str::to_string),
        bytes: obj.get("bytes").and_then(Value::as_str).map(str::to_string),
        size: obj.get("size").and_then(Value::as_u64),
    })
}

fn parse_decompile_lines(raw: &Value) -> Vec<DecompileLine> {
    raw.get("lines")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|line| DecompileLine {
                    text: line
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    source: parse_line_source(line.get("source")),
                    control_address: line
                        .get("control_address")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    control_source: parse_line_source(line.get("control_source")),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_decompile_value(
    target_path: &Path,
    target_sha256: String,
    query: String,
    raw: Value,
) -> DecompileResult {
    let lines = parse_decompile_lines(&raw);
    let pseudocode = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let dec = raw.get("decompilation");
    let func = raw.get("function");
    DecompileResult {
        target_path: target_path.to_string_lossy().into_owned(),
        target_sha256,
        binary_id: raw
            .get("binary_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        query,
        status: raw.get("status").and_then(Value::as_str).map(str::to_string),
        analysis_status: raw
            .get("analysis_status")
            .and_then(Value::as_str)
            .map(str::to_string),
        address: raw
            .get("address")
            .or_else(|| func.and_then(|f| f.get("address")))
            .and_then(Value::as_str)
            .map(str::to_string),
        function_name: func
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        artifact_id: dec
            .and_then(|d| d.get("artifact_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        graph_artifact_id: dec
            .and_then(|d| d.get("graph_artifact_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        ir_status: dec
            .and_then(|d| d.get("ir_status"))
            .and_then(Value::as_str)
            .map(str::to_string),
        ssa_status: dec
            .and_then(|d| d.get("ssa_status"))
            .and_then(Value::as_str)
            .map(str::to_string),
        decompile_status: dec
            .and_then(|d| d.get("status"))
            .and_then(Value::as_str)
            .map(str::to_string),
        line_count: dec.and_then(|d| d.get("line_count")).and_then(Value::as_u64),
        lines,
        pseudocode,
        raw,
    }
}

fn parse_strings_value(
    target_path: &Path,
    target_sha256: String,
    query: Option<String>,
    raw: Value,
) -> StringsResult {
    let binary_id = raw
        .get("index")
        .and_then(|i| i.get("binary_id"))
        .or_else(|| raw.get("binary_id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let strings = raw
        .get("strings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|s| StringRecord {
                    ordinal: s.get("ordinal").and_then(Value::as_u64),
                    file_offset: s.get("file_offset").and_then(Value::as_u64),
                    address: s.get("address").and_then(Value::as_str).map(str::to_string),
                    section: s.get("section").and_then(Value::as_str).map(str::to_string),
                    encoding: s.get("encoding").and_then(Value::as_str).map(str::to_string),
                    byte_length: s.get("byte_length").and_then(Value::as_u64),
                    chars: s.get("chars").and_then(Value::as_u64),
                    nul_terminated: s.get("nul_terminated").and_then(Value::as_bool),
                    evidence: s.get("evidence").and_then(Value::as_str).map(str::to_string),
                    confidence: s
                        .get("confidence")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    text: s
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    StringsResult {
        target_path: target_path.to_string_lossy().into_owned(),
        target_sha256,
        binary_id,
        status: raw.get("status").and_then(Value::as_str).map(str::to_string),
        query,
        total: raw.get("total").and_then(Value::as_u64),
        next_offset: raw.get("next_offset").and_then(Value::as_u64),
        strings,
        raw,
    }
}

fn parse_xrefs_value(
    target_path: &Path,
    target_sha256: String,
    query: String,
    raw: Value,
) -> XrefsResult {
    let mut by_kind = BTreeMap::new();
    if let Some(obj) = raw.get("by_kind").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(count) = v.as_u64() {
                by_kind.insert(k.clone(), count);
            }
        }
    }
    let partial = raw
        .get("partial")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let references = raw
        .get("references")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    XrefsResult {
        target_path: target_path.to_string_lossy().into_owned(),
        target_sha256,
        binary_id: raw
            .get("binary_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        query,
        status: raw.get("status").and_then(Value::as_str).map(str::to_string),
        subject: raw.get("subject").cloned().unwrap_or(Value::Null),
        total: raw.get("total").and_then(Value::as_u64),
        by_kind,
        references,
        partial,
        note: raw.get("note").and_then(Value::as_str).map(str::to_string),
        raw,
    }
}

// ---------------------------------------------------------------------------
// Bounded subprocess execution
// ---------------------------------------------------------------------------

struct CapturedOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn read_bounded<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
    overflow_flag: Arc<AtomicBool>,
) -> thread::JoinHandle<io::Result<(Vec<u8>, bool)>> {
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut exceeded = false;
        loop {
            let n = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if exceeded {
                // Keep draining into fixed stack buffer to EOF so the child never
                // deadlocks on a full OS pipe buffer while parent reacts to overflow.
                continue;
            }
            if n > limit.saturating_sub(out.len()) {
                let remaining = limit.saturating_sub(out.len());
                out.extend_from_slice(&chunk[..remaining]);
                exceeded = true;
                overflow_flag.store(true, Ordering::Release);
                continue;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        Ok((out, exceeded))
    })
}

fn format_command(bin: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(bin.to_string_lossy().into_owned());
    parts.extend(args.iter().cloned());
    parts.join(" ")
}

fn run_bounded_process(
    bin: &Path,
    args: &[String],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<CapturedOutput, PeEngineError> {
    let cmd_str = format_command(bin, args);
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|source| PeEngineError::Io {
        context: format!("spawn `{cmd_str}`"),
        source,
    })?;

    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take().expect("stderr piped");
    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stderr_overflow = Arc::new(AtomicBool::new(false));
    let stdout_handle = read_bounded(stdout_pipe, max_output_bytes, Arc::clone(&stdout_overflow));
    let stderr_handle = read_bounded(stderr_pipe, max_output_bytes, Arc::clone(&stderr_overflow));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if stdout_overflow.load(Ordering::Acquire)
                    || stderr_overflow.load(Ordering::Acquire)
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    let stream = if stdout_overflow.load(Ordering::Acquire) {
                        "stdout"
                    } else {
                        "stderr"
                    };
                    return Err(PeEngineError::OutputLimitExceeded {
                        command: cmd_str,
                        stream,
                        limit: max_output_bytes,
                    });
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(PeEngineError::Timeout {
                        command: cmd_str,
                        timeout,
                    });
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(PeEngineError::Io {
                    context: format!("wait for `{cmd_str}`"),
                    source,
                });
            }
        }
    };

    let (stdout, stdout_exceeded) = stdout_handle
        .join()
        .map_err(|_| PeEngineError::Io {
            context: format!("stdout reader thread panicked for `{cmd_str}`"),
            source: io::Error::other("reader panic"),
        })?
        .map_err(|source| PeEngineError::Io {
            context: format!("read stdout of `{cmd_str}`"),
            source,
        })?;
    let (stderr, stderr_exceeded) = stderr_handle
        .join()
        .map_err(|_| PeEngineError::Io {
            context: format!("stderr reader thread panicked for `{cmd_str}`"),
            source: io::Error::other("reader panic"),
        })?
        .map_err(|source| PeEngineError::Io {
            context: format!("read stderr of `{cmd_str}`"),
            source,
        })?;

    if stdout_exceeded {
        return Err(PeEngineError::OutputLimitExceeded {
            command: cmd_str,
            stream: "stdout",
            limit: max_output_bytes,
        });
    }
    if stderr_exceeded {
        return Err(PeEngineError::OutputLimitExceeded {
            command: cmd_str,
            stream: "stderr",
            limit: max_output_bytes,
        });
    }

    Ok(CapturedOutput {
        status,
        stdout,
        stderr,
    })
}

fn extract_zword_error_message(stdout: &str, stderr: &str) -> Option<String> {
    for candidate in [stdout.trim(), stderr.trim()] {
        if candidate.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(candidate)
            && let Some(msg) = v.get("message").and_then(Value::as_str)
        {
            return Some(msg.to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// PeEngine
// ---------------------------------------------------------------------------

/// Typed adapter wrapping the received `zword.exe` PE reverse-engineering engine.
#[derive(Debug, Clone)]
pub struct PeEngine {
    config: ZwordConfig,
}

impl PeEngine {
    /// Create a new engine adapter from a [`ZwordConfig`].
    pub fn new(config: ZwordConfig) -> Self {
        Self { config }
    }

    /// Create an engine adapter using [`ZwordConfig::resolve`].
    pub fn auto() -> Self {
        Self::new(ZwordConfig::resolve(None))
    }

    /// Access the active configuration.
    pub fn config(&self) -> &ZwordConfig {
        &self.config
    }

    /// Lightweight check whether the configured `zword.exe` path exists as a file.
    pub fn is_available(&self) -> bool {
        self.config.bin_path.is_file()
    }

    /// Query `zword.exe --version` to verify the binary executes.
    pub fn version(&self) -> Result<String, PeEngineError> {
        self.ensure_binary()?;
        let args = vec!["--version".to_string()];
        let out = run_bounded_process(
            &self.config.bin_path,
            &args,
            self.config.timeout,
            self.config.max_output_bytes,
        )?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            let msg = extract_zword_error_message(&stdout, &stderr);
            let acl_rejected = msg.as_deref().is_some_and(is_acl_rejection);
            return Err(PeEngineError::NonZeroExit {
                command: format_command(&self.config.bin_path, &args),
                code: out.status.code(),
                stdout,
                stderr,
                message: msg,
                acl_rejected,
            });
        }
        Ok(stdout.trim().to_string())
    }

    /// Inspect a binary's metadata, format, sections, and (when an isolated store
    /// can be used) its PE exports and imports summaries.
    pub fn inspect(&self, target: &Path) -> Result<InspectResult, PeEngineError> {
        self.ensure_ready(target)?;
        let target_sha256 = sha256_file(target)?;

        let raw_inspect = self.run_json(&args_inspect(target))?;
        let mut result = parse_inspect_value(target, target_sha256, raw_inspect);

        // Import into the configured store to obtain binary_id and page exports/imports.
        match self.import_target(target) {
            Ok(bid) => {
                result.binary_id = Some(bid.clone());
                match self.run_json(&args_pe_exports(&self.config, &bid, 0, DEFAULT_PAGE_LIMIT)) {
                    Ok(val) => {
                        let (exports, next) = parse_exports_page(&val);
                        result.exports = exports;
                        result.exports_next_offset = next;
                    }
                    Err(e) => result.warnings.push(format!("pe-exports unavailable: {e}")),
                }
                match self.run_json(&args_pe_imports(&self.config, &bid, 0, DEFAULT_PAGE_LIMIT)) {
                    Ok(val) => {
                        let (imports, next) = parse_imports_page(&val);
                        result.imports = imports;
                        result.imports_next_offset = next;
                    }
                    Err(e) => result.warnings.push(format!("pe-imports unavailable: {e}")),
                }
            }
            Err(e) => {
                result
                    .warnings
                    .push(format!("import skipped (metadata-only inspect returned): {e}"));
            }
        }

        Ok(result)
    }

    /// Decompile a single function by name or `0x` virtual address, requesting
    /// full detail and per-line byte-level source citations (`--evidence`).
    pub fn decompile_function(
        &self,
        target: &Path,
        func: &str,
    ) -> Result<DecompileResult, PeEngineError> {
        self.ensure_ready(target)?;
        let func = func.trim();
        validate_non_flag_arg("function name or address", func)?;
        let target_sha256 = sha256_file(target)?;
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_decompile(&self.config, &target_str, func))?;
        Ok(parse_decompile_value(
            target,
            target_sha256,
            func.to_string(),
            raw,
        ))
    }

    /// List exports and discovered functions, then run a bounded decompilation sweep.
    pub fn decompile_all(
        &self,
        target: &Path,
        limit: Option<usize>,
    ) -> Result<DecompileSweepResult, PeEngineError> {
        self.ensure_ready(target)?;
        let max_funcs = limit.unwrap_or(DEFAULT_DECOMPILE_ALL_LIMIT);
        let target_sha256 = sha256_file(target)?;
        let binary_id = self.import_target(target)?;

        // Collect all named PE exports across pages.
        let mut warnings = Vec::new();
        let mut exports = Vec::new();
        let mut offset = 0usize;
        loop {
            let page = match self.run_json(&args_pe_exports(
                &self.config,
                &binary_id,
                offset,
                DEFAULT_PAGE_LIMIT,
            )) {
                Ok(v) => v,
                Err(e) => {
                    warnings.push(format!("pe-exports page at offset {offset} failed: {e}"));
                    break;
                }
            };
            let (rows, next) = parse_exports_page(&page);
            if rows.is_empty() {
                break;
            }
            exports.extend(rows);
            match next {
                Some(n) if (n as usize) > offset => offset = n as usize,
                _ => break,
            }
        }

        // Collect discovered function inventory (bounded to max_funcs or DEFAULT_PAGE_LIMIT).
        let inv_limit = max_funcs.max(DEFAULT_PAGE_LIMIT);
        let functions = match self.run_json(&args_preview_function_inventory(
            &self.config,
            target,
            0,
            inv_limit,
        )) {
            Ok(v) => parse_function_inventory(&v),
            Err(e) => {
                warnings.push(format!("preview-function-inventory failed: {e}"));
                Vec::new()
            }
        };

        // Build deduplicated target list: prefer named non-forwarded exports first,
        // then fill remaining budget from discovered functions.
        let mut candidates: Vec<String> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for exp in &exports {
            if exp.forwarder.is_some() {
                continue;
            }
            if let Some(name) = &exp.name
                && !name.is_empty()
                && seen.insert(name.clone())
            {
                candidates.push(name.clone());
            }
        }
        for func in &functions {
            let key = func.name.clone().unwrap_or_else(|| func.address.clone());
            if seen.insert(key.clone()) {
                candidates.push(key);
            }
        }

        let truncated = candidates.len() > max_funcs;
        candidates.truncate(max_funcs);

        let mut decompiled = Vec::new();
        let mut failures = Vec::new();
        let binary_id_str = binary_id.as_str();
        for cand in &candidates {
            if cand.starts_with('-') {
                failures.push(DecompileFailure {
                    target: cand.clone(),
                    error: "refusing candidate starting with '-' (potential flag injection)"
                        .to_string(),
                });
                continue;
            }
            match self.run_json(&args_decompile(&self.config, binary_id_str, cand)) {
                Ok(raw) => decompiled.push(parse_decompile_value(
                    target,
                    target_sha256.clone(),
                    cand.clone(),
                    raw,
                )),
                Err(e) => failures.push(DecompileFailure {
                    target: cand.clone(),
                    error: e.to_string(),
                }),
            }
        }

        Ok(DecompileSweepResult {
            target_path: target.to_string_lossy().into_owned(),
            target_sha256,
            binary_id,
            exports,
            functions,
            attempted: candidates.len(),
            truncated,
            decompiled,
            failures,
            warnings,
        })
    }

    /// Extract or filter ASCII, UTF-8, and UTF-16LE strings using `zword strings`.
    pub fn strings(
        &self,
        target: &Path,
        query: Option<&str>,
        limit: Option<usize>,
    ) -> Result<StringsResult, PeEngineError> {
        self.ensure_ready(target)?;
        if let Some(q) = query
            && !q.is_empty()
        {
            validate_non_flag_arg("string query", q)?;
        }
        let target_sha256 = sha256_file(target)?;
        let lim = limit.unwrap_or(DEFAULT_PAGE_LIMIT);
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_strings(&self.config, &target_str, query, lim))?;
        Ok(parse_strings_value(
            target,
            target_sha256,
            query.map(str::to_string),
            raw,
        ))
    }

    /// Find strings and the functions referencing them via `zword find-string`.
    pub fn find_string_refs(
        &self,
        target: &Path,
        text: &str,
        limit: Option<usize>,
    ) -> Result<FindStringRefsResult, PeEngineError> {
        self.ensure_ready(target)?;
        validate_non_flag_arg("string search text", text)?;
        let target_sha256 = sha256_file(target)?;
        let lim = limit.unwrap_or(8);
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_find_string(&self.config, &target_str, text, lim))?;
        let matches = raw
            .get("strings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(FindStringRefsResult {
            target_path: target.to_string_lossy().into_owned(),
            target_sha256,
            binary_id: raw
                .get("binary_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            status: raw.get("status").and_then(Value::as_str).map(str::to_string),
            query: text.to_string(),
            total: raw.get("total").and_then(Value::as_u64),
            matches,
            raw,
        })
    }

    /// List cross-references to a symbol name or `0x` address via `zword xrefs`.
    pub fn xrefs(
        &self,
        target: &Path,
        symbol_or_addr: &str,
    ) -> Result<XrefsResult, PeEngineError> {
        self.ensure_ready(target)?;
        let sym = symbol_or_addr.trim();
        validate_non_flag_arg("symbol or address", sym)?;
        let target_sha256 = sha256_file(target)?;
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_xrefs(&self.config, &target_str, sym, DEFAULT_PAGE_LIMIT))?;
        Ok(parse_xrefs_value(target, target_sha256, sym.to_string(), raw))
    }

    /// List direct callers of `func` via `zword callers --detail brief`.
    pub fn callers(
        &self,
        target: &Path,
        func: &str,
        limit: usize,
    ) -> Result<Vec<String>, PeEngineError> {
        self.ensure_ready(target)?;
        let sym = func.trim();
        validate_non_flag_arg("function or address", sym)?;
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_callgraph("callers", &self.config, &target_str, sym, limit))?;
        Ok(extract_callgraph_addrs(&raw, "callers"))
    }

    /// List direct internal callees of `func` via `zword callees --detail brief`.
    pub fn callees(
        &self,
        target: &Path,
        func: &str,
        limit: usize,
    ) -> Result<Vec<String>, PeEngineError> {
        self.ensure_ready(target)?;
        let sym = func.trim();
        validate_non_flag_arg("function or address", sym)?;
        let target_str = target.to_string_lossy();
        let raw = self.run_json(&args_callgraph("callees", &self.config, &target_str, sym, limit))?;
        Ok(extract_callgraph_addrs(&raw, "callees"))
    }

    /// Discover direct internal `0x...` callers + callees of `func` (deduplicated, excluding `func`).
    pub fn neighbors(
        &self,
        target: &Path,
        func: &str,
        per_dir_limit: usize,
    ) -> Vec<String> {
        let self_norm = func.trim().to_ascii_lowercase();
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for list in [
            self.callers(target, func, per_dir_limit).unwrap_or_default(),
            self.callees(target, func, per_dir_limit).unwrap_or_default(),
        ] {
            for addr in list {
                let norm = addr.to_ascii_lowercase();
                if norm != self_norm && is_hex_address(&norm) && seen.insert(norm.clone()) {
                    out.push(norm);
                }
            }
        }
        out
    }

    /// Retrieve structured decompilation evidence wrapped with the target's SHA-256.
    ///
    /// `id_or_func` accepts:
    /// - `"<0xaddr>:<64-hex artifact_id>"` to read a pinned decompilation (and its
    ///   diagnostics) directly via `zword read-decompilation` /
    ///   `zword read-decompilation-diagnostics`;
    /// - a function name or `0x` virtual address to run `zword decompile --evidence --detail full`.
    pub fn evidence_get(
        &self,
        target: &Path,
        id_or_func: &str,
    ) -> Result<EvidenceBundle, PeEngineError> {
        self.ensure_ready(target)?;
        let source_sha256 = sha256_file(target)?;
        match parse_evidence_selector(id_or_func)? {
            EvidenceSelector::Pinned {
                address,
                artifact_id,
            } => {
                // Zword's binary_id is the SHA-256 digest of the input bytes.
                let binary_id = source_sha256.clone();
                let raw = self.run_json(&args_read_decompilation(
                    &self.config,
                    &binary_id,
                    &address,
                    &artifact_id,
                    0,
                    DEFAULT_PAGE_LIMIT,
                ))?;
                let mut warnings = Vec::new();
                let diagnostics = match self.run_json(&args_read_decompilation_diagnostics(
                    &self.config,
                    &binary_id,
                    &address,
                    &artifact_id,
                    0,
                    DEFAULT_PAGE_LIMIT,
                )) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        warnings.push(format!("read-decompilation-diagnostics failed: {e}"));
                        None
                    }
                };
                let lines = parse_decompile_lines(&raw);
                Ok(EvidenceBundle {
                    source_sha256,
                    target_path: target.to_string_lossy().into_owned(),
                    binary_id: Some(binary_id),
                    query: id_or_func.trim().to_string(),
                    mode: "pinned".to_string(),
                    address: Some(address),
                    artifact_id: Some(artifact_id),
                    graph_artifact_id: None,
                    status: raw.get("status").and_then(Value::as_str).map(str::to_string),
                    lines,
                    diagnostics,
                    warnings,
                    raw,
                })
            }
            EvidenceSelector::FunctionOrAddress(func) => {
                let target_str = target.to_string_lossy();
                let raw = self.run_json(&args_decompile(&self.config, &target_str, &func))?;
                let dec = parse_decompile_value(
                    target,
                    source_sha256.clone(),
                    func.clone(),
                    raw.clone(),
                );
                let mut warnings = Vec::new();
                let diagnostics = match (&dec.binary_id, &dec.address, &dec.artifact_id) {
                    (Some(bid), Some(addr), Some(art)) => {
                        match self.run_json(&args_read_decompilation_diagnostics(
                            &self.config,
                            bid,
                            addr,
                            art,
                            0,
                            DEFAULT_PAGE_LIMIT,
                        )) {
                            Ok(v) => Some(v),
                            Err(e) => {
                                warnings
                                    .push(format!("read-decompilation-diagnostics failed: {e}"));
                                None
                            }
                        }
                    }
                    _ => None,
                };
                Ok(EvidenceBundle {
                    source_sha256,
                    target_path: dec.target_path,
                    binary_id: dec.binary_id,
                    query: func,
                    mode: "decompile".to_string(),
                    address: dec.address,
                    artifact_id: dec.artifact_id,
                    graph_artifact_id: dec.graph_artifact_id,
                    status: dec.status,
                    lines: dec.lines,
                    diagnostics,
                    warnings,
                    raw,
                })
            }
        }
    }

    fn import_target(&self, target: &Path) -> Result<String, PeEngineError> {
        let raw = self.run_json(&args_import(&self.config, target))?;
        parse_import_binary_id(&raw).ok_or_else(|| PeEngineError::InvalidInput(
            "zword import JSON reply did not include binary_id".to_string(),
        ))
    }

    fn ensure_binary(&self) -> Result<(), PeEngineError> {
        if self.is_available() {
            Ok(())
        } else {
            Err(PeEngineError::BinaryMissing {
                searched: vec![self.config.bin_path.clone()],
            })
        }
    }

    fn ensure_ready(&self, target: &Path) -> Result<(), PeEngineError> {
        self.ensure_binary()?;
        if !target.is_file() {
            return Err(PeEngineError::TargetMissing {
                path: target.to_path_buf(),
            });
        }
        Ok(())
    }

    fn run_json(&self, args: &[String]) -> Result<Value, PeEngineError> {
        let out = run_bounded_process(
            &self.config.bin_path,
            args,
            self.config.timeout,
            self.config.max_output_bytes,
        )?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let cmd_str = format_command(&self.config.bin_path, args);
        if !out.status.success() {
            let msg = extract_zword_error_message(&stdout, &stderr);
            let acl_rejected = msg.as_deref().is_some_and(is_acl_rejection);
            return Err(PeEngineError::NonZeroExit {
                command: cmd_str,
                code: out.status.code(),
                stdout,
                stderr,
                message: msg,
                acl_rejected,
            });
        }
        serde_json::from_str::<Value>(stdout.trim()).map_err(|source| PeEngineError::JsonParse {
            command: cmd_str,
            raw_preview: preview_text(stdout.trim(), 240),
            source,
        })
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolve_priority_explicit_env_default_path() {
        let default = Path::new(r"C:\default\zword.exe");
        let explicit = Path::new(r"C:\explicit\zword.exe");
        let env = OsStr::new(r"C:\env\zword.exe");

        // Explicit wins even if nothing exists.
        assert_eq!(
            resolve_bin_path(Some(explicit), Some(env), default, None, |_| false),
            explicit
        );
        // Env wins over default when explicit absent.
        assert_eq!(
            resolve_bin_path(None, Some(env), default, None, |p| p == default),
            PathBuf::from(env)
        );
        // Default wins over PATH when present.
        let path_env = OsStr::new(r"C:\pathdir");
        assert_eq!(
            resolve_bin_path(None, None, default, Some(path_env), |p| {
                p == default || p.starts_with(r"C:\pathdir")
            }),
            default
        );
        // Falls back to PATH when default missing.
        let expected_path_hit = PathBuf::from(r"C:\pathdir").join(zword_binary_names()[0]);
        assert_eq!(
            resolve_bin_path(None, None, default, Some(path_env), |p| p == expected_path_hit),
            expected_path_hit
        );
        // Falls back to default when nothing exists anywhere.
        assert_eq!(
            resolve_bin_path(None, None, default, Some(path_env), |_| false),
            default
        );
    }

    #[test]
    fn resolve_zword_finds_bundled_layout_without_cwd_or_env() {
        let exe_dir = Path::new(r"C:\tools\Sub-REx64");
        let sub = exe_dir.join("zword").join("zword.exe");
        let flat = exe_dir.join("zword.exe");
        let cwd_default = Path::new("zword.exe");

        // Nested `zword/zword.exe` found when neither explicit nor ZWORD_BIN is set.
        assert_eq!(
            resolve_zword_with_exe_dir(None, None, Some(exe_dir), cwd_default, None, |p| p == sub),
            sub
        );
        // Flat beside-exe binary wins over nested when both exist.
        assert_eq!(
            resolve_zword_with_exe_dir(None, None, Some(exe_dir), cwd_default, None, |p| p == flat || p == sub),
            flat
        );
        // ZWORD_BIN wins over bundled locations.
        let env_bin = PathBuf::from(r"C:\custom\zword.exe");
        assert_eq!(
            resolve_zword_with_exe_dir(
                None,
                Some(env_bin.as_os_str()),
                Some(exe_dir),
                cwd_default,
                None,
                |p| p == sub
            ),
            env_bin
        );
        // Falls back to PATH when bundled locations do not exist.
        let path_env = OsStr::new(r"C:\onpath");
        let on_path = PathBuf::from(r"C:\onpath").join("zword.exe");
        assert_eq!(
            resolve_zword_with_exe_dir(
                None,
                None,
                Some(exe_dir),
                cwd_default,
                Some(path_env),
                |p| p == on_path
            ),
            on_path
        );
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn arg_builders_match_verified_cli() {
        let cfg = ZwordConfig::from_bin(DEFAULT_ZWORD_BIN)
            .with_store_dir(r"C:\store\iso")
            .with_budget_ms(12_345);
        let target = Path::new(r"C:\samples\app.dll");

        assert_eq!(
            args_inspect(target),
            vec!["inspect", r"C:\samples\app.dll", "--pe-detail"]
        );
        assert_eq!(
            args_import(&cfg, target),
            vec!["import", r"C:\samples\app.dll", "--store", r"C:\store\iso"]
        );
        assert_eq!(
            args_pe_exports(&cfg, "abc", 8, 32),
            vec![
                "pe-exports",
                "abc",
                "--offset",
                "8",
                "--limit",
                "32",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_pe_imports(&cfg, "abc", 0, 16),
            vec![
                "pe-imports",
                "abc",
                "--offset",
                "0",
                "--limit",
                "16",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_decompile(&cfg, r"C:\samples\app.dll", "zAdd"),
            vec![
                "decompile",
                r"C:\samples\app.dll",
                "zAdd",
                "--evidence",
                "--detail",
                "full",
                "--budget-ms",
                "12345",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_strings(&cfg, "abc", Some("zAdd"), 10),
            vec![
                "strings",
                "abc",
                "--query",
                "zAdd",
                "--ignore-case",
                "--limit",
                "10",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_strings(&cfg, "abc", None, 10),
            vec![
                "strings",
                "abc",
                "--limit",
                "10",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_find_string(&cfg, "abc", "hello", 999),
            vec![
                "find-string",
                "abc",
                "hello",
                "--detail",
                "full",
                "--budget-ms",
                "12345",
                "--limit",
                "32",
                "--store",
                r"C:\store\iso"
            ]
        );
        assert_eq!(
            args_xrefs(&cfg, "abc", "0x180001000", 32),
            vec![
                "xrefs",
                "abc",
                "0x180001000",
                "--detail",
                "full",
                "--budget-ms",
                "12345",
                "--limit",
                "32",
                "--store",
                r"C:\store\iso"
            ]
        );
        let cfg_no_store = ZwordConfig::from_bin(DEFAULT_ZWORD_BIN);
        assert_eq!(
            args_import(&cfg_no_store, target),
            vec!["import", r"C:\samples\app.dll"]
        );
    }

    #[test]
    fn evidence_selector_variants() {
        let art = "11071e437f71eece4c9272eb88a96b68178a47765ecea6f07ab05fca6f196061";
        assert_eq!(
            parse_evidence_selector(&format!("0x180001000:{art}")).unwrap(),
            EvidenceSelector::Pinned {
                address: "0x180001000".to_string(),
                artifact_id: art.to_string(),
            }
        );
        assert_eq!(
            parse_evidence_selector("zAdd").unwrap(),
            EvidenceSelector::FunctionOrAddress("zAdd".to_string())
        );
        assert_eq!(
            parse_evidence_selector("0x180001000").unwrap(),
            EvidenceSelector::FunctionOrAddress("0x180001000".to_string())
        );
        assert!(parse_evidence_selector(art).is_err());
        assert!(parse_evidence_selector("   ").is_err());
    }

    #[test]
    fn acl_rejection_detector_matches_zword_message() {
        assert!(is_acl_rejection(
            r"generated output path C:\Users\Alice\AppData: Windows path grants replacement rights to another principal"
        ));
        assert!(!is_acl_rejection("file not found"));
    }

    #[test]
    fn parsers_match_real_zword_json_shapes() {
        let inspect_json = json!({
            "kind": "pe",
            "size": 103424,
            "image": {
                "format": "pe",
                "architecture": "x86_64",
                "entry": "0x180001440",
                "segments": [
                    {"name": ".text", "address": "0x180001000", "executable": true, "readable": true, "writable": false}
                ]
            },
            "pe_header": {
                "optional": {"image_base": "0x180000000", "subsystem_name": "windows_gui"},
                "sections": [
                    {"name": ".text", "virtual_size": 53040, "raw_offset": 1024, "raw_size": 53248, "executable": true}
                ]
            }
        });
        let insp = parse_inspect_value(Path::new("fixture.dll"), "aa".repeat(32), inspect_json);
        assert_eq!(insp.kind.as_deref(), Some("pe"));
        assert_eq!(insp.architecture.as_deref(), Some("x86_64"));
        assert_eq!(insp.image_base.as_deref(), Some("0x180000000"));
        assert_eq!(insp.sections.len(), 1);
        assert_eq!(insp.sections[0].name, ".text");
        assert_eq!(insp.sections[0].executable, Some(true));

        let exports_json = json!({
            "status": "complete",
            "offset": 0,
            "limit": 16,
            "next_offset": null,
            "records": [
                {"ordinal": 1, "name": {"text": "zAdd", "file_offset": 91417}, "target_rva": 4096, "target_file_offset": 1024, "forwarder": null}
            ]
        });
        let (exps, next) = parse_exports_page(&exports_json);
        assert_eq!(next, None);
        assert_eq!(exps.len(), 1);
        assert_eq!(exps[0].name.as_deref(), Some("zAdd"));
        assert_eq!(exps[0].ordinal, Some(1));

        let dec_json = json!({
            "status": "complete",
            "analysis_status": "complete",
            "binary_id": "0b8eab45adea28050ba524ab23604a9a0d96234052707f7e709aa1759390a9b7",
            "address": "0x180001000",
            "function": {"address": "0x180001000", "name": "zAdd"},
            "decompilation": {
                "artifact_id": "11071e437f71eece4c9272eb88a96b68178a47765ecea6f07ab05fca6f196061",
                "graph_artifact_id": "40f7970cca7bee9eb57c17a4cf6166ebaf26dacee3fb62ddd443110cca002b62",
                "ir_status": "complete",
                "ssa_status": "complete",
                "status": "complete",
                "line_count": 3
            },
            "lines": [
                {"source": null, "text": "uint64_t zAdd(uint64_t rcx, uint64_t rdx) {"},
                {"source": {"address": "0x180001000", "bytes": "8d0411", "size": 3}, "text": "    return (uint32_t)(rcx + rdx);"},
                {"source": null, "text": "}"}
            ]
        });
        let dec = parse_decompile_value(
            Path::new("fixture.dll"),
            "0b8eab45adea28050ba524ab23604a9a0d96234052707f7e709aa1759390a9b7".to_string(),
            "zAdd".to_string(),
            dec_json,
        );
        assert_eq!(dec.function_name.as_deref(), Some("zAdd"));
        assert_eq!(dec.lines.len(), 3);
        assert_eq!(
            dec.lines[1].source.as_ref().and_then(|s| s.bytes.as_deref()),
            Some("8d0411")
        );
        assert!(dec.pseudocode.contains("return (uint32_t)(rcx + rdx);"));

        let xrefs_json = json!({
            "status": "partial",
            "by_kind": {"call": 2},
            "partial": ["reference_index"],
            "references": [{"from": "0x180001200"}],
            "subject": {"function": {"address": "0x180001000", "name": "zAdd"}},
            "total": 1,
            "note": "partial index"
        });
        let xr = parse_xrefs_value(Path::new("fixture.dll"), "bb".repeat(32), "zAdd".to_string(), xrefs_json);
        assert_eq!(xr.by_kind.get("call"), Some(&2));
        assert_eq!(xr.partial, vec!["reference_index".to_string()]);
        assert_eq!(xr.total, Some(1));
    }

    #[test]
    fn read_bounded_drains_past_limit_without_hanging() {
        let payload = vec![b'X'; 64 * 1024 + 17];
        let cursor = io::Cursor::new(payload);
        let overflow = Arc::new(AtomicBool::new(false));
        let handle = read_bounded(cursor, 1024, Arc::clone(&overflow));
        let (buf, exceeded) = handle.join().expect("reader thread").expect("io ok");
        assert!(exceeded);
        assert!(overflow.load(Ordering::Acquire));
        assert_eq!(buf.len(), 1024);

        // Exact fit does not trigger overflow.
        let exact = io::Cursor::new(vec![b'Y'; 1024]);
        let overflow_exact = Arc::new(AtomicBool::new(false));
        let (buf_exact, exceeded_exact) = read_bounded(exact, 1024, Arc::clone(&overflow_exact))
            .join()
            .expect("reader thread")
            .expect("io ok");
        assert!(!exceeded_exact);
        assert!(!overflow_exact.load(Ordering::Acquire));
        assert_eq!(buf_exact.len(), 1024);
    }

    #[test]
    fn rejects_leading_dash_flag_injection() {
        assert!(validate_non_flag_arg("function", "-help").is_err());
        assert!(validate_non_flag_arg("symbol", "--store").is_err());
        assert!(validate_non_flag_arg("query", "-").is_err());
        assert!(validate_non_flag_arg("query", "").is_err());
        assert!(validate_non_flag_arg("function", "zAdd").is_ok());
        assert!(validate_non_flag_arg("function", "0x180001000").is_ok());

        assert!(matches!(
            parse_evidence_selector("--version"),
            Err(PeEngineError::InvalidInput(_))
        ));
        assert!(matches!(
            parse_evidence_selector("zAdd"),
            Ok(EvidenceSelector::FunctionOrAddress(s)) if s == "zAdd"
        ));
    }

    #[test]
    fn missing_binary_returns_typed_error() {
        let engine = PeEngine::new(ZwordConfig::from_bin(r"C:\nonexistent\zword_missing.exe"));
        assert!(!engine.is_available());
        let err = engine.version().unwrap_err();
        assert!(matches!(err, PeEngineError::BinaryMissing { .. }));
    }

    #[test]
    fn optional_real_zword_smoke_test() {
        // Opt-in via ZWORD_SMOKE_STORE (must be an owner-only directory on Windows
        // so Zword's windows_path_trust check accepts it) and optional ZWORD_SMOKE_TARGET.
        let Some(store_dir) = std::env::var_os("ZWORD_SMOKE_STORE") else {
            return;
        };
        let target = std::env::var_os("ZWORD_SMOKE_TARGET")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from("fixture_original.dll")
            });
        let engine = PeEngine::new(ZwordConfig::resolve(None).with_store_dir(store_dir));
        assert!(
            engine.is_available(),
            "ZWORD_SMOKE_STORE set but zword binary not found (set ZWORD_BIN or PATH)"
        );
        assert!(target.is_file(), "smoke target DLL not found: {}", target.display());
        let ver = engine.version().expect("zword --version");
        assert!(ver.starts_with("zword "));
        let insp = engine.inspect(&target).expect("inspect");
        assert_eq!(insp.kind.as_deref(), Some("pe"));
        let dec = engine.decompile_function(&target, "zAdd").expect("decompile zAdd");
        assert_eq!(dec.function_name.as_deref(), Some("zAdd"));
        assert!(dec.artifact_id.is_some());
        let ev = engine.evidence_get(&target, "zAdd").expect("evidence_get");
        assert_eq!(ev.source_sha256, dec.target_sha256);
    }
}
