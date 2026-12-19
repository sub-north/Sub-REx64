//! Native PE MCP tool namespace (`pe_*`), CLI dispatcher, owner-only Zword store
//! resolver, PE job recipe persistence, and live MSVC fixture verifier.
//!
//! # Namespace isolation
//! All 8 MCP tools in this module live in the separate `pe_*` namespace so
//! Nanolize's 51-tool catalog and digest remain completely untouched.
//!
//! # Job recipe layout note
//! [`run_pe_job_recipe`] and [`inspect_pe_job`] follow the exact on-disk
//! conventions of `crate::job_runtime` (`state.json`, `operations.jsonl`,
//! `artifacts/<kind>-<n>.json`, canonical sorted JSON, SHA-256 `ArtifactRef`,
//! and atomic temp-file + rename writes). They are intentionally standalone
//! rather than importing `job_runtime::JobConfig` / `JobStage`, because
//! `job_runtime` requires Nanolize Git-worktree fields (`branch`, `base_commit`)
//! and a fixed 5-stage enum (`Freeze/Rewrite/Verify/Deliver/Done`) instead of
//! the 7-stage PE recipe:
//! `inspect -> freeze_original_vectors -> decompile_candidates ->
//! recompile_verify -> benchmark -> select -> deliver`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::pe_engine::{PeEngine, ZwordConfig};
use crate::pe_gate::{
    self, BehaviorEntry, FixtureArgType, FixtureArgValue, FixtureSpec, GateResult,
    SelectionThresholds,
};

/// Environment variable overriding the owner-only Zword store directory.
pub const ZWORD_STORE_ENV: &str = "ZWORD_STORE";

/// Relative directory placed under `%USERPROFILE%` when `ZWORD_STORE` is unset.
pub const DEFAULT_ZWORD_STORE_REL: &str = r"zword\sub-nano-store";

/// Default relative path (from workspace root) to the Windows x64 PE fixture source.
pub const DEFAULT_FIXTURE_C_REL: &str =
    r"archive\publish-snapshots\subnano-ultra-publish\benchmarks\windows-x64-pe\fixture.c";

/// Exact list of the 8 PE MCP tool names (strictly disjoint from Nanolize's 51 tools).
pub const PE_TOOL_NAMES: [&str; 8] = [
    "pe_inspect",
    "pe_decompile",
    "pe_strings",
    "pe_xrefs",
    "pe_evidence_get",
    "pe_gate_run",
    "pe_select",
    "pe_job_status",
];

/// The 7 ordered stages of the PE optimization/verification job recipe.
pub const PE_JOB_STAGES: [&str; 7] = [
    "inspect",
    "freeze_original_vectors",
    "decompile_candidates",
    "recompile_verify",
    "benchmark",
    "select",
    "deliver",
];

const STATE_FILE: &str = "state.json";
const JOURNAL_FILE: &str = "operations.jsonl";
const ARTIFACTS_DIR: &str = "artifacts";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Owner-only Zword store resolver
// ---------------------------------------------------------------------------

/// Resolve the default owner-only Zword `--store` directory.
///
/// Priority:
/// 1. `ZWORD_STORE` environment variable (if set and non-empty).
/// 2. `%USERPROFILE%\zword\sub-nano-store` (avoids Zword's `windows_path_trust`
///    ACL rejections that can trigger under `%TEMP%` or `Documents`).
/// 3. `$HOME/zword/sub-nano-store` (fallback on non-Windows environments).
/// 4. `./.zword-sub-nano-store` (last-resort fallback if no home env exists).
pub fn default_zword_store_dir() -> PathBuf {
    resolve_zword_store_dir(
        std::env::var_os(ZWORD_STORE_ENV).as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn resolve_zword_store_dir(
    env_store: Option<&OsStr>,
    userprofile: Option<&OsStr>,
    home: Option<&OsStr>,
) -> PathBuf {
    if let Some(val) = env_store
        && !val.is_empty()
    {
        return PathBuf::from(val);
    }
    if let Some(up) = userprofile
        && !up.is_empty()
    {
        return PathBuf::from(up).join(DEFAULT_ZWORD_STORE_REL);
    }
    if let Some(h) = home
        && !h.is_empty()
    {
        return PathBuf::from(h).join("zword").join("sub-nano-store");
    }
    PathBuf::from(".zword-sub-nano-store")
}

/// Construct a [`PeEngine`] configured with `store_override` or [`default_zword_store_dir`].
pub fn make_default_engine(store_override: Option<PathBuf>) -> PeEngine {
    let store = store_override.unwrap_or_else(default_zword_store_dir);
    let cfg = ZwordConfig::resolve(None).with_store_dir(store);
    PeEngine::new(cfg)
}

// ---------------------------------------------------------------------------
// Error type for MCP tool calls
// ---------------------------------------------------------------------------

/// Typed error returned by [`call_pe_tool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeToolError {
    /// Tool name is not in the `pe_*` namespace.
    UnknownTool { name: String },
    /// Parameter validation failed (unknown key, missing required key, bad type or range).
    InvalidParams { tool: String, message: String },
    /// Underlying PE engine, gate, job, or MSVC execution failed.
    Execution { tool: String, message: String },
}

impl fmt::Display for PeToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownTool { name } => write!(f, "unknown PE tool: {name}"),
            Self::InvalidParams { tool, message } => write!(f, "{tool}: {message}"),
            Self::Execution { tool, message } => write!(f, "{tool}: {message}"),
        }
    }
}

impl std::error::Error for PeToolError {}

impl PeToolError {
    fn invalid(tool: &str, message: impl Into<String>) -> Self {
        Self::InvalidParams {
            tool: tool.to_string(),
            message: message.into(),
        }
    }

    fn exec(tool: &str, message: impl Into<String>) -> Self {
        Self::Execution {
            tool: tool.to_string(),
            message: message.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Separate PE MCP Namespace (8 tools)
// ---------------------------------------------------------------------------

/// Return `true` if `name` belongs to the 8-tool `pe_*` MCP namespace.
pub fn is_pe_tool(name: &str) -> bool {
    PE_TOOL_NAMES.contains(&name)
}

/// Return MCP `tools/list` definitions for all 8 `pe_*` tools.
///
/// Every tool schema sets `"additionalProperties": false` and uses MCP camelCase
/// `inputSchema` matching the host server's registration format.
pub fn pe_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "pe_inspect",
            "title": "PE Inspect",
            "description": "Inspect a Windows PE binary's headers, sections, exports, and imports via Zword.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Path to the PE binary (.exe, .dll, etc.)."
                    },
                    "store": {
                        "type": "string",
                        "description": "Optional owner-only Zword --store directory override."
                    }
                },
                "required": ["target"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_decompile",
            "title": "PE Decompile",
            "description": "Decompile a single function (by name or 0x address) or run a bounded decompile_all sweep via Zword.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Path to the PE binary."
                    },
                    "function": {
                        "type": "string",
                        "description": "Optional function name or 0x virtual address. Omit to sweep exports/functions."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of functions to decompile during a sweep."
                    },
                    "store": {
                        "type": "string",
                        "description": "Optional owner-only Zword --store directory override."
                    }
                },
                "required": ["target"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_strings",
            "title": "PE Strings",
            "description": "Extract or filter ASCII, UTF-8, and UTF-16LE strings from a PE binary via Zword.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Path to the PE binary."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive substring filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of string records to return."
                    },
                    "store": {
                        "type": "string",
                        "description": "Optional owner-only Zword --store directory override."
                    }
                },
                "required": ["target"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_xrefs",
            "title": "PE Cross-References",
            "description": "List cross-references to a symbol name or 0x address inside a PE binary via Zword.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Path to the PE binary."
                    },
                    "symbol": {
                        "type": "string",
                        "description": "Symbol name or 0x virtual address to query."
                    },
                    "store": {
                        "type": "string",
                        "description": "Optional owner-only Zword --store directory override."
                    }
                },
                "required": ["target", "symbol"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_evidence_get",
            "title": "PE Evidence Get",
            "description": "Retrieve byte-level decompilation evidence for a pinned '<0xaddr>:<artifact_id>' selector or a function name/address.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Path to the PE binary."
                    },
                    "id_or_function": {
                        "type": "string",
                        "description": "Either '<0xaddr>:<64-hex artifact_id>' or a function name / 0x address."
                    },
                    "store": {
                        "type": "string",
                        "description": "Optional owner-only Zword --store directory override."
                    }
                },
                "required": ["target", "id_or_function"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_gate_run",
            "title": "PE Gate Run",
            "description": "Evaluate an existing gate result.json (does not invoke Zword/SubNano live benchmarks), persist SHA-256 bound artifacts (selection.json, selection_table.inc, gate-summary.json), and optionally run the live MSVC fixture check.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "gate_result_path": {
                        "type": "string",
                        "description": "Path to gate result.json."
                    },
                    "output_dir": {
                        "type": "string",
                        "description": "Directory to write persisted SHA-256 artifacts. Defaults to '<gate_dir>/pe-gate-artifacts'."
                    },
                    "min_improvement": {
                        "type": "number",
                        "minimum": 0.0,
                        "description": "Minimum relative improvement required to replace original (default 0.05)."
                    },
                    "max_regression": {
                        "type": "number",
                        "minimum": 0.0,
                        "description": "Maximum relative regression permitted on any metric (default 0.10)."
                    },
                    "compile_fixture": {
                        "type": "boolean",
                        "description": "When true, also run the live MSVC fixture-check against fixture.c."
                    }
                },
                "required": ["gate_result_path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_select",
            "title": "PE Select",
            "description": "Compute per-function implementation selection from a gate result.json without persisting files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "gate_result_path": {
                        "type": "string",
                        "description": "Path to gate result.json."
                    },
                    "min_improvement": {
                        "type": "number",
                        "minimum": 0.0,
                        "description": "Minimum relative improvement required to replace original (default 0.05)."
                    },
                    "max_regression": {
                        "type": "number",
                        "minimum": 0.0,
                        "description": "Maximum relative regression permitted on any metric (default 0.10)."
                    },
                    "emit_inc": {
                        "type": "boolean",
                        "description": "When true, include rendered C++ selection_table.inc content."
                    }
                },
                "required": ["gate_result_path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "pe_job_status",
            "title": "PE Job Status",
            "description": "Inspect a PE job recipe directory, reporting stage progress and verifying SHA-256 digests of all saved artifacts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_dir": {
                        "type": "string",
                        "description": "Path to the PE job directory."
                    }
                },
                "required": ["job_dir"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
    ]
}

// ---------------------------------------------------------------------------
// Strict MCP parameter validation helpers
// ---------------------------------------------------------------------------

fn expect_object<'a>(tool: &str, args: &'a Value) -> Result<&'a Map<String, Value>, PeToolError> {
    args.as_object()
        .ok_or_else(|| PeToolError::invalid(tool, "arguments must be a JSON object"))
}

fn reject_unknown_keys(
    tool: &str,
    map: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), PeToolError> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(PeToolError::invalid(
                tool,
                format!(
                    "unknown parameter `{key}` (parameters: {})",
                    allowed.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

fn req_non_empty_str(
    tool: &str,
    map: &Map<String, Value>,
    key: &str,
) -> Result<String, PeToolError> {
    let val = map
        .get(key)
        .ok_or_else(|| PeToolError::invalid(tool, format!("missing required parameter `{key}`")))?;
    let s = val
        .as_str()
        .ok_or_else(|| PeToolError::invalid(tool, format!("parameter `{key}` must be a string")))?;
    if s.trim().is_empty() {
        return Err(PeToolError::invalid(
            tool,
            format!("parameter `{key}` must not be empty"),
        ));
    }
    Ok(s.to_string())
}

fn opt_str(
    tool: &str,
    map: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, PeToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                PeToolError::invalid(tool, format!("parameter `{key}` must be a string"))
            })?;
            Ok(Some(s.to_string()))
        }
    }
}

fn opt_store(
    tool: &str,
    map: &Map<String, Value>,
) -> Result<Option<PathBuf>, PeToolError> {
    match opt_str(tool, map, "store")? {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Err(PeToolError::invalid(
            tool,
            "parameter `store` must not be empty",
        )),
        Some(s) => Ok(Some(PathBuf::from(s))),
    }
}

fn opt_positive_usize(
    tool: &str,
    map: &Map<String, Value>,
    key: &str,
) -> Result<Option<usize>, PeToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                PeToolError::invalid(
                    tool,
                    format!("parameter `{key}` must be a positive integer"),
                )
            })?;
            if n == 0 {
                return Err(PeToolError::invalid(
                    tool,
                    format!("parameter `{key}` must be >= 1"),
                ));
            }
            usize::try_from(n)
                .map(Some)
                .map_err(|_| PeToolError::invalid(tool, format!("parameter `{key}` is too large")))
        }
    }
}

fn opt_non_negative_f64(
    tool: &str,
    map: &Map<String, Value>,
    key: &str,
) -> Result<Option<f64>, PeToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let f = v.as_f64().ok_or_else(|| {
                PeToolError::invalid(tool, format!("parameter `{key}` must be a number"))
            })?;
            if !f.is_finite() || f < 0.0 {
                return Err(PeToolError::invalid(
                    tool,
                    format!("parameter `{key}` must be a finite number >= 0"),
                ));
            }
            Ok(Some(f))
        }
    }
}

fn opt_bool(tool: &str, map: &Map<String, Value>, key: &str) -> Result<Option<bool>, PeToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| PeToolError::invalid(tool, format!("parameter `{key}` must be a boolean"))),
    }
}

fn thresholds_from_opts(
    min_improvement: Option<f64>,
    max_regression: Option<f64>,
) -> SelectionThresholds {
    let defaults = SelectionThresholds::default();
    SelectionThresholds {
        min_improvement: min_improvement.unwrap_or(defaults.min_improvement),
        max_regression: max_regression.unwrap_or(defaults.max_regression),
    }
}

fn to_json<T: Serialize>(tool: &str, value: &T) -> Result<Value, PeToolError> {
    serde_json::to_value(value).map_err(|e| PeToolError::exec(tool, format!("serialize output: {e}")))
}

// ---------------------------------------------------------------------------
// MCP tool dispatcher
// ---------------------------------------------------------------------------

/// Validate parameters and dispatch one of the 8 `pe_*` MCP tools.
pub fn call_pe_tool(name: &str, args: &Value) -> Result<Value, PeToolError> {
    match name {
        "pe_inspect" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["target", "store"])?;
            let target = req_non_empty_str(name, map, "target")?;
            let store = opt_store(name, map)?;
            let engine = make_default_engine(store);
            let res = engine
                .inspect(Path::new(&target))
                .map_err(|e| PeToolError::exec(name, e.to_string()))?;
            to_json(name, &res)
        }
        "pe_decompile" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["target", "function", "limit", "store"])?;
            let target = req_non_empty_str(name, map, "target")?;
            let function = opt_str(name, map, "function")?;
            let limit = opt_positive_usize(name, map, "limit")?;
            let store = opt_store(name, map)?;
            let engine = make_default_engine(store);
            if let Some(func) = function.filter(|s| !s.trim().is_empty()) {
                let res = engine
                    .decompile_function(Path::new(&target), &func)
                    .map_err(|e| PeToolError::exec(name, e.to_string()))?;
                to_json(name, &res)
            } else {
                let res = engine
                    .decompile_all(Path::new(&target), limit)
                    .map_err(|e| PeToolError::exec(name, e.to_string()))?;
                to_json(name, &res)
            }
        }
        "pe_strings" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["target", "query", "limit", "store"])?;
            let target = req_non_empty_str(name, map, "target")?;
            let query = opt_str(name, map, "query")?;
            let limit = opt_positive_usize(name, map, "limit")?;
            let store = opt_store(name, map)?;
            let engine = make_default_engine(store);
            let res = engine
                .strings(Path::new(&target), query.as_deref(), limit)
                .map_err(|e| PeToolError::exec(name, e.to_string()))?;
            to_json(name, &res)
        }
        "pe_xrefs" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["target", "symbol", "store"])?;
            let target = req_non_empty_str(name, map, "target")?;
            let symbol = req_non_empty_str(name, map, "symbol")?;
            let store = opt_store(name, map)?;
            let engine = make_default_engine(store);
            let res = engine
                .xrefs(Path::new(&target), &symbol)
                .map_err(|e| PeToolError::exec(name, e.to_string()))?;
            to_json(name, &res)
        }
        "pe_evidence_get" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["target", "id_or_function", "store"])?;
            let target = req_non_empty_str(name, map, "target")?;
            let id_or_function = req_non_empty_str(name, map, "id_or_function")?;
            let store = opt_store(name, map)?;
            let engine = make_default_engine(store);
            let res = engine
                .evidence_get(Path::new(&target), &id_or_function)
                .map_err(|e| PeToolError::exec(name, e.to_string()))?;
            to_json(name, &res)
        }
        "pe_select" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(
                name,
                map,
                &["gate_result_path", "min_improvement", "max_regression", "emit_inc"],
            )?;
            let gate_path_str = req_non_empty_str(name, map, "gate_result_path")?;
            let thresholds = thresholds_from_opts(
                opt_non_negative_f64(name, map, "min_improvement")?,
                opt_non_negative_f64(name, map, "max_regression")?,
            );
            let emit_inc = opt_bool(name, map, "emit_inc")?.unwrap_or(false);
            let gate_path = Path::new(&gate_path_str);
            let gate = GateResult::from_file(gate_path)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let gate_sha = pe_gate::sha256_file(gate_path)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let table = pe_gate::select_implementations(&gate, &gate_path_str, &gate_sha, thresholds)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let mut out = json!({
                "selection": table,
            });
            if emit_inc {
                out["selection_table_inc"] =
                    Value::String(pe_gate::render_selection_table_inc(&table));
            }
            Ok(out)
        }
        "pe_gate_run" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(
                name,
                map,
                &[
                    "gate_result_path",
                    "output_dir",
                    "min_improvement",
                    "max_regression",
                    "compile_fixture",
                ],
            )?;
            let gate_path_str = req_non_empty_str(name, map, "gate_result_path")?;
            let output_dir_opt = opt_str(name, map, "output_dir")?;
            let thresholds = thresholds_from_opts(
                opt_non_negative_f64(name, map, "min_improvement")?,
                opt_non_negative_f64(name, map, "max_regression")?,
            );
            let compile_fixture = opt_bool(name, map, "compile_fixture")?.unwrap_or(false);

            let gate_path = Path::new(&gate_path_str);
            let out_dir = match output_dir_opt {
                Some(s) if s.trim().is_empty() => {
                    return Err(PeToolError::invalid(
                        name,
                        "parameter `output_dir` must not be empty",
                    ));
                }
                Some(s) => PathBuf::from(s),
                None => gate_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."))
                    .join("pe-gate-artifacts"),
            };

            let gate = GateResult::from_file(gate_path)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let gate_sha = pe_gate::sha256_file(gate_path)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let table = pe_gate::select_implementations(&gate, &gate_path_str, &gate_sha, thresholds)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            let bundle = pe_gate::persist_gate_artifacts(&out_dir, &gate, &table)
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;

            let mut out = json!({
                "source": "existing_gate_result",
                "output_dir": out_dir,
                "gate_passed": gate.passed,
                "selection": table,
                "artifacts": bundle,
            });
            if compile_fixture {
                let fixture_out = out_dir.join("fixture-check");
                let report = run_msvc_fixture_check(None, Some(&fixture_out))
                    .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
                out["fixture_check"] = to_json(name, &report)?;
            }
            Ok(out)
        }
        "pe_job_status" => {
            let map = expect_object(name, args)?;
            reject_unknown_keys(name, map, &["job_dir"])?;
            let job_dir = req_non_empty_str(name, map, "job_dir")?;
            let report = inspect_pe_job(Path::new(&job_dir))
                .map_err(|e| PeToolError::exec(name, format!("{e:#}")))?;
            to_json(name, &report)
        }
        _ => Err(PeToolError::UnknownTool {
            name: name.to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Canonical JSON, atomic writes, and PE job recipe persistence
// ---------------------------------------------------------------------------

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn canonicalize_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_value(v)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut sorted = Map::new();
            for (k, v) in entries {
                sorted.insert(k, v);
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_value).collect()),
        other => other,
    }
}

fn pretty_canonical_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let raw = serde_json::to_value(value).context("encode JSON value")?;
    let canonical = canonicalize_value(raw);
    let mut text = serde_json::to_string_pretty(&canonical).context("serialize canonical JSON")?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn compact_canonical_line<T: Serialize>(value: &T) -> Result<String> {
    let raw = serde_json::to_value(value).context("encode JSON value")?;
    let canonical = canonicalize_value(raw);
    serde_json::to_string(&canonical).context("serialize canonical JSON line")
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent directory {}", parent.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "record".to_string());
    let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{name}.tmp-{}-{nanos}-{nonce}", std::process::id()));
    let res = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .with_context(|| format!("create temp file {}", tmp.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("write temp file {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temp file {}", tmp.display()))?;
        drop(file);
        fs::rename(&tmp, path)
            .with_context(|| format!("atomically rename {} -> {}", tmp.display(), path.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Reference to an immutable SHA-256 bound artifact inside `<job_dir>/artifacts/`.
///
/// Mirrors `job_runtime::ArtifactRef` field-for-field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeArtifactRef {
    pub id: String,
    pub kind: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Persisted state of a PE job recipe (`<job_dir>/state.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeJobState {
    pub schema_version: u32,
    pub kind: String,
    pub job_dir: String,
    pub phase: String,
    pub current_stage: String,
    pub completed_stages: Vec<String>,
    pub stage_artifacts: BTreeMap<String, PeArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_gate_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_gate_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<pe_gate::SelectionCounts>,
    pub created_at: u64,
    pub updated_at: u64,
}

/// One append-only ledger line in `<job_dir>/operations.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeJobJournalEntry {
    pub seq: u64,
    pub id: String,
    pub stage: String,
    pub status: String,
    pub artifact: PeArtifactRef,
    pub timestamp: u64,
}

/// Integrity verification result for a single artifact in [`PeJobStatusReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeArtifactCheck {
    pub stage: String,
    pub id: String,
    pub expected_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_sha256: Option<String>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Status and SHA-256 verification report returned by [`inspect_pe_job`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeJobStatusReport {
    pub exists: bool,
    pub job_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PeJobState>,
    pub stages_expected: Vec<String>,
    pub journal_entries: usize,
    pub artifact_checks: Vec<PeArtifactCheck>,
    pub integrity_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn validate_safe_artifact_id(id: &str) -> Result<()> {
    ensure!(!id.is_empty(), "artifact id must not be empty");
    ensure!(
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "artifact id must contain only ASCII letters, digits, '_' or '-': {id}"
    );
    Ok(())
}

fn write_pe_artifact(
    artifacts_dir: &Path,
    seq: u64,
    stage: &str,
    payload: &Value,
) -> Result<PeArtifactRef> {
    fs::create_dir_all(artifacts_dir)
        .with_context(|| format!("create artifacts dir {}", artifacts_dir.display()))?;
    let id = format!("{stage}-{seq}");
    validate_safe_artifact_id(&id)?;
    let bytes = pretty_canonical_bytes(payload)?;
    let sha256 = pe_gate::sha256_bytes(&bytes);
    let size_bytes = bytes.len() as u64;
    let path = artifacts_dir.join(format!("{id}.json"));
    atomic_write_bytes(&path, &bytes)?;
    Ok(PeArtifactRef {
        id,
        kind: stage.to_string(),
        sha256,
        size_bytes,
    })
}

fn append_journal_line(journal_path: &Path, entry: &PeJobJournalEntry) -> Result<()> {
    if let Some(parent) = journal_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create journal parent {}", parent.display()))?;
    }
    let line = compact_canonical_line(entry)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(journal_path)
        .with_context(|| format!("open journal {}", journal_path.display()))?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    file.sync_data()?;
    Ok(())
}

/// Record the 7-stage PE job recipe from a pre-existing `gate_result_path`
/// (does not invoke Zword or SubNano live benchmarks), writing SHA-256 bound
/// stage artifacts into `<job_dir>/artifacts/`, `state.json`, and
/// `operations.jsonl`.
///
/// Stages recorded:
/// `inspect` -> `freeze_original_vectors` -> `decompile_candidates` ->
/// `recompile_verify` -> `benchmark` -> `select` -> `deliver`.
pub fn run_pe_job_recipe(job_dir: &Path, gate_result_path: &Path) -> Result<PeJobStatusReport> {
    ensure!(
        !job_dir.as_os_str().is_empty(),
        "job_dir must not be empty"
    );
    let gate = GateResult::from_file(gate_result_path)?;
    let gate_sha = pe_gate::sha256_file(gate_result_path)?;
    let gate_path_str = gate_result_path.to_string_lossy().into_owned();
    let thresholds = SelectionThresholds::default();
    let selection = pe_gate::select_implementations(&gate, &gate_path_str, &gate_sha, thresholds)?;

    let artifacts_dir = job_dir.join(ARTIFACTS_DIR);
    let journal_path = job_dir.join(JOURNAL_FILE);
    let state_path = job_dir.join(STATE_FILE);
    let delivered_dir = job_dir.join("delivered");
    fs::create_dir_all(job_dir)
        .with_context(|| format!("create job dir {}", job_dir.display()))?;
    // Reset journal for a clean recipe run of this job_dir.
    if journal_path.exists() {
        fs::remove_file(&journal_path)
            .with_context(|| format!("reset journal {}", journal_path.display()))?;
    }

    let now = unix_now();
    let mut completed_stages = Vec::with_capacity(PE_JOB_STAGES.len());
    let mut stage_artifacts = BTreeMap::new();

    // Stage 1: inspect
    let inspect_payload = json!({
        "stage": "inspect",
        "source": "existing_gate_result",
        "gate": gate.gate,
        "gate_result_path": gate_path_str,
        "gate_sha256": gate_sha,
        "fixture_source": gate.fixture_source,
        "fixture_dll": gate.fixture_dll,
        "fixture_sha256": gate.fixture_sha256,
        "binaries": gate.binaries,
    });

    // Stage 2: freeze_original_vectors
    let specs = pe_gate::fixture_specs();
    let frozen_vectors: Vec<Value> = specs
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "vector_count": s.vectors.len(),
                "output_buffer_len": s.output_buffer_len,
            })
        })
        .collect();
    let freeze_payload = json!({
        "stage": "freeze_original_vectors",
        "source": "pe_gate::fixture_specs",
        "function_count": specs.len(),
        "functions": frozen_vectors,
        "gate_sha256": gate_sha,
    });

    // Stage 3: decompile_candidates
    let candidate_texts: BTreeMap<&str, BTreeMap<&str, usize>> = gate
        .texts
        .iter()
        .map(|(label, map)| {
            let lens = map.iter().map(|(k, v)| (k.as_str(), v.len())).collect();
            (label.as_str(), lens)
        })
        .collect();
    let decompile_payload = json!({
        "stage": "decompile_candidates",
        "source": "existing_gate_result",
        "texts_identical": gate.texts_identical,
        "candidate_text_bytes": candidate_texts,
        "gate_sha256": gate_sha,
    });

    // Stage 4: recompile_verify
    let mut behavior_summary = BTreeMap::new();
    for (label, entry) in &gate.behavior {
        if label.ends_with("__passed") {
            continue;
        }
        if let BehaviorEntry::Rows(rows) = entry {
            let passed = rows.iter().filter(|r| r.passed).count();
            behavior_summary.insert(
                label.clone(),
                json!({
                    "total": rows.len(),
                    "passed": passed,
                    "all_passed": passed == rows.len(),
                }),
            );
        }
    }
    let verify_payload = json!({
        "stage": "recompile_verify",
        "source": "existing_gate_result",
        "gate_passed": gate.passed,
        "behavior": behavior_summary,
        "gate_sha256": gate_sha,
    });

    // Stage 5: benchmark
    let benchmark_payload = json!({
        "stage": "benchmark",
        "source": "existing_gate_result",
        "affinity": gate.affinity,
        "summary": gate.summary,
        "ratios": gate.ratios,
        "gate_sha256": gate_sha,
    });

    // Stage 6: select
    let select_payload = json!({
        "stage": "select",
        "source": "existing_gate_result",
        "counts": selection.counts,
        "thresholds": selection.thresholds,
        "functions": selection.functions,
        "gate_sha256": gate_sha,
    });

    // Stage 7: deliver (persist selection.json, selection_table.inc, gate-summary.json)
    let bundle = pe_gate::persist_gate_artifacts(&delivered_dir, &gate, &selection)?;
    let deliver_payload = json!({
        "stage": "deliver",
        "source": "existing_gate_result",
        "delivered_dir": delivered_dir,
        "bundle": bundle,
        "counts": selection.counts,
        "gate_sha256": gate_sha,
    });

    let stages = [
        ("inspect", inspect_payload),
        ("freeze_original_vectors", freeze_payload),
        ("decompile_candidates", decompile_payload),
        ("recompile_verify", verify_payload),
        ("benchmark", benchmark_payload),
        ("select", select_payload),
        ("deliver", deliver_payload),
    ];

    for (idx, (stage_name, payload)) in stages.iter().enumerate() {
        let seq = (idx + 1) as u64;
        let art_ref = write_pe_artifact(&artifacts_dir, seq, stage_name, payload)?;
        let entry = PeJobJournalEntry {
            seq,
            id: format!("op-{seq}"),
            stage: (*stage_name).to_string(),
            status: "ok".to_string(),
            artifact: art_ref.clone(),
            timestamp: now,
        };
        append_journal_line(&journal_path, &entry)?;
        stage_artifacts.insert((*stage_name).to_string(), art_ref);
        completed_stages.push((*stage_name).to_string());
    }

    let state = PeJobState {
        schema_version: 1,
        kind: "pe_job_recipe".to_string(),
        job_dir: job_dir.to_string_lossy().into_owned(),
        phase: "succeeded".to_string(),
        current_stage: "done".to_string(),
        completed_stages,
        stage_artifacts,
        source_gate_path: Some(gate_path_str),
        source_gate_sha256: Some(gate_sha),
        counts: Some(selection.counts),
        created_at: now,
        updated_at: now,
    };
    let state_bytes = pretty_canonical_bytes(&state)?;
    atomic_write_bytes(&state_path, &state_bytes)?;

    inspect_pe_job(job_dir)
}

/// Inspect a PE job directory and verify the SHA-256 digest of every persisted artifact.
pub fn inspect_pe_job(job_dir: &Path) -> Result<PeJobStatusReport> {
    let stages_expected: Vec<String> = PE_JOB_STAGES.iter().map(|s| (*s).to_string()).collect();
    let job_dir_str = job_dir.to_string_lossy().into_owned();
    if !job_dir.exists() {
        return Ok(PeJobStatusReport {
            exists: false,
            job_dir: job_dir_str,
            state: None,
            stages_expected,
            journal_entries: 0,
            artifact_checks: Vec::new(),
            integrity_ok: false,
            warnings: vec!["job directory does not exist".to_string()],
        });
    }

    let state_path = job_dir.join(STATE_FILE);
    let journal_path = job_dir.join(JOURNAL_FILE);
    let artifacts_dir = job_dir.join(ARTIFACTS_DIR);

    let mut warnings = Vec::new();
    let state: Option<PeJobState> = if state_path.is_file() {
        let raw = fs::read(&state_path)
            .with_context(|| format!("read state file {}", state_path.display()))?;
        Some(
            serde_json::from_slice(&raw)
                .with_context(|| format!("parse state file {}", state_path.display()))?,
        )
    } else {
        warnings.push(format!("missing {STATE_FILE}"));
        None
    };

    let journal_entries = if journal_path.is_file() {
        let text = fs::read_to_string(&journal_path)
            .with_context(|| format!("read journal {}", journal_path.display()))?;
        let mut count = 0usize;
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            if serde_json::from_str::<PeJobJournalEntry>(line).is_ok() {
                count += 1;
            } else {
                warnings.push(format!(
                    "malformed journal line {} in {JOURNAL_FILE}",
                    idx + 1
                ));
            }
        }
        count
    } else {
        warnings.push(format!("missing {JOURNAL_FILE}"));
        0
    };

    let mut artifact_checks = Vec::new();
    let mut integrity_ok = state.is_some();
    if let Some(st) = &state {
        for (stage, art_ref) in &st.stage_artifacts {
            if let Err(e) = validate_safe_artifact_id(&art_ref.id) {
                integrity_ok = false;
                artifact_checks.push(PeArtifactCheck {
                    stage: stage.clone(),
                    id: art_ref.id.clone(),
                    expected_sha256: art_ref.sha256.clone(),
                    actual_sha256: None,
                    ok: false,
                    error: Some(e.to_string()),
                });
                continue;
            }
            let path = artifacts_dir.join(format!("{}.json", art_ref.id));
            match pe_gate::sha256_file(&path) {
                Ok(actual) => {
                    let ok = actual == art_ref.sha256;
                    if !ok {
                        integrity_ok = false;
                    }
                    artifact_checks.push(PeArtifactCheck {
                        stage: stage.clone(),
                        id: art_ref.id.clone(),
                        expected_sha256: art_ref.sha256.clone(),
                        actual_sha256: Some(actual),
                        ok,
                        error: if ok {
                            None
                        } else {
                            Some("SHA-256 mismatch".to_string())
                        },
                    });
                }
                Err(e) => {
                    integrity_ok = false;
                    artifact_checks.push(PeArtifactCheck {
                        stage: stage.clone(),
                        id: art_ref.id.clone(),
                        expected_sha256: art_ref.sha256.clone(),
                        actual_sha256: None,
                        ok: false,
                        error: Some(format!("missing or unreadable artifact: {e}")),
                    });
                }
            }
        }
    }

    Ok(PeJobStatusReport {
        exists: true,
        job_dir: job_dir_str,
        state,
        stages_expected,
        journal_entries,
        artifact_checks,
        integrity_ok,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Live MSVC fixture-check (zero unsafe Rust — generated C driver)
// ---------------------------------------------------------------------------

/// Verification outcome for a single exported function in `fixture.c`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureFuncCheck {
    pub name: String,
    pub passed_vectors: usize,
    pub total_vectors: usize,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mismatches: Vec<String>,
}

/// Complete result of compiling and running the live MSVC `fixture.c` smoke check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureCheckReport {
    pub passed: bool,
    pub functions_passed: usize,
    pub functions_total: usize,
    pub vcvars64: String,
    pub fixture_c: String,
    pub fixture_sha256: String,
    pub functions: Vec<FixtureFuncCheck>,
    pub raw_output: String,
}

/// Locate the archived `fixture.c` source file if present.
pub fn default_fixture_c_path() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(6) {
            roots.push(anc.to_path_buf());
        }
    }
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        for anc in Path::new(manifest).ancestors().take(5) {
            roots.push(anc.to_path_buf());
        }
    }
    for root in roots {
        let candidate = root.join(DEFAULT_FIXTURE_C_REL);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self> {
        let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{nonce}", std::process::id()));
        fs::create_dir_all(&path)
            .with_context(|| format!("create temp dir {}", path.display()))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn c_fn_typedef(spec: &FixtureSpec) -> Result<String> {
    let params: Vec<&str> = spec
        .arg_types
        .iter()
        .map(|t| match t {
            FixtureArgType::Int => "int",
            FixtureArgType::Unsigned => "unsigned int",
            FixtureArgType::Ptr => "int*",
        })
        .collect();
    Ok(format!(
        "typedef {} (*fn_{}_t)({});",
        match spec.arg_types.as_slice() {
            [FixtureArgType::Unsigned, FixtureArgType::Unsigned] => "unsigned int",
            _ => "int",
        },
        spec.name,
        params.join(", ")
    ))
}

fn generate_fixture_driver_c(specs: &[FixtureSpec]) -> Result<String> {
    let mut c = String::new();
    c.push_str("#include <stdio.h>\n");
    c.push_str("#include <stdint.h>\n");
    c.push_str("#include <windows.h>\n\n");

    for spec in specs {
        c.push_str(&c_fn_typedef(spec)?);
        c.push('\n');
    }

    c.push_str("\nint main(int argc, char** argv) {\n");
    c.push_str("    if (argc < 2) { fprintf(stderr, \"usage: driver <dll>\\n\"); return 2; }\n");
    c.push_str("    HMODULE mod = LoadLibraryA(argv[1]);\n");
    c.push_str("    if (!mod) { fprintf(stderr, \"LoadLibraryA failed: %lu\\n\", GetLastError()); return 3; }\n");
    c.push_str("    int all_ok = 1;\n\n");

    for spec in specs {
        let fn_var = format!("f_{}", spec.name);
        c.push_str(&format!("    /* {} */\n", spec.name));
        c.push_str("    {\n");
        c.push_str(&format!(
            "        fn_{name}_t {fn_var} = (fn_{name}_t)GetProcAddress(mod, \"{name}\");\n",
            name = spec.name
        ));
        c.push_str(&format!(
            "        if (!{fn_var}) {{ printf(\"FUNC|{}|0|{}|MISSING\\n\"); all_ok = 0; }} else {{\n",
            spec.name,
            spec.vectors.len()
        ));
        c.push_str("            int passed = 0;\n");

        for (idx, vec) in spec.vectors.iter().enumerate() {
            ensure!(
                vec.args.len() == spec.arg_types.len(),
                "fixture spec {} vector {} arg count mismatch",
                spec.name,
                idx
            );
            c.push_str("            {\n");
            let buf_len = spec.output_buffer_len.max(1);
            let uses_buf = vec.args.iter().any(|a| matches!(a, FixtureArgValue::Ptr(Some(_))));
            if uses_buf {
                c.push_str(&format!("                int buf[{buf_len}] = {{0}};\n"));
            }
            let mut call_args = Vec::with_capacity(vec.args.len());
            for arg in &vec.args {
                match arg {
                    FixtureArgValue::Int(v) => call_args.push(format!("({v})")),
                    FixtureArgValue::Unsigned(v) => call_args.push(format!("({v}u)")),
                    FixtureArgValue::Ptr(None) => call_args.push("((int*)0)".to_string()),
                    FixtureArgValue::Ptr(Some(off)) => {
                        ensure!(
                            *off < spec.output_buffer_len,
                            "fixture spec {} vector {} buffer offset out of range",
                            spec.name,
                            idx
                        );
                        call_args.push(format!("(&buf[{off}])"));
                    }
                }
            }
            c.push_str(&format!(
                "                uint32_t got = (uint32_t){fn_var}({});\n",
                call_args.join(", ")
            ));
            c.push_str(&format!(
                "                int ok = (got == {}u);\n",
                vec.expected_return_bits
            ));
            if let Some(expected_mem0) = vec.expected_mem0 {
                ensure!(
                    uses_buf,
                    "fixture spec {} vector {} expects mem0 without buffer ptr",
                    spec.name,
                    idx
                );
                c.push_str(&format!(
                    "                if (buf[0] != ({expected_mem0})) ok = 0;\n"
                ));
                c.push_str(&format!(
                    "                if (!ok) printf(\"MISMATCH|{}|{idx}|ret_got=%u|ret_exp={}u|mem0_got=%d|mem0_exp={expected_mem0}\\n\", got);\n",
                    spec.name, vec.expected_return_bits
                ));
            } else {
                c.push_str(&format!(
                    "                if (!ok) printf(\"MISMATCH|{}|{idx}|ret_got=%u|ret_exp={}u\\n\", got);\n",
                    spec.name, vec.expected_return_bits
                ));
            }
            c.push_str("                if (ok) passed++;\n");
            c.push_str("            }\n");
        }

        c.push_str(&format!(
            "            printf(\"FUNC|{}|%d|{}|%s\\n\", passed, passed == {} ? \"PASS\" : \"FAIL\");\n",
            spec.name,
            spec.vectors.len(),
            spec.vectors.len()
        ));
        c.push_str(&format!(
            "            if (passed != {}) all_ok = 0;\n",
            spec.vectors.len()
        ));
        c.push_str("        }\n");
        c.push_str("    }\n\n");
    }

    c.push_str("    FreeLibrary(mod);\n");
    c.push_str("    return all_ok ? 0 : 1;\n");
    c.push_str("}\n");
    Ok(c)
}

fn parse_fixture_driver_output(specs: &[FixtureSpec], stdout: &str) -> Vec<FixtureFuncCheck> {
    let mut mismatches_by_func: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut summary_by_func: BTreeMap<String, (usize, usize, bool)> = BTreeMap::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("MISMATCH|") {
            let parts: Vec<&str> = rest.splitn(3, '|').collect();
            if parts.len() >= 2 {
                mismatches_by_func
                    .entry(parts[0].to_string())
                    .or_default()
                    .push(trimmed.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("FUNC|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 4 {
                let passed_v = parts[1].parse::<usize>().unwrap_or(0);
                let total_v = parts[2].parse::<usize>().unwrap_or(0);
                let ok = parts[3] == "PASS" && passed_v == total_v;
                summary_by_func.insert(parts[0].to_string(), (passed_v, total_v, ok));
            }
        }
    }

    specs
        .iter()
        .map(|spec| {
            let (passed_vectors, total_vectors, passed) = summary_by_func
                .get(&spec.name)
                .copied()
                .unwrap_or((0, spec.vectors.len(), false));
            FixtureFuncCheck {
                name: spec.name.clone(),
                passed_vectors,
                total_vectors,
                passed,
                mismatches: mismatches_by_func.remove(&spec.name).unwrap_or_default(),
            }
        })
        .collect()
}

/// Static Windows batch script invoked by [`run_msvc_fixture_check`].
///
/// All paths are passed via process environment variables rather than interpolated
/// into the batch text, and `setlocal DisableDelayedExpansion` keeps `!` literal.
/// `call "%%SUBNANO_VCVARS%%"` safely survives `cmd.exe`'s double-parse of `call`
/// even when paths contain `&`, `%`, `(`, `)`, `!`, `^`, or spaces.
const MSVC_FIXTURE_BAT: &str = "@echo off\r\n\
setlocal DisableDelayedExpansion\r\n\
call \"%%SUBNANO_VCVARS%%\" >nul\r\n\
if errorlevel 1 exit /b 10\r\n\
cl /nologo /LD /O2 /Fe:\"%SUBNANO_DLL%\" /Fo:\"%SUBNANO_DLL_OBJ%\" \"%SUBNANO_FIXTURE_C%\" /link /IMPLIB:\"%SUBNANO_IMPLIB%\" >\"%SUBNANO_DLL_LOG%\" 2>&1\r\n\
if errorlevel 1 goto :dll_fail\r\n\
cl /nologo /O2 /Fe:\"%SUBNANO_DRIVER_EXE%\" /Fo:\"%SUBNANO_DRIVER_OBJ%\" \"%SUBNANO_DRIVER_C%\" >\"%SUBNANO_DRIVER_LOG%\" 2>&1\r\n\
if errorlevel 1 goto :driver_fail\r\n\
\"%SUBNANO_DRIVER_EXE%\" \"%SUBNANO_DLL%\"\r\n\
exit /b %ERRORLEVEL%\r\n\
:dll_fail\r\n\
type \"%SUBNANO_DLL_LOG%\"\r\n\
exit /b 11\r\n\
:driver_fail\r\n\
type \"%SUBNANO_DRIVER_LOG%\"\r\n\
exit /b 12\r\n";

/// Validate that a path contains no characters that break Windows batch quoting or
/// allow line injection (`"`, `\r`, `\n`, `\0`).
fn validate_bat_path(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    ensure!(
        !raw.chars().any(|c| matches!(c, '\0' | '\r' | '\n' | '"')),
        "path contains characters unsafe for Windows batch execution: {raw:?}"
    );
    Ok(())
}

/// Escape a path for safe inclusion inside double quotes in a `.bat` script run
/// under `setlocal DisableDelayedExpansion`.
///
/// Rejects `"`, `\r`, `\n`, and `\0`, doubles `%` to `%%` to prevent environment
/// variable expansion, and relies on double quotes + `DisableDelayedExpansion` so
/// `^`, `&`, `|`, `<`, `>`, `!`, `(`, `)`, and spaces stay literal without
/// corrupting the path with extra carets.
#[allow(dead_code)]
fn escape_bat_quoted_path(path: &Path) -> Result<String> {
    validate_bat_path(path)?;
    let raw = path.to_string_lossy();
    let escaped = raw.replace('%', "%%");
    Ok(format!("\"{escaped}\""))
}

/// Compile `fixture.c` via `vcvars64.bat` + MSVC `cl /nologo /LD /O2` and run a
/// generated C driver verifying all 6 exports against [`pe_gate::fixture_specs`].
///
/// Uses zero `unsafe` Rust. When `out_dir` is `None`, a temporary build directory
/// is created and automatically deleted before returning.
pub fn run_msvc_fixture_check(
    fixture_c_override: Option<&Path>,
    out_dir: Option<&Path>,
) -> Result<FixtureCheckReport> {
    if !cfg!(windows) {
        bail!("MSVC fixture-check is only supported on Windows");
    }
    let vcvars = pe_gate::discover_vcvars64()
        .ok_or_else(|| anyhow!("could not locate Visual Studio vcvars64.bat"))?;
    let fixture_c = match fixture_c_override {
        Some(p) => {
            ensure!(p.is_file(), "fixture.c not found: {}", p.display());
            p.to_path_buf()
        }
        None => default_fixture_c_path()
            .ok_or_else(|| anyhow!("could not locate archived fixture.c ({DEFAULT_FIXTURE_C_REL})"))?,
    };
    let fixture_sha256 = pe_gate::sha256_file(&fixture_c)?;
    let specs = pe_gate::fixture_specs();
    let driver_c = generate_fixture_driver_c(&specs)?;

    let temp_guard = if out_dir.is_none() {
        Some(TempDirGuard::create("subnano-pe-fixture")?)
    } else {
        None
    };
    let work_dir: PathBuf = match out_dir {
        Some(d) => {
            fs::create_dir_all(d)
                .with_context(|| format!("create fixture out dir {}", d.display()))?;
            d.to_path_buf()
        }
        None => temp_guard.as_ref().expect("temp guard created").path.clone(),
    };

    let dll_path = work_dir.join("fixture_original.dll");
    let dll_obj = work_dir.join("fixture_original.obj");
    let implib_path = work_dir.join("fixture_original.lib");
    let dll_log = work_dir.join("cl_dll.log");
    let driver_c_path = work_dir.join("fixture_driver.c");
    let driver_obj = work_dir.join("fixture_driver.obj");
    let driver_exe = work_dir.join("fixture_driver.exe");
    let driver_log = work_dir.join("cl_driver.log");
    let bat_path = work_dir.join("build_and_run.bat");

    for p in [
        &vcvars,
        &fixture_c,
        &dll_path,
        &dll_obj,
        &implib_path,
        &dll_log,
        &driver_c_path,
        &driver_obj,
        &driver_exe,
        &driver_log,
        &bat_path,
    ] {
        validate_bat_path(p)?;
    }

    fs::write(&driver_c_path, driver_c.as_bytes())
        .with_context(|| format!("write {}", driver_c_path.display()))?;
    fs::write(&bat_path, MSVC_FIXTURE_BAT.as_bytes())
        .with_context(|| format!("write {}", bat_path.display()))?;

    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/d", "/c"])
        .arg(&bat_path)
        .env("SUBNANO_VCVARS", &vcvars)
        .env("SUBNANO_DLL", &dll_path)
        .env("SUBNANO_DLL_OBJ", &dll_obj)
        .env("SUBNANO_FIXTURE_C", &fixture_c)
        .env("SUBNANO_IMPLIB", &implib_path)
        .env("SUBNANO_DLL_LOG", &dll_log)
        .env("SUBNANO_DRIVER_EXE", &driver_exe)
        .env("SUBNANO_DRIVER_OBJ", &driver_obj)
        .env("SUBNANO_DRIVER_C", &driver_c_path)
        .env("SUBNANO_DRIVER_LOG", &driver_log)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd.output().context("invoke cmd.exe for MSVC fixture-check")?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if matches!(output.status.code(), Some(10 | 11 | 12)) {
        bail!(
            "MSVC fixture-check build failed (exit {:?}):\n{}\n{}",
            output.status.code(),
            stdout.trim(),
            stderr.trim()
        );
    }

    let functions = parse_fixture_driver_output(&specs, &stdout);
    let functions_passed = functions.iter().filter(|f| f.passed).count();
    let functions_total = functions.len();
    let passed = output.status.success() && functions_passed == functions_total;

    let raw_output = if stderr.trim().is_empty() {
        stdout
    } else {
        format!("{stdout}\n[stderr]\n{stderr}")
    };

    Ok(FixtureCheckReport {
        passed,
        functions_passed,
        functions_total,
        vcvars64: vcvars.to_string_lossy().into_owned(),
        fixture_c: fixture_c.to_string_lossy().into_owned(),
        fixture_sha256,
        functions,
        raw_output,
    })
}

// ---------------------------------------------------------------------------
// PE CLI arg parser & runner
// ---------------------------------------------------------------------------

struct ParsedFlags {
    positionals: Vec<String>,
    values: BTreeMap<String, String>,
    bools: Vec<String>,
}

fn parse_cli_args(args: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Result<ParsedFlags> {
    let mut positionals = Vec::new();
    let mut values = BTreeMap::new();
    let mut bools = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some((flag, val)) = arg.split_once('=')
            && value_flags.contains(&flag)
        {
            ensure!(!val.is_empty(), "flag `{flag}` requires a non-empty value");
            values.insert(flag.to_string(), val.to_string());
            i += 1;
            continue;
        }
        if value_flags.contains(&arg.as_str()) {
            let val = args
                .get(i + 1)
                .ok_or_else(|| anyhow!("flag `{arg}` requires a value"))?;
            values.insert(arg.clone(), val.clone());
            i += 2;
            continue;
        }
        if bool_flags.contains(&arg.as_str()) {
            bools.push(arg.clone());
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            bail!("unknown flag `{arg}`");
        }
        positionals.push(arg.clone());
        i += 1;
    }

    Ok(ParsedFlags {
        positionals,
        values,
        bools,
    })
}

fn parse_usize_flag(values: &BTreeMap<String, String>, flag: &str) -> Result<Option<usize>> {
    match values.get(flag) {
        None => Ok(None),
        Some(raw) => {
            let n = raw
                .parse::<usize>()
                .with_context(|| format!("invalid integer for `{flag}`: {raw}"))?;
            ensure!(n >= 1, "`{flag}` must be >= 1");
            Ok(Some(n))
        }
    }
}

fn parse_f64_flag(values: &BTreeMap<String, String>, flag: &str) -> Result<Option<f64>> {
    match values.get(flag) {
        None => Ok(None),
        Some(raw) => {
            let f = raw
                .parse::<f64>()
                .with_context(|| format!("invalid number for `{flag}`: {raw}"))?;
            ensure!(f.is_finite() && f >= 0.0, "`{flag}` must be a finite number >= 0");
            Ok(Some(f))
        }
    }
}

/// Parse and execute a `pe` CLI invocation, returning formatted output text (JSON or `.inc`).
///
/// Accepts either `&["pe", subcmd, ...]` or `&[subcmd, ...]`.
///
/// Supported subcommands:
/// - `pe inspect <target> [--store <dir>]`
/// - `pe decompile <target> [function] [--limit <n>] [--store <dir>]`
/// - `pe strings <target> [--query <q>] [--limit <n>] [--store <dir>]`
/// - `pe xrefs <target> <symbol> [--store <dir>]`
/// - `pe evidence <target> <id_or_function> [--store <dir>]`
/// - `pe select <gate_result.json> [--min-improvement <f>] [--max-regression <f>] [--inc]`
/// - `pe gate <gate_result.json> --out <dir> [--min-improvement <f>] [--max-regression <f>]`
/// - `pe fixture-check [--out <dir>]`
/// - `pe job <job_dir> [--gate-result <path>]`
pub fn run_pe_cli(args: &[String]) -> Result<String> {
    let args = if args.first().map(String::as_str) == Some("pe") {
        &args[1..]
    } else {
        args
    };
    let subcmd = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| {
            anyhow!(
                "missing pe subcommand (expected one of: inspect, decompile, strings, xrefs, evidence, select, gate, fixture-check, job)"
            )
        })?;
    let rest = &args[1..];

    match subcmd {
        "inspect" => {
            let parsed = parse_cli_args(rest, &["--store"], &[])?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: pe inspect <target> [--store <dir>]"
            );
            let target = &parsed.positionals[0];
            let store = parsed.values.get("--store").map(PathBuf::from);
            let res = make_default_engine(store)
                .inspect(Path::new(target))
                .map_err(|e| anyhow!("{e}"))?;
            serde_json::to_string_pretty(&res).context("serialize inspect result")
        }
        "decompile" => {
            let parsed = parse_cli_args(rest, &["--limit", "--store"], &[])?;
            ensure!(
                (1..=2).contains(&parsed.positionals.len()),
                "usage: pe decompile <target> [function] [--limit <n>] [--store <dir>]"
            );
            let target = &parsed.positionals[0];
            let function = parsed.positionals.get(1);
            let limit = parse_usize_flag(&parsed.values, "--limit")?;
            let store = parsed.values.get("--store").map(PathBuf::from);
            let engine = make_default_engine(store);
            if let Some(func) = function {
                let res = engine
                    .decompile_function(Path::new(target), func)
                    .map_err(|e| anyhow!("{e}"))?;
                serde_json::to_string_pretty(&res).context("serialize decompile result")
            } else {
                let res = engine
                    .decompile_all(Path::new(target), limit)
                    .map_err(|e| anyhow!("{e}"))?;
                serde_json::to_string_pretty(&res).context("serialize decompile_all result")
            }
        }
        "strings" => {
            let parsed = parse_cli_args(rest, &["--query", "--limit", "--store"], &[])?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: pe strings <target> [--query <q>] [--limit <n>] [--store <dir>]"
            );
            let target = &parsed.positionals[0];
            let query = parsed.values.get("--query").map(String::as_str);
            let limit = parse_usize_flag(&parsed.values, "--limit")?;
            let store = parsed.values.get("--store").map(PathBuf::from);
            let res = make_default_engine(store)
                .strings(Path::new(target), query, limit)
                .map_err(|e| anyhow!("{e}"))?;
            serde_json::to_string_pretty(&res).context("serialize strings result")
        }
        "xrefs" => {
            let parsed = parse_cli_args(rest, &["--store"], &[])?;
            ensure!(
                parsed.positionals.len() == 2,
                "usage: pe xrefs <target> <symbol> [--store <dir>]"
            );
            let target = &parsed.positionals[0];
            let symbol = &parsed.positionals[1];
            let store = parsed.values.get("--store").map(PathBuf::from);
            let res = make_default_engine(store)
                .xrefs(Path::new(target), symbol)
                .map_err(|e| anyhow!("{e}"))?;
            serde_json::to_string_pretty(&res).context("serialize xrefs result")
        }
        "evidence" => {
            let parsed = parse_cli_args(rest, &["--store"], &[])?;
            ensure!(
                parsed.positionals.len() == 2,
                "usage: pe evidence <target> <id_or_function> [--store <dir>]"
            );
            let target = &parsed.positionals[0];
            let id_or_func = &parsed.positionals[1];
            let store = parsed.values.get("--store").map(PathBuf::from);
            let res = make_default_engine(store)
                .evidence_get(Path::new(target), id_or_func)
                .map_err(|e| anyhow!("{e}"))?;
            serde_json::to_string_pretty(&res).context("serialize evidence result")
        }
        "select" => {
            let parsed = parse_cli_args(
                rest,
                &["--min-improvement", "--max-regression"],
                &["--inc"],
            )?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: pe select <gate_result.json> [--min-improvement <f>] [--max-regression <f>] [--inc]"
            );
            let gate_path_str = &parsed.positionals[0];
            let thresholds = thresholds_from_opts(
                parse_f64_flag(&parsed.values, "--min-improvement")?,
                parse_f64_flag(&parsed.values, "--max-regression")?,
            );
            let gate_path = Path::new(gate_path_str);
            let gate = GateResult::from_file(gate_path)?;
            let gate_sha = pe_gate::sha256_file(gate_path)?;
            let table = pe_gate::select_implementations(&gate, gate_path_str, &gate_sha, thresholds)?;
            if parsed.bools.iter().any(|b| b == "--inc") {
                Ok(pe_gate::render_selection_table_inc(&table))
            } else {
                serde_json::to_string_pretty(&table).context("serialize selection table")
            }
        }
        "gate" => {
            let parsed = parse_cli_args(
                rest,
                &["--out", "--min-improvement", "--max-regression"],
                &[],
            )?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: pe gate <gate_result.json> --out <dir> [--min-improvement <f>] [--max-regression <f>]"
            );
            let out_dir = parsed
                .values
                .get("--out")
                .map(PathBuf::from)
                .ok_or_else(|| anyhow!("missing required flag `--out <dir>`"))?;
            let gate_path_str = &parsed.positionals[0];
            let thresholds = thresholds_from_opts(
                parse_f64_flag(&parsed.values, "--min-improvement")?,
                parse_f64_flag(&parsed.values, "--max-regression")?,
            );
            let gate_path = Path::new(gate_path_str);
            let gate = GateResult::from_file(gate_path)?;
            let gate_sha = pe_gate::sha256_file(gate_path)?;
            let table = pe_gate::select_implementations(&gate, gate_path_str, &gate_sha, thresholds)?;
            let bundle = pe_gate::persist_gate_artifacts(&out_dir, &gate, &table)?;
            let payload = json!({
                "source": "existing_gate_result",
                "output_dir": out_dir,
                "gate_passed": gate.passed,
                "counts": table.counts,
                "artifacts": bundle,
            });
            serde_json::to_string_pretty(&payload).context("serialize gate output")
        }
        "fixture-check" => {
            let parsed = parse_cli_args(rest, &["--out"], &[])?;
            ensure!(
                parsed.positionals.is_empty(),
                "usage: pe fixture-check [--out <dir>]"
            );
            let out_dir = parsed.values.get("--out").map(PathBuf::from);
            let report = run_msvc_fixture_check(None, out_dir.as_deref())?;
            let rendered = serde_json::to_string_pretty(&report)
                .context("serialize fixture-check report")?;
            if !report.passed {
                bail!("fixture-check failed ({}/{} passed):\n{rendered}", report.functions_passed, report.functions_total);
            }
            Ok(rendered)
        }
        "job" => {
            let parsed = parse_cli_args(rest, &["--gate-result"], &[])?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: pe job <job_dir> [--gate-result <path>]"
            );
            let job_dir = Path::new(&parsed.positionals[0]);
            let report = match parsed.values.get("--gate-result") {
                Some(gate_result) => run_pe_job_recipe(job_dir, Path::new(gate_result))?,
                None => inspect_pe_job(job_dir)?,
            };
            serde_json::to_string_pretty(&report).context("serialize job report")
        }
        other => bail!(
            "unknown pe subcommand `{other}` (expected one of: inspect, decompile, strings, xrefs, evidence, select, gate, fixture-check, job)"
        ),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_root() -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            for anc in cwd.ancestors().take(6) {
                candidates.push(anc.to_path_buf());
            }
        }
        if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
            for anc in Path::new(manifest).ancestors().take(5) {
                candidates.push(anc.to_path_buf());
            }
        }
        candidates
            .into_iter()
            .find(|p| p.join(DEFAULT_FIXTURE_C_REL).is_file())
    }

    fn archived_gate_path() -> Option<PathBuf> {
        let root = workspace_root()?;
        let p = root.join(
            r"archive\publish-snapshots\subnano-ultra-publish\results\gate-rust-cpp\result.json",
        );
        p.is_file().then_some(p)
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| (*i).to_string()).collect()
    }

    #[test]
    fn store_resolver_prefers_env_then_userprofile() {
        let custom = resolve_zword_store_dir(
            Some(OsStr::new(r"C:\OwnerOnly\zword-store")),
            Some(OsStr::new(r"C:\Users\Alice")),
            Some(OsStr::new("/home/alice")),
        );
        assert_eq!(custom, PathBuf::from(r"C:\OwnerOnly\zword-store"));

        let from_up = resolve_zword_store_dir(
            Some(OsStr::new("")),
            Some(OsStr::new(r"C:\Users\Alice")),
            Some(OsStr::new("/home/alice")),
        );
        assert_eq!(
            from_up,
            PathBuf::from(r"C:\Users\Alice").join(DEFAULT_ZWORD_STORE_REL)
        );
        let text = from_up.to_string_lossy().to_ascii_lowercase();
        assert!(!text.contains("documents"));
        assert!(!text.contains("temp"));

        let from_home =
            resolve_zword_store_dir(None, None, Some(OsStr::new("/home/alice")));
        assert_eq!(from_home, PathBuf::from("/home/alice/zword/sub-nano-store"));
    }

    #[test]
    fn tool_definitions_are_strict_and_disjoint_from_nanolize() {
        let defs = pe_tool_definitions();
        assert_eq!(defs.len(), 8);

        let mut seen = std::collections::BTreeSet::new();
        for def in &defs {
            let name = def["name"].as_str().expect("tool name");
            assert!(name.starts_with("pe_"), "must live in pe_ namespace: {name}");
            assert!(is_pe_tool(name), "is_pe_tool must return true for {name}");
            assert!(seen.insert(name.to_string()), "duplicate tool {name}");

            let schema = &def["inputSchema"];
            assert_eq!(schema["type"], "object", "{name} schema type");
            assert_eq!(
                schema["additionalProperties"],
                Value::Bool(false),
                "{name} must set additionalProperties: false"
            );
            assert!(
                schema["properties"].is_object(),
                "{name} must define properties object"
            );
            let props = schema["properties"].as_object().unwrap();
            if let Some(req) = schema["required"].as_array() {
                for r in req {
                    let rname = r.as_str().unwrap();
                    assert!(
                        props.contains_key(rname),
                        "{name} required `{rname}` missing from properties"
                    );
                }
            }
        }
        assert!(!is_pe_tool("inspect_repository"));
        assert!(!is_pe_tool("pe_unknown"));
    }

    #[test]
    fn tool_validation_rejects_bad_inputs() {
        // Unknown tool
        assert!(matches!(
            call_pe_tool("pe_nonexistent", &json!({})),
            Err(PeToolError::UnknownTool { .. })
        ));
        // Non-object args
        assert!(matches!(
            call_pe_tool("pe_inspect", &json!(["bad"])),
            Err(PeToolError::InvalidParams { .. })
        ));
        // Unknown parameter
        let err = call_pe_tool("pe_inspect", &json!({ "target": "a.dll", "bogus": 1 }))
            .unwrap_err();
        assert!(matches!(err, PeToolError::InvalidParams { .. }));
        assert!(err.to_string().contains("unknown parameter `bogus`"));
        // Missing required parameter
        assert!(matches!(
            call_pe_tool("pe_xrefs", &json!({ "target": "a.dll" })),
            Err(PeToolError::InvalidParams { .. })
        ));
        assert!(matches!(
            call_pe_tool("pe_evidence_get", &json!({ "target": "a.dll" })),
            Err(PeToolError::InvalidParams { .. })
        ));
        // Empty required string
        assert!(matches!(
            call_pe_tool("pe_job_status", &json!({ "job_dir": "   " })),
            Err(PeToolError::InvalidParams { .. })
        ));
        // Bad types and ranges
        assert!(matches!(
            call_pe_tool("pe_decompile", &json!({ "target": "a.dll", "limit": 0 })),
            Err(PeToolError::InvalidParams { .. })
        ));
        assert!(matches!(
            call_pe_tool("pe_decompile", &json!({ "target": "a.dll", "limit": "5" })),
            Err(PeToolError::InvalidParams { .. })
        ));
        assert!(matches!(
            call_pe_tool(
                "pe_select",
                &json!({ "gate_result_path": "g.json", "min_improvement": -0.1 })
            ),
            Err(PeToolError::InvalidParams { .. })
        ));
        assert!(matches!(
            call_pe_tool(
                "pe_select",
                &json!({ "gate_result_path": "g.json", "emit_inc": "yes" })
            ),
            Err(PeToolError::InvalidParams { .. })
        ));
        assert!(matches!(
            call_pe_tool(
                "pe_gate_run",
                &json!({ "gate_result_path": "g.json", "compile_fixture": 1 })
            ),
            Err(PeToolError::InvalidParams { .. })
        ));
    }

    #[test]
    fn pe_select_and_pe_gate_run_end_to_end() {
        let Some(gate_path) = archived_gate_path() else {
            eprintln!("skipping archived gate test: result.json not found");
            return;
        };
        let gate_str = gate_path.to_string_lossy().into_owned();

        // pe_select with emit_inc
        let sel = call_pe_tool(
            "pe_select",
            &json!({
                "gate_result_path": gate_str,
                "emit_inc": true
            }),
        )
        .expect("pe_select succeeds");
        assert_eq!(sel["selection"]["counts"]["original"], 0);
        assert_eq!(sel["selection"]["counts"]["rust"], 2);
        assert_eq!(sel["selection"]["counts"]["cpp"], 4);
        let inc = sel["selection_table_inc"].as_str().expect("inc emitted");
        assert!(inc.contains("{\"zAdd\", IMPL_RUST},"));
        assert!(inc.contains("{\"zMix\", IMPL_CPP},"));

        // pe_gate_run into temp dir (auto-cleaned)
        let tmp = TempDirGuard::create("pe-gate-tool-test").unwrap();
        let out_dir = tmp.path.join("gate-out");
        let run = call_pe_tool(
            "pe_gate_run",
            &json!({
                "gate_result_path": gate_str,
                "output_dir": out_dir.to_string_lossy(),
            }),
        )
        .expect("pe_gate_run succeeds");
        assert_eq!(run["source"], "existing_gate_result");
        assert_eq!(run["selection"]["counts"]["original"], 0);
        assert_eq!(run["selection"]["counts"]["rust"], 2);
        assert_eq!(run["selection"]["counts"]["cpp"], 4);

        for (key, filename) in [
            ("selection_json", "selection.json"),
            ("selection_table_inc", "selection_table.inc"),
            ("gate_summary_json", "gate-summary.json"),
        ] {
            let expected_sha = run["artifacts"][key]["sha256"].as_str().unwrap();
            let actual_sha = pe_gate::sha256_file(&out_dir.join(filename)).unwrap();
            assert_eq!(actual_sha, expected_sha, "digest mismatch for {filename}");
        }
    }

    #[test]
    fn pe_job_recipe_roundtrip_and_tamper_detection() {
        let Some(gate_path) = archived_gate_path() else {
            eprintln!("skipping job recipe test: result.json not found");
            return;
        };
        let tmp = TempDirGuard::create("pe-job-test").unwrap();
        let job_dir = tmp.path.join("recipe-job");

        let report = run_pe_job_recipe(&job_dir, &gate_path).expect("run recipe");
        assert!(report.exists);
        assert!(report.integrity_ok);
        assert_eq!(report.journal_entries, 7);
        assert_eq!(report.artifact_checks.len(), 7);
        assert!(report.artifact_checks.iter().all(|c| c.ok));

        let state = report.state.expect("state present");
        assert_eq!(state.completed_stages, PE_JOB_STAGES);
        assert_eq!(state.phase, "succeeded");
        let counts = state.counts.expect("counts present");
        assert_eq!((counts.original, counts.rust, counts.cpp), (0, 2, 4));

        // Tool call reports healthy status
        let tool_res = call_pe_tool(
            "pe_job_status",
            &json!({ "job_dir": job_dir.to_string_lossy() }),
        )
        .expect("pe_job_status succeeds");
        assert_eq!(tool_res["integrity_ok"], true);

        // Tamper with one artifact and verify SHA-256 check catches it
        let first_art_id = &state.stage_artifacts["inspect"].id;
        let first_art_path = job_dir.join(ARTIFACTS_DIR).join(format!("{first_art_id}.json"));
        fs::write(&first_art_path, b"{\"tampered\": true}\n").unwrap();

        let tampered = inspect_pe_job(&job_dir).expect("inspect tampered");
        assert!(!tampered.integrity_ok);
        assert!(
            tampered
                .artifact_checks
                .iter()
                .any(|c| c.stage == "inspect" && !c.ok)
        );
    }

    #[test]
    fn cli_subcommands_parse_and_execute() {
        // Error cases
        assert!(run_pe_cli(&[]).is_err());
        assert!(run_pe_cli(&s(&["pe"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "nope"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "inspect"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "inspect", "a.dll", "--bad-flag"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "decompile", "a.dll", "--limit", "0"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "strings", "a.dll", "--limit", "abc"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "xrefs", "a.dll"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "evidence", "a.dll"])).is_err());
        assert!(run_pe_cli(&s(&["pe", "gate", "result.json"])).is_err()); // missing --out
        assert!(run_pe_cli(&s(&["pe", "select", "result.json", "--min-improvement", "-1"])).is_err());

        let Some(gate_path) = archived_gate_path() else {
            eprintln!("skipping archived CLI test: result.json not found");
            return;
        };
        let gate_str = gate_path.to_string_lossy().into_owned();

        // select JSON (with leading "pe")
        let sel_json = run_pe_cli(&s(&["pe", "select", &gate_str])).expect("cli select");
        let parsed: Value = serde_json::from_str(&sel_json).unwrap();
        assert_eq!(parsed["counts"]["rust"], 2);
        assert_eq!(parsed["counts"]["cpp"], 4);

        // select --inc (without leading "pe")
        let sel_inc = run_pe_cli(&s(&["select", &gate_str, "--inc"])).expect("cli select --inc");
        assert!(sel_inc.contains("static const SelectionEntry SELECTION[] = {"));

        // gate --out
        let tmp = TempDirGuard::create("pe-cli-test").unwrap();
        let out_dir = tmp.path.join("out");
        let out_str = out_dir.to_string_lossy().into_owned();
        let gate_out =
            run_pe_cli(&s(&["pe", "gate", &gate_str, "--out", &out_str])).expect("cli gate");
        let gate_val: Value = serde_json::from_str(&gate_out).unwrap();
        assert_eq!(gate_val["counts"]["cpp"], 4);
        assert!(out_dir.join("selection.json").is_file());
        assert!(out_dir.join("selection_table.inc").is_file());
        assert!(out_dir.join("gate-summary.json").is_file());

        // job run + inspect
        let job_dir = tmp.path.join("cli-job");
        let job_str = job_dir.to_string_lossy().into_owned();
        let job_run = run_pe_cli(&s(&["pe", "job", &job_str, "--gate-result", &gate_str]))
            .expect("cli job run");
        let job_val: Value = serde_json::from_str(&job_run).unwrap();
        assert_eq!(job_val["integrity_ok"], true);
        assert_eq!(job_val["journal_entries"], 7);

        let job_status = run_pe_cli(&s(&["pe", "job", &job_str])).expect("cli job status");
        let st_val: Value = serde_json::from_str(&job_status).unwrap();
        assert_eq!(st_val["integrity_ok"], true);
    }

    #[test]
    fn bat_path_escaping_handles_cmd_metacharacters() {
        let tricky = Path::new(r"C:\R&D\100% done (v1)\a^b!c|d<e>f\fixture.c");
        validate_bat_path(tricky).expect("tricky path allowed");
        assert_eq!(
            escape_bat_quoted_path(tricky).expect("escaped"),
            "\"C:\\R&D\\100%% done (v1)\\a^b!c|d<e>f\\fixture.c\""
        );
        assert!(validate_bat_path(Path::new("C:\\bad\"quote\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\nline\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\rline\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\0nul\\a.c")).is_err());
        assert!(MSVC_FIXTURE_BAT.contains("setlocal DisableDelayedExpansion"));
        assert!(MSVC_FIXTURE_BAT.contains("call \"%%SUBNANO_VCVARS%%\""));
    }

    #[test]
    fn live_msvc_fixture_check_smoke() {
        if !cfg!(windows) {
            eprintln!("skipping live MSVC fixture-check: non-Windows");
            return;
        }
        if pe_gate::discover_vcvars64().is_none() {
            eprintln!("skipping live MSVC fixture-check: vcvars64.bat not found");
            return;
        }
        let Some(fixture_c) = default_fixture_c_path() else {
            eprintln!("skipping live MSVC fixture-check: fixture.c not found");
            return;
        };

        let report =
            run_msvc_fixture_check(Some(&fixture_c), None).expect("live MSVC fixture-check");
        eprintln!(
            "live MSVC fixture-check: {}/{} passed\n{}",
            report.functions_passed, report.functions_total, report.raw_output
        );
        assert!(report.passed, "fixture-check failed: {}", report.raw_output);
        assert_eq!(report.functions_passed, 6);
        assert_eq!(report.functions_total, 6);
        assert!(report.functions.iter().all(|f| f.passed));
    }
}
