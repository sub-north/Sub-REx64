//! Pure-Rust loopback server for Nanolize's real cosmic stars-map viewer (`run-overview.html`)
//! with a toggleable A2UI `v0.9.1` generative UI dock attached directly to the sky canvas.
//!
//! Serves `/`, `/detail`, `/api/run`, `/api/plan`, `/api/catalog`, `/api/graph`, `/api/a2ui`,
//! and allowlisted static assets from `rust/assets`. Uses workspace crates only (zero Python/JS runtime, zero unsafe).

use crate::a2ui::{
    A2uiSession, ActionContextValue, BudgetStatus, ClientMessage, HarnessSnapshot, LaneUsage,
    PcStats, PendingApproval, RoleStatus, StageStatus, autofa_failure_card_surface,
    config_form_surface, parse_client_message, pe_gate_surface, zword_inspection_surface,
};
use crate::pe_gate;
use crate::subberry::LaneConfig;
use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

/// Hard body limit for mutating `POST` requests (1 MiB).
const MAX_POST_BODY_BYTES: usize = 1024 * 1024;
const ALLOWED_PROFILES: &[&str] = &["fast", "balanced", "thorough"];

const ALLOWED_ASSETS: &[(&str, &str)] = &[
    ("theme-assets.css", "text/css; charset=utf-8"),
    ("theme.css", "text/css; charset=utf-8"),
    ("run-overview.css", "text/css; charset=utf-8"),
    ("run-dashboard.css", "text/css; charset=utf-8"),
    ("run-flow.css", "text/css; charset=utf-8"),
    ("report.css", "text/css; charset=utf-8"),
    ("viewer.css", "text/css; charset=utf-8"),
    ("planner-theme.css", "text/css; charset=utf-8"),
    ("trajectory.css", "text/css; charset=utf-8"),
    ("wordmark.js", "application/javascript; charset=utf-8"),
    ("run-flow.js", "application/javascript; charset=utf-8"),
    ("run-dashboard.js", "application/javascript; charset=utf-8"),
    ("planner.js", "application/javascript; charset=utf-8"),
    ("progressive-graph.js", "application/javascript; charset=utf-8"),
    ("execution.js", "application/javascript; charset=utf-8"),
    ("understanding-graph.js", "application/javascript; charset=utf-8"),
    ("run-progress.js", "application/javascript; charset=utf-8"),
    ("run-graph.js", "application/javascript; charset=utf-8"),
    ("run-sky.js", "application/javascript; charset=utf-8"),
    ("run-overview.js", "application/javascript; charset=utf-8"),
    ("report.js", "application/javascript; charset=utf-8"),
    ("tree-layout.js", "application/javascript; charset=utf-8"),
    ("semantic-zoom.js", "application/javascript; charset=utf-8"),
    ("function-tree.js", "application/javascript; charset=utf-8"),
    ("viewer.js", "application/javascript; charset=utf-8"),
    ("trajectory.js", "application/javascript; charset=utf-8"),
    ("theme-fonts-LICENSE.txt", "text/plain; charset=utf-8"),
    ("workflow.json", "application/json; charset=utf-8"),
];

/// Configuration for the pure-Rust cosmic stars-map server.
#[derive(Debug, Clone)]
pub struct SkyServerConfig {
    pub host: String,
    pub port: u16,
    pub assets_dir: PathBuf,
    pub title: String,
    pub project: String,
    pub plan_path: Option<PathBuf>,
    pub state_path: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub graph_path: Option<PathBuf>,
    pub gate_path: Option<PathBuf>,
    pub zword_path: Option<PathBuf>,
    pub cards_path: Option<PathBuf>,
}

impl Default for SkyServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8787,
            assets_dir: default_assets_dir(),
            title: "Sub-REx64".to_string(),
            project: "Sub-REx64".to_string(),
            plan_path: None,
            state_path: None,
            config_path: None,
            graph_path: None,
            gate_path: None,
            zword_path: None,
            cards_path: None,
        }
    }
}

/// Shared config read dynamically on each HTTP request so the viewer never shows stale/fake state.
struct SkyState {
    cfg: SkyServerConfig,
    index_html: String,
    detail_html: String,
    api_catalog: String,
}

fn default_assets_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    if manifest_dir.is_dir() {
        return manifest_dir;
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let candidate = ancestor.join("assets");
            if candidate.join("run-overview.html").is_file() {
                return candidate;
            }
            let nested = ancestor.join("rust").join("assets");
            if nested.join("run-overview.html").is_file() {
                return nested;
            }
        }
    }
    PathBuf::from("rust/assets")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;
    // Howard Hinnant's civil_from_days (pure safe integer arithmetic, zero deps).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn resolve_config_path(cfg: &SkyServerConfig) -> Option<PathBuf> {
    if let Some(p) = &cfg.config_path {
        return Some(p.clone());
    }
    cfg.state_path
        .as_ref()
        .and_then(|p| p.parent().map(|d| d.join("config.json")))
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "state.json".to_string());
    let tmp_path = path.with_file_name(format!("{file_name}.{pid}.{nanos}.tmp"));
    {
        let mut f = fs::File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file: {}", tmp_path.display()))?;
        f.write_all(&bytes)
            .with_context(|| format!("failed to write temp file: {}", tmp_path.display()))?;
        let _ = f.sync_all();
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(anyhow!(
            "failed to rename {} -> {}: {err}",
            tmp_path.display(),
            path.display()
        ));
    }
    Ok(())
}

fn default_config_value() -> Value {
    let lanes = LaneConfig::default();
    json!({
        "max_llm": lanes.llm_api,
        "max_scan": lanes.static_scan,
        "max_build": lanes.heavy_build,
        "max_review": lanes.reviewer,
        "budget_usd": 0.0,
        "profile": "balanced",
        "require_approval": true,
        "pending_approvals": [],
        "control": {
            "paused": false,
            "cancelled": false
        }
    })
}

fn load_config_value(cfg: &SkyServerConfig) -> (Value, bool) {
    let mut val = default_config_value();
    let Some(path) = resolve_config_path(cfg) else {
        return (val, false);
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return (val, false);
    };
    let Ok(disk) = serde_json::from_str::<Value>(&raw) else {
        return (val, false);
    };
    if let (Some(base), Some(over)) = (val.as_object_mut(), disk.as_object()) {
        for (k, v) in over {
            base.insert(k.clone(), v.clone());
        }
    }
    (val, true)
}

fn build_structure_payload(plan_path: Option<&Path>) -> Value {
    match build_plan_payload(plan_path) {
        Ok(plan) if plan.get("available").and_then(Value::as_bool) == Some(true) => {
            let relations = plan
                .get("relations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let capabilities = plan
                .get("capabilities")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let locked = plan
                .get("locked")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let excluded = plan
                .get("excluded")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            json!({
                "schema_version": 1,
                "available": true,
                "manifest_sha256": plan.get("manifest_sha256").cloned().unwrap_or(Value::Null),
                "capabilities": capabilities,
                "relations": relations,
                "locked": locked,
                "excluded": excluded,
                "understanding": {
                    "available": !relations.is_empty(),
                    "relations": relations,
                }
            })
        }
        _ => json!({
            "schema_version": 1,
            "available": false,
            "reason": "no_block",
            "capabilities": [],
            "relations": []
        }),
    }
}

struct ZwordSummary {
    binary_name: String,
    summary: String,
    exports: Vec<String>,
    decompile_snippet: String,
    xrefs: Vec<String>,
}

fn file_basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

fn parse_zword_value(z: &Value) -> ZwordSummary {
    // 1. Raw pe_engine::DecompileResult
    if let Ok(dec) = serde_json::from_value::<crate::pe_engine::DecompileResult>(z.clone()) {
        let fn_name = dec
            .function_name
            .clone()
            .unwrap_or_else(|| dec.query.clone());
        let addr = dec.address.as_deref().unwrap_or("unknown");
        let status = dec
            .decompile_status
            .as_deref()
            .or(dec.status.as_deref())
            .unwrap_or("unknown");
        let lines_count = dec.line_count.unwrap_or(dec.lines.len() as u64);
        let decompile_snippet = if !dec.pseudocode.is_empty() {
            dec.pseudocode
        } else {
            dec.lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut seen = BTreeSet::new();
        let mut xrefs = Vec::new();
        for line in &dec.lines {
            if let Some(ctrl) = line.control_address.as_deref()
                && seen.insert(ctrl.to_string())
            {
                xrefs.push(format!("ctrl:{ctrl}"));
            }
            if let Some(src) = &line.source
                && let Some(a) = src.address.as_deref()
                && seen.insert(a.to_string())
            {
                xrefs.push(a.to_string());
            }
            if xrefs.len() >= 64 {
                break;
            }
        }
        return ZwordSummary {
            binary_name: file_basename(&dec.target_path).to_string(),
            summary: format!("{fn_name} @ {addr} · {lines_count} lines · status={status}"),
            exports: if fn_name.is_empty() {
                Vec::new()
            } else {
                vec![fn_name]
            },
            decompile_snippet,
            xrefs,
        };
    }

    // 2. Raw pe_engine::InspectResult
    if let Ok(ins) = serde_json::from_value::<crate::pe_engine::InspectResult>(z.clone()) {
        let fmt = ins.format.as_deref().unwrap_or("PE");
        let arch = ins.architecture.as_deref().unwrap_or("unknown");
        let exports: Vec<String> = ins
            .exports
            .iter()
            .take(64)
            .map(|e| {
                let label = e
                    .name
                    .clone()
                    .or_else(|| e.ordinal.map(|o| format!("ord#{o}")))
                    .unwrap_or_else(|| "export".to_string());
                match e.target_rva {
                    Some(rva) => format!("{label} @ 0x{rva:x}"),
                    None => label,
                }
            })
            .collect();
        let xrefs: Vec<String> = ins
            .imports
            .iter()
            .take(64)
            .map(|im| {
                let lib = im.library.as_deref().unwrap_or("?");
                let sym = im
                    .name
                    .clone()
                    .or_else(|| im.ordinal.map(|o| format!("ord#{o}")))
                    .unwrap_or_else(|| "?".to_string());
                format!("{lib}!{sym}")
            })
            .collect();
        let mut details = Vec::new();
        if let Some(entry) = ins.entry.as_deref() {
            details.push(format!("entry={entry}"));
        }
        if let Some(base) = ins.image_base.as_deref() {
            details.push(format!("image_base={base}"));
        }
        if let Some(sub) = ins.subsystem.as_deref() {
            details.push(format!("subsystem={sub}"));
        }
        for w in ins.warnings.iter().take(6) {
            details.push(format!("warning: {w}"));
        }
        return ZwordSummary {
            binary_name: file_basename(&ins.target_path).to_string(),
            summary: format!(
                "{fmt} {arch} · {} sections · {} exports · {} imports",
                ins.sections.len(),
                ins.exports.len(),
                ins.imports.len()
            ),
            exports,
            decompile_snippet: details.join("\n"),
            xrefs,
        };
    }

    // 3. Summary JSON format
    let binary_name = z
        .get("binary_name")
        .or_else(|| z.get("target_path"))
        .and_then(Value::as_str)
        .map(file_basename)
        .unwrap_or("binary")
        .to_string();
    let exports: Vec<String> = z
        .get("exports")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_string))
                })
                .collect()
        })
        .unwrap_or_default();
    let xrefs: Vec<String> = z
        .get("xrefs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let decompile_snippet = z
        .get("decompile_snippet")
        .or_else(|| z.get("pseudocode"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let summary = z
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    ZwordSummary {
        binary_name,
        summary,
        exports,
        decompile_snippet,
        xrefs,
    }
}

fn load_zword_summary(path: &Path) -> Result<ZwordSummary> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read zword JSON: {}", path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .with_context(|| format!("invalid zword JSON: {}", path.display()))?;
    Ok(parse_zword_value(&val))
}

fn is_allowed_origin(origin: Option<&str>) -> bool {
    let Some(raw) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let lower = raw.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('/');
    for base in ["http://127.0.0.1", "http://localhost", "http://[::1]"] {
        if trimmed == base {
            return true;
        }
        if let Some(rest) = trimmed.strip_prefix(base)
            && let Some(port_str) = rest.strip_prefix(':')
            && !port_str.is_empty()
            && port_str.len() <= 5
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok()
        {
            return true;
        }
    }
    false
}

fn extract_ctx_usize(
    ctx: &std::collections::BTreeMap<String, ActionContextValue>,
    key: &str,
) -> std::result::Result<usize, String> {
    let val = ctx
        .get(key)
        .ok_or_else(|| format!("missing required field '{key}'"))?;
    let parsed = match val {
        ActionContextValue::Number(n) => n
            .as_u64()
            .ok_or_else(|| format!("'{key}' must be an integer in 1..=64"))?,
        ActionContextValue::String(s) => s
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("'{key}' must be an integer in 1..=64"))?,
        _ => return Err(format!("'{key}' must be an integer in 1..=64")),
    };
    if !(1..=64).contains(&parsed) {
        return Err(format!("'{key}' must be between 1 and 64 (got {parsed})"));
    }
    Ok(parsed as usize)
}

fn extract_ctx_budget(
    ctx: &std::collections::BTreeMap<String, ActionContextValue>,
    key: &str,
) -> std::result::Result<f64, String> {
    let val = ctx
        .get(key)
        .ok_or_else(|| format!("missing required field '{key}'"))?;
    let parsed = match val {
        ActionContextValue::Number(n) => n
            .as_f64()
            .ok_or_else(|| format!("'{key}' must be a non-negative number"))?,
        ActionContextValue::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("'{key}' must be a non-negative number"))?,
        _ => return Err(format!("'{key}' must be a non-negative number")),
    };
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(format!("'{key}' must be a finite number >= 0"));
    }
    Ok((parsed * 100.0).round() / 100.0)
}

fn extract_ctx_profile(
    ctx: &std::collections::BTreeMap<String, ActionContextValue>,
) -> std::result::Result<String, String> {
    match ctx.get("profile") {
        None => Ok("balanced".to_string()),
        Some(ActionContextValue::String(s)) => {
            let p = s.trim().to_ascii_lowercase();
            if ALLOWED_PROFILES.contains(&p.as_str()) {
                Ok(p)
            } else {
                Err(format!(
                    "invalid profile '{s}'; expected one of fast, balanced, thorough"
                ))
            }
        }
        Some(ActionContextValue::Array(items)) => {
            let first = items
                .first()
                .ok_or_else(|| "profile selection must be non-empty".to_string())?;
            let p = first.trim().to_ascii_lowercase();
            if ALLOWED_PROFILES.contains(&p.as_str()) {
                Ok(p)
            } else {
                Err(format!(
                    "invalid profile '{first}'; expected one of fast, balanced, thorough"
                ))
            }
        }
        Some(_) => Err("profile must be a string or single-item array".to_string()),
    }
}

fn update_pending_approval(doc: &mut Value, target_id: &str, new_status: &str, ts: &str) -> bool {
    let Some(arr) = doc
        .get_mut("pending_approvals")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    for entry in arr.iter_mut() {
        if entry.get("id").and_then(Value::as_str) == Some(target_id)
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("status".to_string(), json!(new_status));
            obj.insert("decided_at".to_string(), json!(ts));
            obj.insert("decision_by".to_string(), json!("owner"));
            return true;
        }
    }
    false
}

fn parse_pending_approvals(val: &Value) -> Vec<PendingApproval> {
    val.get("pending_approvals")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| {
                    let st = item.get("status").and_then(Value::as_str).unwrap_or("pending");
                    st == "pending"
                })
                .filter_map(|item| {
                    Some(PendingApproval {
                        id: item.get("id")?.as_str()?.to_string(),
                        title: item
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("Approval")
                            .to_string(),
                        reason: item
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        surface_id: item
                            .get("surface_id")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn handle_a2ui_action(cfg: &SkyServerConfig, body: &[u8]) -> (&'static str, String) {
    let Ok(body_str) = std::str::from_utf8(body) else {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "request body must be valid UTF-8"}).to_string(),
        );
    };
    let msg = match parse_client_message(body_str) {
        Ok(m) => m,
        Err(err) => {
            return (
                "400 Bad Request",
                json!({"ok": false, "error": err.to_string()}).to_string(),
            );
        }
    };
    let ClientMessage::Action(act) = msg else {
        return (
            "200 OK",
            json!({"ok": true, "acknowledged": "error"}).to_string(),
        );
    };

    match act.name.as_str() {
        "apply_config" => {
            let max_llm = match extract_ctx_usize(&act.context, "max_llm") {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let max_scan = match extract_ctx_usize(&act.context, "max_scan") {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let max_build = match extract_ctx_usize(&act.context, "max_build") {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let max_review = match extract_ctx_usize(&act.context, "max_review") {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let budget_usd = match extract_ctx_budget(&act.context, "budget_usd") {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let profile = match extract_ctx_profile(&act.context) {
                Ok(v) => v,
                Err(e) => {
                    return ("400 Bad Request", json!({"ok": false, "error": e}).to_string());
                }
            };
            let Some(cfg_path) = resolve_config_path(cfg) else {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "no --config or --state path configured"})
                        .to_string(),
                );
            };
            let (mut current, _) = load_config_value(cfg);
            let require_approval = match act.context.get("require_approval") {
                Some(ActionContextValue::Bool(b)) => *b,
                _ => current
                    .get("require_approval")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            };
            let ts = utc_now_rfc3339();
            if let Some(obj) = current.as_object_mut() {
                obj.insert("max_llm".to_string(), json!(max_llm));
                obj.insert("max_scan".to_string(), json!(max_scan));
                obj.insert("max_build".to_string(), json!(max_build));
                obj.insert("max_review".to_string(), json!(max_review));
                obj.insert("budget_usd".to_string(), json!(budget_usd));
                obj.insert("profile".to_string(), json!(profile));
                obj.insert("require_approval".to_string(), json!(require_approval));
                obj.insert("updated_at".to_string(), json!(ts));
            }
            if let Err(err) = write_json_atomic(&cfg_path, &current) {
                return (
                    "500 Internal Server Error",
                    json!({"ok": false, "error": err.to_string()}).to_string(),
                );
            }
            (
                "200 OK",
                json!({"ok": true, "config": current}).to_string(),
            )
        }
        "approve" | "deny" => {
            let approval_id = act
                .context
                .get("id")
                .or_else(|| act.context.get("approval_id"))
                .and_then(|v| match v {
                    ActionContextValue::String(s) if !s.trim().is_empty() => Some(s.trim()),
                    _ => None,
                });
            let Some(approval_id) = approval_id else {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "missing approval id"}).to_string(),
                );
            };
            let new_status = if act.name == "approve" {
                "approved"
            } else {
                "denied"
            };
            let ts = utc_now_rfc3339();

            // 1. Check config.json
            if let Some(cfg_path) = resolve_config_path(cfg)
                && let Ok(raw) = fs::read_to_string(&cfg_path)
                && let Ok(mut doc) = serde_json::from_str::<Value>(&raw)
                && update_pending_approval(&mut doc, approval_id, new_status, &ts)
            {
                if let Err(err) = write_json_atomic(&cfg_path, &doc) {
                    return (
                        "500 Internal Server Error",
                        json!({"ok": false, "error": err.to_string()}).to_string(),
                    );
                }
                return (
                    "200 OK",
                    json!({"ok": true, "action": act.name, "id": approval_id, "status": new_status, "file": "config"}).to_string(),
                );
            }

            // 2. Check state.json
            if let Some(state_path) = &cfg.state_path
                && let Ok(raw) = fs::read_to_string(state_path)
                && let Ok(mut doc) = serde_json::from_str::<Value>(&raw)
                && update_pending_approval(&mut doc, approval_id, new_status, &ts)
            {
                if let Err(err) = write_json_atomic(state_path, &doc) {
                    return (
                        "500 Internal Server Error",
                        json!({"ok": false, "error": err.to_string()}).to_string(),
                    );
                }
                return (
                    "200 OK",
                    json!({"ok": true, "action": act.name, "id": approval_id, "status": new_status, "file": "state"}).to_string(),
                );
            }

            (
                "400 Bad Request",
                json!({"ok": false, "error": format!("no matching pending approval '{approval_id}'")})
                    .to_string(),
            )
        }
        other => (
            "400 Bad Request",
            json!({"ok": false, "error": format!("unsupported action '{other}'")}).to_string(),
        ),
    }
}

fn handle_job_action(
    cfg: &SkyServerConfig,
    job_id: &str,
    action: &str,
    body: &[u8],
) -> (&'static str, String) {
    if !matches!(action, "pause" | "resume" | "cancel" | "answer") {
        return (
            "404 Not Found",
            json!({"ok": false, "error": format!("unknown job action '{action}'")}).to_string(),
        );
    }
    let Some(state_path) = &cfg.state_path else {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "no --state path configured"}).to_string(),
        );
    };
    let req_body: Value = if body.is_empty() || body.iter().all(|b| b.is_ascii_whitespace()) {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(v) => v,
            Err(err) => {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": format!("invalid JSON body: {err}")}).to_string(),
                );
            }
        }
    };

    let Ok(raw_state) = fs::read_to_string(state_path) else {
        return (
            "404 Not Found",
            json!({"ok": false, "error": "live state file not found"}).to_string(),
        );
    };
    let Ok(mut state_doc) = serde_json::from_str::<Value>(&raw_state) else {
        return (
            "409 Conflict",
            json!({"ok": false, "error": "live state file is invalid JSON"}).to_string(),
        );
    };

    let live_job_id = state_doc
        .get("job")
        .and_then(|j| j.get("job_id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    match live_job_id.as_deref() {
        Some(id) if id == job_id => {}
        _ => {
            return (
                "404 Not Found",
                json!({"ok": false, "error": format!("job '{job_id}' not found in live state")})
                    .to_string(),
            );
        }
    }

    let ts = utc_now_rfc3339();
    let note = req_body
        .get("reason")
        .or_else(|| req_body.get("note"))
        .or_else(|| req_body.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let (new_status, event_msg, control_update) = match action {
        "pause" => (
            "paused",
            note.clone()
                .unwrap_or_else(|| "Owner paused job via control surface".to_string()),
            Some((Some(true), None)),
        ),
        "resume" => (
            "running",
            note.clone()
                .unwrap_or_else(|| "Owner resumed job via control surface".to_string()),
            Some((Some(false), None)),
        ),
        "cancel" => (
            "cancelled",
            note.clone()
                .unwrap_or_else(|| "Owner cancelled job via control surface".to_string()),
            Some((Some(false), Some(true))),
        ),
        "answer" => {
            let answer_text = req_body
                .get("answer")
                .or_else(|| req_body.get("text"))
                .or_else(|| req_body.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(answer_text) = answer_text else {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "missing answer text"}).to_string(),
                );
            };
            let req_id = req_body
                .get("request_id")
                .or_else(|| req_body.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("question");
            let current_status = state_doc
                .get("job")
                .and_then(|j| j.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("paused")
                .to_string();
            if let Some(job_obj) = state_doc.get_mut("job").and_then(Value::as_object_mut) {
                let answers = job_obj
                    .entry("answers")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = answers.as_array_mut() {
                    arr.push(json!({
                        "request_id": req_id,
                        "answer": answer_text,
                        "time": ts,
                    }));
                }
                if let Some(awaiting) = job_obj
                    .get_mut("pause")
                    .and_then(|p| p.get_mut("awaiting"))
                    .and_then(Value::as_array_mut)
                {
                    awaiting.retain(|v| v.as_str() != Some(req_id));
                }
            }
            let event_obj = json!({
                "time": ts,
                "phase": state_doc
                    .get("job")
                    .and_then(|j| j.get("phase"))
                    .and_then(Value::as_str)
                    .unwrap_or("owner_control"),
                "message": format!("Owner answered {req_id}: {answer_text}"),
            });
            if let Some(job_obj) = state_doc.get_mut("job").and_then(Value::as_object_mut) {
                let events = job_obj
                    .entry("events")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = events.as_array_mut() {
                    arr.push(event_obj.clone());
                }
            }
            if let Some(root) = state_doc.as_object_mut() {
                root.insert("updated_at".to_string(), json!(ts));
            }
            if let Err(err) = write_json_atomic(state_path, &state_doc) {
                return (
                    "500 Internal Server Error",
                    json!({"ok": false, "error": err.to_string()}).to_string(),
                );
            }
            return (
                "200 OK",
                json!({
                    "ok": true,
                    "job_id": job_id,
                    "action": action,
                    "status": current_status,
                    "event": event_obj
                })
                .to_string(),
            );
        }
        _ => unreachable!(),
    };

    let phase = state_doc
        .get("job")
        .and_then(|j| j.get("phase"))
        .and_then(Value::as_str)
        .unwrap_or("owner_control")
        .to_string();
    let event_obj = json!({
        "time": ts,
        "phase": phase,
        "message": event_msg,
    });

    if let Some(job_obj) = state_doc.get_mut("job").and_then(Value::as_object_mut) {
        job_obj.insert("status".to_string(), json!(new_status));
        match action {
            "pause" => {
                job_obj.insert(
                    "pause".to_string(),
                    json!({
                        "reason": "owner_hold",
                        "note": event_msg,
                    }),
                );
            }
            "resume" | "cancel" => {
                job_obj.insert("pause".to_string(), Value::Null);
            }
            _ => {}
        }
        let events = job_obj
            .entry("events")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = events.as_array_mut() {
            arr.push(event_obj.clone());
        }
    }

    if let Some(model_obj) = state_doc.get_mut("model").and_then(Value::as_object_mut) {
        model_obj.insert("paused".to_string(), json!(action == "pause"));
        if action == "cancel" {
            model_obj.insert("terminal".to_string(), json!(true));
        }
        let current_idx = model_obj
            .get("current")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        if let Some(idx) = current_idx
            && let Some(states) = model_obj.get_mut("states").and_then(Value::as_array_mut)
            && idx < states.len()
        {
            states[idx] = json!(new_status);
        }
    }

    if let Some(root) = state_doc.as_object_mut() {
        root.insert("updated_at".to_string(), json!(ts));
    }

    if let Err(err) = write_json_atomic(state_path, &state_doc) {
        return (
            "500 Internal Server Error",
            json!({"ok": false, "error": err.to_string()}).to_string(),
        );
    }

    if let Some((paused_flag, cancelled_flag)) = control_update
        && let Some(cfg_path) = resolve_config_path(cfg)
    {
        let (mut cfg_doc, _) = load_config_value(cfg);
        if let Some(root) = cfg_doc.as_object_mut() {
            let ctrl = root
                .entry("control")
                .or_insert_with(|| json!({"paused": false, "cancelled": false}));
            if let Some(cobj) = ctrl.as_object_mut() {
                if let Some(p) = paused_flag {
                    cobj.insert("paused".to_string(), json!(p));
                    cobj.insert("pause".to_string(), json!(p));
                }
                if let Some(c) = cancelled_flag {
                    cobj.insert("cancelled".to_string(), json!(c));
                    cobj.insert("cancel".to_string(), json!(c));
                }
                cobj.insert("updated_at".to_string(), json!(ts));
                cobj.insert("job_id".to_string(), json!(job_id));
            }
        }
        let _ = write_json_atomic(&cfg_path, &cfg_doc);
    }

    (
        "200 OK",
        json!({
            "ok": true,
            "job_id": job_id,
            "action": action,
            "status": new_status,
            "event": event_obj
        })
        .to_string(),
    )
}

fn build_plan_payload(plan_path: Option<&Path>) -> Result<Value> {
    let Some(path) = plan_path else {
        return Ok(json!({ "schema_version": 1, "available": false }));
    };
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read plan JSON: {}", path.display()))?;
    let plan: Value = serde_json::from_str(&raw)
        .with_context(|| format!("invalid plan JSON: {}", path.display()))?;
    let raw_caps = plan
        .get("capabilities")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if raw_caps.is_empty() {
        return Ok(json!({ "schema_version": 1, "available": false }));
    }

    let mut known = BTreeSet::new();
    for item in &raw_caps {
        if let Some(id) = item.get("id").and_then(Value::as_str)
            && !id.is_empty()
        {
            known.insert(id.to_string());
        }
    }

    let mut caps = Vec::new();
    let mut seen = BTreeSet::new();
    for item in &raw_caps {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        let parent = item
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| *p != id && known.contains(*p))
            .map(str::to_string);
        let depends_on: Vec<String> = item
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|d| *d != id && known.contains(*d))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let files_count = item
            .get("files")
            .or_else(|| item.get("paths"))
            .map(|v| match v {
                Value::Array(a) => a.len(),
                Value::Number(n) => n.as_u64().unwrap_or(0) as usize,
                _ => 0,
            })
            .unwrap_or(1);
        let tokens = item
            .get("own_tokens")
            .or_else(|| item.get("tokens"))
            .and_then(Value::as_u64);
        let iface: Vec<String> = item
            .get("interface")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .take(24)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let surface = match item.get("surface").and_then(Value::as_str) {
            Some("external") => Value::String("external".to_string()),
            Some("internal") => Value::String("internal".to_string()),
            _ => Value::Null,
        };
        let mut entry = json!({
            "id": id,
            "label": item.get("label").and_then(Value::as_str).unwrap_or(id),
            "parent": parent,
            "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
            "required": item.get("required").and_then(Value::as_bool).unwrap_or(false),
            "surface": surface,
            "depends_on": depends_on,
            "files": files_count,
            "tokens": tokens,
            "interface": iface,
            "interface_total": iface.len(),
        });
        if let Some(kept) = item.get("kept")
            && !kept.is_null()
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("kept".to_string(), kept.clone());
        }
        caps.push(entry);
    }

    let relations = plan
        .get("understanding")
        .and_then(|u| u.get("relations"))
        .or_else(|| {
            plan.get("manifest")
                .and_then(|m| m.get("understanding"))
                .and_then(|u| u.get("relations"))
        })
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let locked: Vec<String> = plan
        .get("locked")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let excluded: Vec<String> = plan
        .get("excluded")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();

    let manifest_sha256 = plan
        .get("manifest_sha256")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| sha256_hex(raw.as_bytes()));

    Ok(json!({
        "schema_version": 1,
        "available": true,
        // Use "live" (not "job") so run-overview.js re-checks /api/plan when files change on disk.
        // The client compares JSON.stringify before mutating state, so unchanged polls cause zero flicker.
        "phase": "live",
        "name": plan.get("name").and_then(Value::as_str).unwrap_or("Sub-REx64"),
        "goal": plan.get("goal").and_then(Value::as_str).unwrap_or("Whole-binary RE & orchestration"),
        "manifest_sha256": manifest_sha256,
        "truncated": false,
        "capabilities": caps,
        "relations": relations,
        "locked": locked,
        "excluded": excluded,
        "selection": {
            "locked": locked,
            "excluded": excluded,
            "manifest_sha256": manifest_sha256,
        },
        "understanding": {
            "available": !relations.is_empty(),
            "relations": relations,
        }
    }))
}

fn read_live_state(state_path: Option<&Path>) -> Option<Value> {
    let path = state_path?;
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn read_autofa_cards(cards_path: Option<&Path>) -> Vec<Value> {
    let Some(cpath) = cards_path else {
        return Vec::new();
    };
    let Ok(raw) = fs::read_to_string(cpath) else {
        return Vec::new();
    };
    if raw.trim_start().starts_with('[') {
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }
}

fn build_graph_payload(graph_path: Option<&Path>) -> (String, String) {
    let Some(path) = graph_path else {
        let body = r#"{"schema_version":1,"available":false,"version":"empty","nodes":[],"checks":[],"rounds":[]}"#.to_string();
        return ("empty".to_string(), body);
    };
    let Ok(raw) = fs::read_to_string(path) else {
        let body = r#"{"schema_version":1,"available":false,"version":"missing","nodes":[],"checks":[],"rounds":[]}"#.to_string();
        return ("missing".to_string(), body);
    };
    let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
        let body = r#"{"schema_version":1,"available":false,"version":"invalid","nodes":[],"checks":[],"rounds":[]}"#.to_string();
        return ("invalid".to_string(), body);
    };
    let version = sha256_hex(raw.as_bytes())[..16].to_string();
    if let Some(obj) = val.as_object_mut() {
        obj.entry("schema_version").or_insert_with(|| json!(1));
        obj.entry("available").or_insert_with(|| json!(true));
        obj.insert("version".to_string(), json!(version));
        obj.entry("nodes").or_insert_with(|| json!([]));
        obj.entry("checks").or_insert_with(|| json!([]));
        obj.entry("rounds").or_insert_with(|| json!([]));
    }
    let body = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
    (version, body)
}

fn build_run_payload(cfg: &SkyServerConfig, plan: &Value) -> Value {
    let cap_count = plan
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let stage_defs = json!([
        {"id": "discover", "title": "Discover", "role": "verifier"},
        {"id": "scope", "title": "Select scope", "role": "verifier"},
        {"id": "freeze", "title": "Freeze baseline", "role": "verifier"},
        {"id": "rewrite", "title": "Rewrite", "role": "author"},
        {"id": "verify", "title": "Verify", "role": "verifier"},
        {"id": "deliver", "title": "Deliver", "role": "verifier"}
    ]);
    // Only report active/running/done if a real state file says so — never fabricate progress.
    if let Some(live) = read_live_state(cfg.state_path.as_deref()) {
        return live;
    }
    let has_plan = cap_count > 0;
    let discover_state = if has_plan { "done" } else { "pending" };
    let states = json!([discover_state, "pending", "pending", "pending", "pending", "pending"]);
    let current = if has_plan { 1 } else { 0 };
    json!({
        "schema_version": 1,
        "run_id": "sub-rex64-idle",
        "project": cfg.project,
        "language": "en",
        "created_at": Value::Null,
        "updated_at": Value::Null,
        "stages": {
            "discover": {
                "status": discover_state,
                "summary": if has_plan { format!("{cap_count} capabilities loaded from plan file (idle)") } else { "No plan loaded".to_string() }
            },
            "scope": {"status": "pending", "summary": "No active job"}
        },
        "events": [],
        "review": null,
        "job": null,
        "progress": {
            "capabilities_total": cap_count,
            "capabilities_done": 0
        },
        "model": {
            "stages": stage_defs,
            "states": states,
            "current": current,
            "event_stages": [],
            "calls": [],
            "loops": {"repair": 0, "optimization": 0, "performance": 0},
            "terminal": false,
            "paused": true
        }
    })
}

fn build_catalog_payload() -> Value {
    json!({
        "schema_version": 1,
        "stages": [
            {"id": "discover", "title": "Discover", "role": "verifier", "does": "Map binaries, symbols, and capabilities"},
            {"id": "scope", "title": "Select scope", "role": "verifier", "does": "Owner picks target mechanics"},
            {"id": "freeze", "title": "Freeze baseline", "role": "verifier", "does": "Capture verifiable original vectors"},
            {"id": "rewrite", "title": "Rewrite", "role": "author", "does": "Generate Rust/C++ candidates"},
            {"id": "verify", "title": "Verify", "role": "verifier", "does": "Recompile and run behavior + benchmark gates"},
            {"id": "deliver", "title": "Deliver", "role": "verifier", "does": "Auto-select fastest verified combo"}
        ],
        "layers": [],
        "actors": [
            {"id": "host", "title": "Host orchestrator", "role": "controller"},
            {"id": "verifier", "title": "Gate verifier", "role": "verifier"},
            {"id": "author", "title": "SubNano author", "role": "author"}
        ],
        "tools": {},
        "host_steps": []
    })
}

fn build_a2ui_payload(cfg: &SkyServerConfig) -> Result<Value> {
    let default_lanes = LaneConfig::default();
    let (cfg_val, cfg_persisted) = load_config_value(cfg);
    let max_llm = cfg_val
        .get("max_llm")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 64) as usize)
        .unwrap_or(default_lanes.llm_api);
    let max_scan = cfg_val
        .get("max_scan")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 64) as usize)
        .unwrap_or(default_lanes.static_scan);
    let max_build = cfg_val
        .get("max_build")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 64) as usize)
        .unwrap_or(default_lanes.heavy_build);
    let max_review = cfg_val
        .get("max_review")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 64) as usize)
        .unwrap_or(default_lanes.reviewer);
    let budget_limit = cfg_val
        .get("budget_usd")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);
    let profile = cfg_val
        .get("profile")
        .and_then(Value::as_str)
        .filter(|p| ALLOWED_PROFILES.contains(p))
        .unwrap_or("balanced");
    let require_approval = cfg_val
        .get("require_approval")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let pc = PcStats::detect_local(&cfg.host);
    let live = read_live_state(cfg.state_path.as_deref());
    let live_job_id = live
        .as_ref()
        .and_then(|v| v.get("job"))
        .and_then(|j| j.get("job_id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let worker_status = live
        .as_ref()
        .and_then(|v| v.get("job"))
        .and_then(|j| j.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("idle");
    let worker_note = live
        .as_ref()
        .and_then(|v| v.get("job"))
        .and_then(|j| {
            j.get("pause")
                .and_then(|p| p.get("note"))
                .or_else(|| j.get("delivery").and_then(|d| d.get("summary")))
        })
        .and_then(Value::as_str)
        .map(str::to_string);
    let counters = live
        .as_ref()
        .and_then(|v| v.get("progress"))
        .and_then(|p| p.get("counters"));
    let caps_verified = counters
        .and_then(|c| c.get("capabilities_verified"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let caps_failed = counters
        .and_then(|c| c.get("capabilities_failed"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let cards = read_autofa_cards(cfg.cards_path.as_deref());
    let recent_errors: Vec<String> = cards
        .iter()
        .take(6)
        .map(|c| {
            let id = c.get("card_id").and_then(Value::as_str).unwrap_or("card");
            let kind = c.get("fault_kind").and_then(Value::as_str).unwrap_or("unknown");
            let sum = c.get("summary").and_then(Value::as_str).unwrap_or("");
            format!("[{kind}] {id}: {sum}")
        })
        .collect();
    let has_plan = cfg.plan_path.as_ref().is_some_and(|p| p.is_file());
    let has_graph = cfg.graph_path.as_ref().is_some_and(|p| p.is_file());
    let has_zword = cfg.zword_path.as_ref().is_some_and(|p| p.is_file());
    let has_gate = cfg.gate_path.as_ref().is_some_and(|p| p.is_file());
    let mut pending_approvals = parse_pending_approvals(&cfg_val);
    if let Some(live_doc) = &live {
        for pa in parse_pending_approvals(live_doc) {
            if !pending_approvals.iter().any(|p| p.id == pa.id) {
                pending_approvals.push(pa);
            }
        }
    }
    let snapshot = HarnessSnapshot {
        title: cfg.title.clone(),
        run_id: if worker_status == "idle" {
            "idle-no-active-job".into()
        } else {
            worker_status.into()
        },
        roles: vec![
            RoleStatus {
                role: "orchestrator".into(),
                active: 0,
                queued: 0,
                completed: caps_verified,
                failed: caps_failed,
            },
            RoleStatus {
                role: "pe_engine (zword)".into(),
                active: 0,
                queued: 0,
                completed: if has_zword { 1 } else { 0 },
                failed: cards.len(),
            },
            RoleStatus {
                role: "static_scan".into(),
                active: 0,
                queued: 0,
                completed: if has_plan { 1 } else { 0 },
                failed: 0,
            },
            RoleStatus {
                role: "heavy_build".into(),
                active: 0,
                queued: 0,
                completed: if has_gate { 1 } else { 0 },
                failed: 0,
            },
            RoleStatus {
                role: "reviewer (autofa)".into(),
                active: 0,
                queued: 0,
                completed: cards.len(),
                failed: 0,
            },
        ],
        stages: vec![
            StageStatus {
                name: "plan_file".into(),
                state: if has_plan { "loaded" } else { "absent" }.into(),
                detail: cfg
                    .plan_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "none".into()),
            },
            StageStatus {
                name: "graph_file".into(),
                state: if has_graph { "loaded" } else { "absent" }.into(),
                detail: cfg
                    .graph_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "none".into()),
            },
            StageStatus {
                name: "zword_snapshot".into(),
                state: if has_zword { "loaded" } else { "absent" }.into(),
                detail: cfg
                    .zword_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "none".into()),
            },
            StageStatus {
                name: "pe_gate_artifact".into(),
                state: if has_gate { "loaded" } else { "absent" }.into(),
                detail: cfg
                    .gate_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "none".into()),
            },
            StageStatus {
                name: "worker_loop".into(),
                state: worker_status.into(),
                detail: worker_note.unwrap_or_else(|| {
                    if live.is_some() {
                        "backed by --state file".into()
                    } else {
                        "no worker running (static read-only files only)".into()
                    }
                }),
            },
        ],
        budget: BudgetStatus {
            spend_usd: 0.0,
            limit_usd: budget_limit,
            tokens_used: 0,
            token_limit: 0,
            lanes: vec![
                LaneUsage {
                    name: "waiting".into(),
                    active: 0,
                    limit: default_lanes.waiting_limit,
                },
                LaneUsage {
                    name: "llm_api".into(),
                    active: 0,
                    limit: max_llm,
                },
                LaneUsage {
                    name: "static_scan".into(),
                    active: 0,
                    limit: max_scan,
                },
                LaneUsage {
                    name: "heavy_build".into(),
                    active: 0,
                    limit: max_build,
                },
                LaneUsage {
                    name: "reviewer".into(),
                    active: 0,
                    limit: max_review,
                },
            ],
        },
        pc,
        pending_approvals,
        recent_errors,
    };

    let mut session = A2uiSession::new();
    for line in config_form_surface(
        "rex64-config",
        max_llm,
        max_scan,
        max_build,
        max_review,
        snapshot.budget.limit_usd,
    ) {
        let _ = session.apply(&line);
    }
    let _ = session.apply(
        &json!({
            "version": "v0.9.1",
            "updateDataModel": {
                "surfaceId": "rex64-config",
                "path": "/config/profile",
                "value": [profile]
            }
        })
        .to_string(),
    );
    let _ = session.apply(
        &json!({
            "version": "v0.9.1",
            "updateDataModel": {
                "surfaceId": "rex64-config",
                "path": "/config/require_approval",
                "value": require_approval
            }
        })
        .to_string(),
    );

    if let Some(zpath) = &cfg.zword_path
        && zpath.is_file()
    {
        let z = load_zword_summary(zpath)?;
        let export_refs: Vec<&str> = z.exports.iter().map(String::as_str).collect();
        let xref_refs: Vec<&str> = z.xrefs.iter().map(String::as_str).collect();
        for line in zword_inspection_surface(
            "zword-target",
            &z.binary_name,
            &z.summary,
            &export_refs,
            &z.decompile_snippet,
            &xref_refs,
        ) {
            let _ = session.apply(&line);
        }
    }

    if let Some(gpath) = &cfg.gate_path
        && gpath.is_file()
    {
        let raw = fs::read_to_string(gpath)?;
        let parsed: Value = serde_json::from_str(&raw)?;
        let gate_val = if let Ok(gr) = serde_json::from_value::<pe_gate::GateResult>(parsed.clone()) {
            let sha = pe_gate::sha256_file(gpath).unwrap_or_default();
            if let Ok(sel) = pe_gate::select_implementations(
                &gr,
                &gpath.to_string_lossy(),
                &sha,
                pe_gate::SelectionThresholds::default(),
            ) {
                normalize_selection_for_a2ui(&sel)
            } else {
                parsed
            }
        } else {
            parsed
        };
        for line in pe_gate_surface("pe-gate-live", &gate_val) {
            let _ = session.apply(&line);
        }
    }

    for (i, c) in cards.into_iter().take(6).enumerate() {
        let ev: Vec<String> = c
            .get("evidence_lines")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let ev_refs: Vec<&str> = ev.iter().map(String::as_str).collect();
        for line in autofa_failure_card_surface(
            &format!("autofa-card-{i}"),
            c.get("card_id").and_then(Value::as_str).unwrap_or("card"),
            c.get("fault_kind").and_then(Value::as_str).unwrap_or("unknown"),
            c.get("summary").and_then(Value::as_str).unwrap_or(""),
            &ev_refs,
        ) {
            let _ = session.apply(&line);
        }
    }

    let surfaces: Vec<Value> = session
        .snapshots()
        .into_iter()
        .filter_map(Result::ok)
        .map(|s| {
            json!({
                "surfaceId": s.surface_id,
                "catalogId": s.catalog_id,
                "components": s.components,
                "dataModel": s.data_model,
            })
        })
        .collect();

    let state_source = if live.is_some() { "state_file" } else { "idle_no_worker" };
    Ok(json!({
        "schema_version": "v0.9.1",
        "source": state_source,
        "job_id": live_job_id,
        "job_status": worker_status,
        "config_persisted": cfg_persisted,
        "snapshot": snapshot,
        "surface_count": surfaces.len(),
        "surfaces": surfaces,
    }))
}

fn normalize_selection_for_a2ui(sel: &pe_gate::SelectionTable) -> Value {
    let functions: Vec<Value> = sel
        .functions
        .iter()
        .map(|f| {
            let metrics = f.metrics.as_ref();
            json!({
                "function": f.function,
                "winner": f.implementation.as_str(),
                "reason": f.reason,
                "wall_ms": metrics.map(|m| m.wall_s * 1000.0),
                "cpu_ms": metrics.map(|m| m.cpu_s * 1000.0),
                "rss_kb": metrics.map(|m| m.peak_mib * 1024.0),
            })
        })
        .collect();
    json!({
        "counts": {
            "original": sel.counts.original,
            "rust": sel.counts.rust,
            "cpp": sel.counts.cpp,
        },
        "functions": functions,
    })
}

fn inject_a2ui_dock(mut html: String, title: &str) -> String {
    let safe_title = crate::a2ui::escape_html(title);
    let dock = format!(
        r#"
<style>
#rex-dock-btn {{
  position: fixed; right: 18px; bottom: 86px; z-index: 9998;
  background: linear-gradient(135deg,#6d28d9,#4c1d95); color: #f5f3ff;
  border: 1px solid rgba(196,181,253,.45); border-radius: 999px;
  padding: 9px 16px; font: 600 13px/1.1 system-ui,sans-serif; cursor: pointer;
  box-shadow: 0 8px 28px rgba(76,29,149,.45); letter-spacing: .02em;
}}
#rex-dock-btn:hover {{ filter: brightness(1.12); }}
#rex-dock {{
  position: fixed; top: 0; right: 0; width: min(440px, 92vw); height: 100vh; z-index: 9999;
  background: rgba(12,10,20,.94); backdrop-filter: blur(14px); color: #e9e4f7;
  border-left: 1px solid rgba(167,139,250,.32); box-shadow: -12px 0 40px rgba(0,0,0,.55);
  display: flex; flex-direction: column; transform: translateX(102%);
  transition: transform .22s ease; font: 13px/1.45 system-ui,sans-serif;
}}
#rex-dock.open {{ transform: translateX(0); }}
#rex-dock-head {{
  display: flex; align-items: center; justify-content: space-between;
  padding: 14px 16px; border-bottom: 1px solid rgba(167,139,250,.22);
}}
#rex-dock-head strong {{ font-size: 14px; color: #ddd6fe; }}
#rex-dock-close {{
  background: transparent; color: #c4b5fd; border: 1px solid rgba(167,139,250,.35);
  border-radius: 6px; padding: 4px 10px; cursor: pointer;
}}
#rex-dock-body {{ padding: 14px 16px; overflow-y: auto; flex: 1; display: grid; gap: 12px; align-content: start; }}
.rex-card {{
  background: rgba(30,24,48,.78); border: 1px solid rgba(167,139,250,.22);
  border-radius: 10px; padding: 12px;
}}
.rex-card h3 {{ margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: .07em; color: #a78bfa; }}
.rex-kv {{ display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; font-size: 12px; }}
.rex-kv span:first-child {{ color: #9ca3af; }}
.rex-pre {{
  margin: 6px 0 0; padding: 8px; border-radius: 6px; background: rgba(7,6,12,.85);
  font: 11px/1.4 ui-monospace,Consolas,monospace; color: #d8b4fe; overflow-x: auto; white-space: pre-wrap;
}}
.rex-pill {{
  display: inline-block; padding: 2px 7px; border-radius: 999px; font-size: 11px;
  background: rgba(109,40,217,.3); border: 1px solid rgba(167,139,250,.35); margin: 2px 4px 2px 0;
}}
.rex-form {{ display: grid; grid-template-columns: 1fr 1fr; gap: 8px; margin-top: 4px; }}
.rex-form label {{ display: flex; flex-direction: column; gap: 3px; font-size: 11px; color: #9ca3af; }}
.rex-form input, .rex-form select {{
  background: rgba(7,6,12,.9); color: #f5f3ff; border: 1px solid rgba(167,139,250,.35);
  border-radius: 6px; padding: 5px 8px; font: 12px/1.2 ui-monospace,Consolas,monospace;
}}
.rex-actions {{ display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }}
.rex-btn {{
  background: rgba(109,40,217,.35); color: #f5f3ff; border: 1px solid rgba(167,139,250,.45);
  border-radius: 6px; padding: 5px 10px; font: 600 11px/1.2 system-ui,sans-serif; cursor: pointer;
}}
.rex-btn:hover:not(:disabled) {{ filter: brightness(1.15); }}
.rex-btn:disabled {{ opacity: .45; cursor: not-allowed; }}
.rex-btn-primary {{ background: linear-gradient(135deg,#7c3aed,#5b21b6); }}
.rex-btn-danger {{ background: rgba(185,28,28,.45); border-color: rgba(248,113,113,.5); }}
.rex-feedback {{ margin-top: 6px; font-size: 11px; min-height: 14px; color: #a7f3d0; }}
.rex-feedback.err {{ color: #fca5a5; }}
</style>
<button id="rex-dock-btn" type="button" title="Open Sub-REx64 Generative UI">&#9889; {safe_title} UI</button>
<aside id="rex-dock" aria-label="Sub-REx64 Generative UI">
  <div id="rex-dock-head">
    <strong>&#9889; {safe_title} &middot; Generative UI (A2UI v0.9.1)</strong>
    <div style="display:flex;gap:6px">
      <button id="rex-dock-refresh" type="button" style="background:transparent;color:#c4b5fd;border:1px solid rgba(167,139,250,.35);border-radius:6px;padding:4px 10px;cursor:pointer;">Refresh</button>
      <button id="rex-dock-close" type="button">Close</button>
    </div>
  </div>
  <div id="rex-dock-body"><div class="rex-card">Loading live snapshot&hellip;</div></div>
</aside>
<script>
(() => {{
  const btn = document.getElementById('rex-dock-btn');
  const dock = document.getElementById('rex-dock');
  const close = document.getElementById('rex-dock-close');
  const refresh = document.getElementById('rex-dock-refresh');
  const body = document.getElementById('rex-dock-body');
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({{'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}}[c]));
  let pollId = 0;
  let lastMsg = '';
  let lastMsgErr = false;
  const isEditingConfig = () => {{
    const active = document.activeElement;
    if (!active) return false;
    const tag = (active.tagName || '').toUpperCase();
    if (tag !== 'INPUT' && tag !== 'SELECT' && tag !== 'TEXTAREA') return false;
    const cfgCard = body.querySelector('[data-surface="rex64-config"]');
    return !!(cfgCard && cfgCard.contains(active));
  }};
  const setFeedback = (el, msg, isErr) => {{
    lastMsg = msg;
    lastMsgErr = !!isErr;
    if (el) {{
      el.textContent = msg;
      el.className = 'rex-feedback' + (isErr ? ' err' : '');
    }}
  }};
  const startPoll = () => {{ if (!pollId) pollId = setInterval(() => {{ if (dock.classList.contains('open') && !isEditingConfig()) load(false); }}, 5000); }};
  const stopPoll = () => {{ if (pollId) {{ clearInterval(pollId); pollId = 0; }} }};
  const toggle = () => {{ dock.classList.toggle('open'); if (dock.classList.contains('open')) {{ load(true); startPoll(); }} else {{ stopPoll(); }} }};
  btn.addEventListener('click', toggle);
  close.addEventListener('click', () => {{ dock.classList.remove('open'); stopPoll(); }});
  refresh.addEventListener('click', () => load(true));
  async function postJobAction(jobId, action, fbEl) {{
    try {{
      const res = await fetch(`/api/jobs/${{encodeURIComponent(jobId)}}/${{encodeURIComponent(action)}}`, {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{}}),
      }});
      const out = await res.json().catch(() => ({{}}));
      if (!res.ok || out.ok === false) {{
        setFeedback(fbEl, `Job ${{action}} failed: ${{out.error || res.status}}`, true);
        return;
      }}
      setFeedback(fbEl, `Job ${{jobId}} → ${{out.status || action}}`, false);
      await load(true);
    }} catch (err) {{
      setFeedback(fbEl, `Job ${{action}} error: ${{err}}`, true);
    }}
  }}
  async function applyConfigForm(formEl, fbEl) {{
    const profileVal = String(formEl.elements.profile.value || 'balanced');
    const envelope = {{
      version: 'v0.9.1',
      action: {{
        name: 'apply_config',
        surfaceId: 'rex64-config',
        sourceComponentId: 'submit_btn',
        timestamp: new Date().toISOString(),
        context: {{
          max_llm: String(formEl.elements.max_llm.value).trim(),
          max_scan: String(formEl.elements.max_scan.value).trim(),
          max_build: String(formEl.elements.max_build.value).trim(),
          max_review: String(formEl.elements.max_review.value).trim(),
          budget_usd: String(formEl.elements.budget_usd.value).trim(),
          profile: [profileVal],
          require_approval: true,
        }},
      }},
    }};
    try {{
      const res = await fetch('/api/a2ui/action', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify(envelope),
      }});
      const out = await res.json().catch(() => ({{}}));
      if (!res.ok || out.ok === false) {{
        setFeedback(fbEl, `Save failed: ${{out.error || res.status}}`, true);
        return;
      }}
      setFeedback(fbEl, `Saved config (profile=${{profileVal}}, budget=$${{out.config ? out.config.budget_usd : ''}})`, false);
      await load(true);
    }} catch (err) {{
      setFeedback(fbEl, `Save error: ${{err}}`, true);
    }}
  }}
  async function load(force) {{
    if (!force && isEditingConfig()) return;
    try {{
      const res = await fetch('/api/a2ui', {{ cache: 'no-store' }});
      const data = await res.json();
      if (!force && isEditingConfig()) return;
      const s = data.snapshot || {{}};
      const pc = s.pc || {{}};
      const b = s.budget || {{}};
      const jobId = data.job_id || '';
      const jobControls = jobId
        ? `<div class="rex-actions">
             <button class="rex-btn" type="button" data-job-action="pause" data-job-id="${{esc(jobId)}}">Pause</button>
             <button class="rex-btn rex-btn-primary" type="button" data-job-action="resume" data-job-id="${{esc(jobId)}}">Resume</button>
             <button class="rex-btn rex-btn-danger" type="button" data-job-action="cancel" data-job-id="${{esc(jobId)}}">Cancel</button>
           </div><div class="rex-feedback" id="rex-job-fb"></div>`
        : '';
      const cpuRow = pc.cpu_percent != null ? `<span>CPU</span><span>${{esc(pc.cpu_percent)}}%</span>` : '';
      const ramRow = (pc.ram_used_gb != null && pc.ram_total_gb != null)
        ? `<span>RAM</span><span>${{esc(pc.ram_used_gb)}} / ${{esc(pc.ram_total_gb)}} GB</span>`
        : '';
      const parts = [];
      parts.push(`<div class="rex-card"><h3>Status (Truthful Source)</h3><div class="rex-kv">
        <span>Worker</span><span>${{esc(data.source === 'state_file' ? (jobId ? jobId + ' (' + s.run_id + ')' : s.run_id) : 'IDLE — no worker running')}}</span>
        <span>Threads</span><span>${{esc(pc.logical_threads)}} logical</span>
        ${{cpuRow}}
        ${{ramRow}}
        <span>Host</span><span>${{esc(pc.host_label)}}</span>
        <span>Budget</span><span>${{b.limit_usd > 0 ? '$' + esc(b.spend_usd) + ' / $' + esc(b.limit_usd) : 'unset (no active job)'}}</span>
        <span>Tokens</span><span>${{b.token_limit > 0 ? esc(b.tokens_used) + ' / ' + esc(b.token_limit) : 'unset (no active job)'}}</span>
      </div>${{jobControls}}</div>`);
      if (Array.isArray(s.stages)) {{
        parts.push(`<div class="rex-card"><h3>Loaded Files &amp; Worker</h3><div class="rex-kv">` +
          s.stages.map(st => `<span>${{esc(st.name)}}</span><span>${{esc(st.state)}}${{st.name === 'worker_loop' && st.detail ? ' — ' + esc(st.detail) : ''}}</span>`).join('') +
          `</div></div>`);
      }}
      if (Array.isArray(b.lanes)) {{
        parts.push(`<div class="rex-card"><h3>Concurrency Lanes</h3>` +
          b.lanes.map(l => `<span class="rex-pill">${{esc(l.name)}}: ${{esc(l.active)}}/${{esc(l.limit)}}</span>`).join('') +
          `</div>`);
      }}
      if (Array.isArray(s.roles)) {{
        parts.push(`<div class="rex-card"><h3>Roles</h3>` +
          s.roles.map(r => `<span class="rex-pill">${{esc(r.role)}}: ${{esc(r.active)}} active · ${{esc(r.completed)}} ok · ${{esc(r.failed)}} fail</span>`).join('') +
          `</div>`);
      }}
      if (Array.isArray(s.recent_errors) && s.recent_errors.length) {{
        parts.push(`<div class="rex-card"><h3>Recent Real Failures (AutoFA)</h3>` +
          s.recent_errors.map(e => `<pre class="rex-pre">${{esc(e)}}</pre>`).join('') +
          `</div>`);
      }}
      for (const sf of (data.surfaces || [])) {{
        const dm = sf.dataModel || {{}};
        let inner = `<div class="rex-card" data-surface="${{esc(sf.surfaceId)}}"><h3>A2UI &middot; ${{esc(sf.surfaceId)}}</h3>`;
        if (dm.fault_kind || dm.card_id) {{
          inner += `<div class="rex-kv" style="margin-bottom:6px"><span>Card</span><span>${{esc(dm.card_id || sf.surfaceId)}}</span><span>Fault</span><span>${{esc(dm.fault_kind || 'unknown')}}</span></div>`;
        }}
        if (dm.title) {{
          inner += `<div style="color:#ddd6fe;font-weight:600;margin-bottom:4px">${{esc(dm.title)}}</div>`;
        }}
        if (dm.summary) inner += `<div>${{esc(dm.summary)}}</div>`;
        if (dm.evidence && typeof dm.evidence === 'object') {{
          const evLines = Object.values(dm.evidence);
          if (evLines.length) {{
            inner += `<pre class="rex-pre">${{esc(evLines.join('\n'))}}</pre>`;
          }}
        }}
        if (typeof dm.exports === 'string' && dm.exports) {{
          inner += `<div style="margin-top:6px"><div style="color:#9ca3af;font-size:11px;margin-bottom:2px">Exports</div>` +
            dm.exports.split('\n').filter(Boolean).map(e => `<span class="rex-pill">${{esc(e)}}</span>`).join('') +
            `</div>`;
        }}
        if (dm.counts && typeof dm.counts === 'object') {{
          inner += `<div style="margin-top:6px">` +
            Object.values(dm.counts).map(v => `<span class="rex-pill">${{esc(v)}}</span>`).join('') +
            `</div>`;
        }}
        if (dm.rows && typeof dm.rows === 'object') {{
          const rowVals = Object.values(dm.rows);
          if (rowVals.length) {{
            inner += `<div class="rex-kv" style="margin-top:6px">` +
              rowVals.map(r => `<span>${{esc(r.name)}}</span><span>${{esc(r.winner)}}${{r.metrics ? ' (' + esc(r.metrics) + ')' : ''}}</span>`).join('') +
              `</div>`;
          }}
        }}
        if (typeof dm.decompile === 'string' && dm.decompile) {{
          inner += `<pre class="rex-pre">${{esc(dm.decompile)}}</pre>`;
        }}
        if (typeof dm.xrefs === 'string' && dm.xrefs) {{
          inner += `<div style="margin-top:6px"><div style="color:#9ca3af;font-size:11px;margin-bottom:2px">Cross-References</div><pre class="rex-pre">${{esc(dm.xrefs)}}</pre></div>`;
        }}
        if (dm.config && typeof dm.config === 'object') {{
          const c = dm.config;
          const profile = Array.isArray(c.profile) ? (c.profile[0] || 'balanced') : String(c.profile || 'balanced');
          inner += `<form id="rex-cfg-form" class="rex-form">
            <label>Max LLM<input name="max_llm" type="number" min="1" max="64" value="${{esc(c.max_llm)}}" required></label>
            <label>Max Scan<input name="max_scan" type="number" min="1" max="64" value="${{esc(c.max_scan)}}" required></label>
            <label>Max Build<input name="max_build" type="number" min="1" max="64" value="${{esc(c.max_build)}}" required></label>
            <label>Max Review<input name="max_review" type="number" min="1" max="64" value="${{esc(c.max_review)}}" required></label>
            <label>Budget (USD)<input name="budget_usd" type="number" min="0" step="0.01" value="${{esc(c.budget_usd)}}" required></label>
            <label>Profile<select name="profile">
              <option value="fast"${{profile === 'fast' ? ' selected' : ''}}>Fast</option>
              <option value="balanced"${{profile === 'balanced' ? ' selected' : ''}}>Balanced</option>
              <option value="thorough"${{profile === 'thorough' ? ' selected' : ''}}>Thorough</option>
            </select></label>
            <div style="grid-column:1 / -1;display:flex;align-items:center;gap:8px;margin-top:4px">
              <button class="rex-btn rex-btn-primary" type="submit">Apply Config</button>
              <span class="rex-feedback${{lastMsgErr ? ' err' : ''}}" id="rex-cfg-fb">${{esc(lastMsg)}}</span>
            </div>
          </form>`;
        }}
        inner += `</div>`;
        parts.push(inner);
      }}
      body.innerHTML = parts.join('');
      const cfgForm = document.getElementById('rex-cfg-form');
      if (cfgForm) {{
        const cfgFb = document.getElementById('rex-cfg-fb');
        cfgForm.addEventListener('submit', (ev) => {{ ev.preventDefault(); applyConfigForm(cfgForm, cfgFb); }});
      }}
      const jobFb = document.getElementById('rex-job-fb');
      for (const actBtn of body.querySelectorAll('[data-job-action]')) {{
        actBtn.addEventListener('click', () => postJobAction(actBtn.dataset.jobId, actBtn.dataset.jobAction, jobFb));
      }}
    }} catch (err) {{
      body.innerHTML = `<div class="rex-card"><h3>Error</h3><pre class="rex-pre">${{esc(err)}}</pre></div>`;
    }}
  }}
  window.__rexDockLoad = load;
}})();
</script>
"#
    );
    if let Some(pos) = html.rfind("</body>") {
        html.insert_str(pos, &dock);
    } else {
        html.push_str(&dock);
    }
    html
}

fn build_state(cfg: &SkyServerConfig) -> Result<SkyState> {
    let overview_path = cfg.assets_dir.join("run-overview.html");
    let raw_overview = fs::read_to_string(&overview_path).with_context(|| {
        format!(
            "run-overview.html not found in assets dir: {}",
            overview_path.display()
        )
    })?;
    let titled = raw_overview.replace(
        "<title>nanolize run</title>",
        &format!("<title>{}</title>", crate::a2ui::escape_html(&cfg.title)),
    );
    let index_html = inject_a2ui_dock(titled, &cfg.title);

    let detail_path = cfg.assets_dir.join("run-dashboard.html");
    let raw_detail = fs::read_to_string(&detail_path).unwrap_or_else(|_| index_html.clone());
    let detail_html = inject_a2ui_dock(raw_detail, &cfg.title);

    let catalog_val = build_catalog_payload();

    Ok(SkyState {
        cfg: cfg.clone(),
        index_html,
        detail_html,
        api_catalog: serde_json::to_string(&catalog_val)?,
    })
}

fn write_http_with_etag(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    etag: Option<&str>,
    head_only: bool,
    body: &[u8],
) {
    let etag_line = etag
        .map(|v| format!("ETag: \"{v}\"\r\n"))
        .unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{etag_line}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if !head_only && !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn write_http(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    write_http_with_etag(stream, status, content_type, None, false, body);
}

fn handle_request(mut stream: TcpStream, state: &SkyState) {
    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut if_none_match: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut content_length: Option<usize> = None;
    let mut bad_content_length = false;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("if-none-match") {
                if_none_match = Some(val.trim_matches('"').to_string());
            } else if key.eq_ignore_ascii_case("origin") {
                origin = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("content-length") {
                match val.parse::<usize>() {
                    Ok(n) => content_length = Some(n),
                    Err(_) => bad_content_length = true,
                }
            }
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    if method == "OPTIONS" {
        if !is_allowed_origin(origin.as_deref()) {
            write_http(
                &mut stream,
                "403 Forbidden",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"forbidden origin"}"#,
            );
            return;
        }
        write_http(&mut stream, "204 No Content", "text/plain; charset=utf-8", b"");
        return;
    }

    if method == "POST" {
        if !is_allowed_origin(origin.as_deref()) {
            write_http(
                &mut stream,
                "403 Forbidden",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"forbidden origin"}"#,
            );
            return;
        }
        if bad_content_length {
            write_http(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"invalid Content-Length"}"#,
            );
            return;
        }
        let body_len = content_length.unwrap_or(0);
        if body_len > MAX_POST_BODY_BYTES {
            write_http(
                &mut stream,
                "413 Payload Too Large",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"payload too large (max 1 MiB)"}"#,
            );
            return;
        }
        let mut body = vec![0u8; body_len];
        if body_len > 0 && reader.read_exact(&mut body).is_err() {
            write_http(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"incomplete request body"}"#,
            );
            return;
        }

        if path == "/api/a2ui/action" {
            let (status, resp) = handle_a2ui_action(&state.cfg, &body);
            write_http(
                &mut stream,
                status,
                "application/json; charset=utf-8",
                resp.as_bytes(),
            );
            return;
        }
        if let Some(rest) = path.strip_prefix("/api/jobs/")
            && let Some((job_id, action)) = rest.split_once('/')
            && !job_id.is_empty()
            && !action.contains('/')
            && job_id != ".."
        {
            let (status, resp) = handle_job_action(&state.cfg, job_id, action, &body);
            write_http(
                &mut stream,
                status,
                "application/json; charset=utf-8",
                resp.as_bytes(),
            );
            return;
        }

        if matches!(
            path,
            "/" | "/index.html"
                | "/detail"
                | "/run-dashboard.html"
                | "/api/run"
                | "/api/plan"
                | "/api/catalog"
                | "/api/graph"
                | "/api/a2ui"
                | "/api/config"
                | "/api/structure"
        ) {
            write_http(
                &mut stream,
                "405 Method Not Allowed",
                "application/json; charset=utf-8",
                br#"{"error":"method not allowed"}"#,
            );
        } else {
            write_http(
                &mut stream,
                "404 Not Found",
                "application/json; charset=utf-8",
                br#"{"error":"not found"}"#,
            );
        }
        return;
    }

    let head_only = method == "HEAD";
    if method != "GET" && method != "HEAD" {
        write_http(
            &mut stream,
            "405 Method Not Allowed",
            "application/json; charset=utf-8",
            br#"{"error":"method not allowed"}"#,
        );
        return;
    }

    match path {
        "/" | "/index.html" => write_http_with_etag(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            None,
            head_only,
            state.index_html.as_bytes(),
        ),
        "/detail" | "/run-dashboard.html" => write_http_with_etag(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            None,
            head_only,
            state.detail_html.as_bytes(),
        ),
        "/api/run" => {
            let plan = build_plan_payload(state.cfg.plan_path.as_deref())
                .unwrap_or_else(|_| json!({"schema_version": 1, "available": false}));
            let body = serde_json::to_string(&build_run_payload(&state.cfg, &plan))
                .unwrap_or_else(|_| "{}".to_string());
            write_http_with_etag(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                None,
                head_only,
                body.as_bytes(),
            );
        }
        "/api/plan" => {
            let body = build_plan_payload(state.cfg.plan_path.as_deref())
                .and_then(|v| Ok(serde_json::to_string(&v)?))
                .unwrap_or_else(|e| json!({"schema_version": 1, "available": false, "error": e.to_string()}).to_string());
            write_http_with_etag(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                None,
                head_only,
                body.as_bytes(),
            );
        }
        "/api/structure" => {
            let body = serde_json::to_string(&build_structure_payload(
                state.cfg.plan_path.as_deref(),
            ))
            .unwrap_or_else(|_| "{}".to_string());
            write_http_with_etag(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                None,
                head_only,
                body.as_bytes(),
            );
        }
        "/api/config" => {
            let (mut val, persisted) = load_config_value(&state.cfg);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("persisted".to_string(), json!(persisted));
            }
            let body = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
            write_http_with_etag(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                None,
                head_only,
                body.as_bytes(),
            );
        }
        "/api/a2ui/action" => write_http(
            &mut stream,
            "405 Method Not Allowed",
            "application/json; charset=utf-8",
            br#"{"error":"method not allowed"}"#,
        ),
        "/api/catalog" => write_http_with_etag(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            None,
            head_only,
            state.api_catalog.as_bytes(),
        ),
        "/api/graph" => {
            let (version, body) = build_graph_payload(state.cfg.graph_path.as_deref());
            if if_none_match.as_deref() == Some(version.as_str()) {
                write_http_with_etag(
                    &mut stream,
                    "304 Not Modified",
                    "application/json; charset=utf-8",
                    Some(&version),
                    true,
                    b"",
                );
            } else {
                write_http_with_etag(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    Some(&version),
                    head_only,
                    body.as_bytes(),
                );
            }
        }
        "/api/a2ui" => {
            let body = build_a2ui_payload(&state.cfg)
                .and_then(|v| Ok(serde_json::to_string(&v)?))
                .unwrap_or_else(|e| json!({"schema_version": "v0.9.1", "error": e.to_string()}).to_string());
            write_http_with_etag(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                None,
                head_only,
                body.as_bytes(),
            );
        }
        "/favicon.ico" => write_http(&mut stream, "204 No Content", "image/x-icon", b""),
        other => {
            let name = other.trim_start_matches('/');
            if let Some((_, ctype)) = ALLOWED_ASSETS.iter().find(|(n, _)| *n == name) {
                let file_path = state.cfg.assets_dir.join(name);
                match fs::read(&file_path) {
                    Ok(bytes) => write_http_with_etag(
                        &mut stream,
                        "200 OK",
                        ctype,
                        None,
                        head_only,
                        &bytes,
                    ),
                    Err(_) => write_http(
                        &mut stream,
                        "404 Not Found",
                        "text/plain; charset=utf-8",
                        b"asset missing",
                    ),
                }
            } else {
                write_http(
                    &mut stream,
                    "404 Not Found",
                    "application/json; charset=utf-8",
                    br#"{"error":"not found"}"#,
                );
            }
        }
    }
}

/// Bind and serve the real Nanolize stars-map viewer with attached A2UI dock until killed.
pub fn serve_sky(cfg: &SkyServerConfig) -> Result<()> {
    let state = Arc::new(build_state(cfg)?);
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&addr)
        .with_context(|| format!("failed to bind sky server at {addr}"))?;
    let local = listener.local_addr()?;
    println!("Sub-REx64 sky viewer listening at http://{local}/");
    let _ = std::io::stdout().flush();

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else {
            continue;
        };
        let state = Arc::clone(&state);
        thread::spawn(move || handle_request(stream, &state));
    }
    Ok(())
}

/// CLI entrypoint for `sub-nano-rust sky ...`.
pub fn run_sky_cli(args: &[String]) -> Result<String> {
    let mut cfg = SkyServerConfig::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                i += 1;
                cfg.host = args.get(i).context("--host requires a value")?.clone();
            }
            "--port" => {
                i += 1;
                cfg.port = args
                    .get(i)
                    .context("--port requires a value")?
                    .parse::<u16>()
                    .context("--port must be 0..=65535")?;
            }
            "--assets" => {
                i += 1;
                cfg.assets_dir = PathBuf::from(args.get(i).context("--assets requires a path")?);
            }
            "--title" => {
                i += 1;
                cfg.title = args.get(i).context("--title requires a value")?.clone();
                cfg.project = cfg.title.clone();
            }
            "--plan" => {
                i += 1;
                cfg.plan_path = Some(PathBuf::from(args.get(i).context("--plan requires a path")?));
            }
            "--state" => {
                i += 1;
                cfg.state_path = Some(PathBuf::from(args.get(i).context("--state requires a path")?));
            }
            "--config" => {
                i += 1;
                cfg.config_path = Some(PathBuf::from(
                    args.get(i).context("--config requires a path")?,
                ));
            }
            "--graph" => {
                i += 1;
                cfg.graph_path = Some(PathBuf::from(args.get(i).context("--graph requires a path")?));
            }
            "--gate" => {
                i += 1;
                cfg.gate_path = Some(PathBuf::from(args.get(i).context("--gate requires a path")?));
            }
            "--zword" => {
                i += 1;
                cfg.zword_path = Some(PathBuf::from(args.get(i).context("--zword requires a path")?));
            }
            "--cards" => {
                i += 1;
                cfg.cards_path = Some(PathBuf::from(args.get(i).context("--cards requires a path")?));
            }
            "--help" | "-h" => {
                return Ok(
                    "usage: sky [--host 127.0.0.1] [--port 8787] [--title NAME] [--plan plan.json] [--state state.json] [--config config.json] [--graph graph.json] [--gate result.json] [--zword summary.json] [--cards cards.jsonl] [--assets dir]"
                        .to_string(),
                );
            }
            other => return Err(anyhow!("unknown sky flag: {other}")),
        }
        i += 1;
    }
    serve_sky(&cfg)?;
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn builds_state_and_serves_routes_with_dock() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let cfg = SkyServerConfig {
            host: "127.0.0.1".into(),
            port: 0,
            assets_dir,
            title: "Sub-REx64 Test".into(),
            project: "Sub-REx64 Test".into(),
            plan_path: None,
            state_path: None,
            config_path: None,
            graph_path: None,
            gate_path: None,
            zword_path: None,
            cards_path: None,
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        assert!(state.index_html.contains("run-sky.js"));
        assert!(state.index_html.contains("rex-dock-btn"));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..3 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        for route in ["/", "/api/run", "/api/a2ui"] {
            let mut s = TcpStream::connect(addr).expect("connect");
            write!(s, "GET {route} HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
            let mut resp = String::new();
            s.read_to_string(&mut resp).expect("read");
            assert!(resp.starts_with("HTTP/1.1 200 OK"), "{route}: {resp}");
        }
        srv.join().expect("join");
    }

    #[test]
    fn serves_graph_with_etag_304_live_plan_and_autofa_errors() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let plan_path = tmp.join("plan.json");
        let graph_path = tmp.join("graph.json");
        let cards_path = tmp.join("cards.jsonl");
        fs::write(
            &plan_path,
            r#"{"name":"T","capabilities":[{"id":"a","label":"A","parent":null,"files":["a.rs"]}]}"#,
        )
        .expect("plan");
        fs::write(
            &graph_path,
            r#"{"available":true,"job_id":"j1","nodes":[{"id":"a","parent":null,"label":"A","in_scope":true}],"checks":[{"name":"c1","capabilities":["a"],"group":"retained","baseline":"passed","tests_total":2}],"rounds":[{"id":"r1","complete":true,"partial_rewrite":true,"status":"checks_passed","checks":{"c1":{"status":"passed"}}}]}"#,
        )
        .expect("graph");
        fs::write(
            &cards_path,
            r#"{"card_id":"panic-1","fault_kind":"HarnessFault","summary":"boom","evidence_lines":["line 1"]}"#,
        )
        .expect("cards");

        let cfg = SkyServerConfig {
            host: "127.0.0.1".into(),
            port: 0,
            assets_dir,
            title: "Test".into(),
            project: "Test".into(),
            plan_path: Some(plan_path),
            state_path: None,
            config_path: None,
            graph_path: Some(graph_path),
            gate_path: None,
            zword_path: None,
            cards_path: Some(cards_path),
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        // 1. /api/graph returns 200 + ETag + real version & nodes
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /api/graph HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        let body = resp.split("\r\n\r\n").nth(1).unwrap_or("");
        let gv: Value = serde_json::from_str(body).expect("graph json");
        let ver = gv["version"].as_str().expect("version");
        assert_eq!(gv["available"], true);
        assert_eq!(gv["nodes"].as_array().unwrap().len(), 1);
        assert!(resp.contains(&format!("ETag: \"{ver}\"")));

        // 2. If-None-Match returns 304 Not Modified
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(
            s,
            "GET /api/graph HTTP/1.1\r\nHost: localhost\r\nIf-None-Match: \"{ver}\"\r\n\r\n"
        )
        .expect("write");
        let mut resp304 = String::new();
        s.read_to_string(&mut resp304).expect("read");
        assert!(resp304.starts_with("HTTP/1.1 304 Not Modified"), "{resp304}");

        // 3. /api/plan returns phase "live" so client refreshes edits
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /api/plan HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp_plan = String::new();
        s.read_to_string(&mut resp_plan).expect("read");
        let pv: Value = serde_json::from_str(resp_plan.split("\r\n\r\n").nth(1).unwrap_or("")).expect("plan json");
        assert_eq!(pv["phase"], "live");

        // 4. /api/a2ui includes AutoFA card in recent_errors & surfaces
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /api/a2ui HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp_a2ui = String::new();
        s.read_to_string(&mut resp_a2ui).expect("read");
        let av: Value = serde_json::from_str(resp_a2ui.split("\r\n\r\n").nth(1).unwrap_or("")).expect("a2ui json");
        let errs = av["snapshot"]["recent_errors"].as_array().expect("recent_errors");
        assert_eq!(errs.len(), 1);
        assert!(errs[0].as_str().unwrap().contains("panic-1"));

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_traversal_asset_names() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let cfg = SkyServerConfig {
            assets_dir,
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_request(stream, &st);
            }
        });
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /../Cargo.toml HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read");
        assert!(resp.starts_with("HTTP/1.1 404 Not Found"), "{resp}");
        srv.join().expect("join");
    }

    #[test]
    fn serves_detail_assets_preserves_kept_and_matches_dock_schema() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-schema-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let plan_path = tmp.join("plan.json");
        let zword_path = tmp.join("zword.json");
        let gate_path = tmp.join("gate.json");
        let cards_path = tmp.join("cards.jsonl");

        fs::write(
            &plan_path,
            r#"{"name":"T","capabilities":[{"id":"keep_me","label":"Keep","parent":null,"files":["a.rs"],"kept":{"state":"whole","reason":"vendor"}}]}"#,
        )
        .expect("plan");
        fs::write(
            &zword_path,
            r#"{"binary_name":"sample.dll","summary":"1 export","exports":["sub_1000"],"decompile_snippet":"void sub_1000() {}","xrefs":["0x1000->0x2000"]}"#,
        )
        .expect("zword");
        fs::write(
            &gate_path,
            r#"{"functions":[{"name":"foo","winner":"rust","wall_ms":1.5}]}"#,
        )
        .expect("gate");
        fs::write(
            &cards_path,
            r#"{"card_id":"card-1","fault_kind":"HarnessFault","summary":"boom","evidence_lines":["ev line 1"]}"#,
        )
        .expect("cards");

        let cfg = SkyServerConfig {
            assets_dir,
            plan_path: Some(plan_path),
            zword_path: Some(zword_path),
            gate_path: Some(gate_path),
            cards_path: Some(cards_path),
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        // 1. /run-graph.js and /theme-fonts-LICENSE.txt return 200 OK
        for asset in ["/run-graph.js", "/theme-fonts-LICENSE.txt"] {
            let mut s = TcpStream::connect(addr).expect("connect");
            write!(s, "GET {asset} HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
            let mut resp = String::new();
            s.read_to_string(&mut resp).expect("read");
            assert!(resp.starts_with("HTTP/1.1 200 OK"), "{asset}: {resp}");
        }

        // 2. /api/plan preserves kept metadata
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /api/plan HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp_plan = String::new();
        s.read_to_string(&mut resp_plan).expect("read");
        let pv: Value = serde_json::from_str(resp_plan.split("\r\n\r\n").nth(1).unwrap_or(""))
            .expect("plan json");
        assert_eq!(pv["capabilities"][0]["kept"]["state"], "whole");
        assert_eq!(pv["capabilities"][0]["kept"]["reason"], "vendor");

        // 3. /api/a2ui surfaces match exact keys read by injected dock JS, and budget matches snapshot
        let mut s = TcpStream::connect(addr).expect("connect");
        write!(s, "GET /api/a2ui HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("write");
        let mut resp_a2ui = String::new();
        s.read_to_string(&mut resp_a2ui).expect("read");
        let av: Value = serde_json::from_str(resp_a2ui.split("\r\n\r\n").nth(1).unwrap_or(""))
            .expect("a2ui json");
        let limit_usd = av["snapshot"]["budget"]["limit_usd"].as_f64().expect("limit_usd");
        let surfaces = av["surfaces"].as_array().expect("surfaces");

        let find_dm = |id: &str| -> &Value {
            &surfaces
                .iter()
                .find(|sf| sf["surfaceId"] == id)
                .unwrap_or_else(|| panic!("missing surface {id}"))["dataModel"]
        };

        let cfg_dm = find_dm("rex64-config");
        assert!(cfg_dm["config"].is_object());
        for key in ["max_llm", "max_scan", "max_build", "max_review", "budget_usd", "profile"] {
            assert!(cfg_dm["config"].get(key).is_some(), "missing config.{key}");
        }
        assert_eq!(cfg_dm["config"]["budget_usd"], format!("{limit_usd:.2}"));

        let z_dm = find_dm("zword-target");
        for key in ["title", "summary", "exports", "decompile", "xrefs"] {
            assert!(z_dm.get(key).and_then(Value::as_str).is_some(), "zword.{key} must be string");
        }

        let pe_dm = find_dm("pe-gate-live");
        assert!(pe_dm["title"].is_string());
        assert!(pe_dm["counts"].is_object());
        let pe_row = pe_dm["rows"].as_object().expect("rows object").values().next().expect("row");
        for key in ["name", "winner", "metrics"] {
            assert!(pe_row.get(key).is_some(), "missing rows.*.{key}");
        }

        let card_dm = find_dm("autofa-card-0");
        for key in ["card_id", "fault_kind", "summary"] {
            assert!(card_dm.get(key).and_then(Value::as_str).is_some(), "card.{key} must be string");
        }
        assert!(card_dm["evidence"].is_object());

        for needle in [
            "dm.config",
            "c.max_llm",
            "c.max_scan",
            "c.max_build",
            "c.max_review",
            "c.budget_usd",
            "c.profile",
            "dm.title",
            "dm.summary",
            "dm.exports",
            "dm.decompile",
            "dm.xrefs",
            "dm.counts",
            "dm.rows",
            "r.name",
            "r.winner",
            "r.metrics",
            "dm.card_id",
            "dm.fault_kind",
            "dm.evidence",
        ] {
            assert!(state.index_html.contains(needle), "dock JS missing {needle}");
        }
        for stale in [
            "dm.max_llm",
            "dm.binary_name",
            "dm.decompile_snippet",
            "dm.functions",
            "dm.evidence_lines",
        ] {
            assert!(!state.index_html.contains(stale), "dock JS still uses stale {stale}");
        }

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    fn send_http(addr: std::net::SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).expect("connect");
        s.write_all(req.as_bytes()).expect("write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read");
        resp
    }

    fn resp_json(resp: &str) -> Value {
        let body = resp.split("\r\n\r\n").nth(1).unwrap_or("");
        serde_json::from_str(body).unwrap_or_else(|e| panic!("invalid JSON ({e}): {resp}"))
    }

    #[test]
    fn post_a2ui_action_apply_config_persists_atomically() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-cfg-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let config_path = tmp.join("config.json");

        let cfg = SkyServerConfig {
            assets_dir,
            config_path: Some(config_path.clone()),
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        // 1. Valid apply_config envelope persists to disk
        let action_body = json!({
            "version": "v0.9.1",
            "action": {
                "name": "apply_config",
                "surfaceId": "rex64-config",
                "sourceComponentId": "submit_btn",
                "timestamp": "2026-12-19T03:00:00Z",
                "context": {
                    "max_llm": "8",
                    "max_scan": "12",
                    "max_build": "3",
                    "max_review": "5",
                    "budget_usd": "42.50",
                    "profile": ["thorough"],
                    "require_approval": false
                }
            }
        })
        .to_string();
        let post_resp = send_http(
            addr,
            &format!(
                "POST /api/a2ui/action HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{action_body}",
                action_body.len()
            ),
        );
        assert!(post_resp.starts_with("HTTP/1.1 200 OK"), "{post_resp}");
        let post_json = resp_json(&post_resp);
        assert_eq!(post_json["ok"], true);
        assert!(config_path.is_file());

        // 2. GET /api/config reflects saved values
        let cfg_resp = send_http(addr, "GET /api/config HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(cfg_resp.starts_with("HTTP/1.1 200 OK"), "{cfg_resp}");
        let cfg_json = resp_json(&cfg_resp);
        assert_eq!(cfg_json["persisted"], true);
        assert_eq!(cfg_json["max_llm"], 8);
        assert_eq!(cfg_json["max_scan"], 12);
        assert_eq!(cfg_json["max_build"], 3);
        assert_eq!(cfg_json["max_review"], 5);
        assert_eq!(cfg_json["budget_usd"], 42.5);
        assert_eq!(cfg_json["profile"], "thorough");
        assert_eq!(cfg_json["require_approval"], false);

        // 3. GET /api/a2ui reflects saved values in snapshot and surface
        let a2ui_resp = send_http(addr, "GET /api/a2ui HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(a2ui_resp.starts_with("HTTP/1.1 200 OK"), "{a2ui_resp}");
        let a2ui_json = resp_json(&a2ui_resp);
        assert_eq!(a2ui_json["snapshot"]["budget"]["limit_usd"], 42.5);
        let cfg_dm = &a2ui_json["surfaces"]
            .as_array()
            .expect("surfaces")
            .iter()
            .find(|sf| sf["surfaceId"] == "rex64-config")
            .expect("rex64-config")["dataModel"]["config"];
        assert_eq!(cfg_dm["max_llm"], "8");
        assert_eq!(cfg_dm["budget_usd"], "42.50");
        assert_eq!(cfg_dm["profile"], json!(["thorough"]));
        assert_eq!(cfg_dm["require_approval"], false);

        // 4. Invalid JSON returns 400 Bad Request
        let bad_body = "{not-json";
        let bad_resp = send_http(
            addr,
            &format!(
                "POST /api/a2ui/action HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{bad_body}",
                bad_body.len()
            ),
        );
        assert!(bad_resp.starts_with("HTTP/1.1 400 Bad Request"), "{bad_resp}");

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn post_job_pause_resume_cancel_updates_state_file() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-job-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let state_path = tmp.join("state.json");
        let config_path = tmp.join("config.json");
        fs::write(
            &state_path,
            serde_json::to_string_pretty(&json!({
                "schema_version": 1,
                "run_id": "run-1",
                "job": {
                    "job_id": "job-42",
                    "status": "running",
                    "phase": "rewrite",
                    "pause": null,
                    "events": []
                },
                "model": {
                    "states": ["done", "running"],
                    "current": 1,
                    "paused": false,
                    "terminal": false
                }
            }))
            .unwrap(),
        )
        .expect("state");

        let cfg = SkyServerConfig {
            assets_dir,
            state_path: Some(state_path.clone()),
            config_path: None, // verifies default sibling config.json resolution
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        // 1. Pause
        let r_pause = send_http(
            addr,
            "POST /api/jobs/job-42/pause HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(r_pause.starts_with("HTTP/1.1 200 OK"), "{r_pause}");
        let disk: Value = serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(disk["job"]["status"], "paused");
        assert_eq!(disk["model"]["paused"], true);
        assert_eq!(disk["job"]["events"].as_array().unwrap().len(), 1);
        let cfg_disk: Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(cfg_disk["control"]["paused"], true);
        assert_eq!(cfg_disk["control"]["cancelled"], false);

        // 2. Resume
        let r_resume = send_http(
            addr,
            "POST /api/jobs/job-42/resume HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(r_resume.starts_with("HTTP/1.1 200 OK"), "{r_resume}");
        let disk: Value = serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(disk["job"]["status"], "running");
        assert_eq!(disk["model"]["paused"], false);
        assert_eq!(disk["job"]["events"].as_array().unwrap().len(), 2);

        // 3. Cancel
        let r_cancel = send_http(
            addr,
            "POST /api/jobs/job-42/cancel HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(r_cancel.starts_with("HTTP/1.1 200 OK"), "{r_cancel}");
        let disk: Value = serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(disk["job"]["status"], "cancelled");
        assert_eq!(disk["model"]["terminal"], true);
        assert_eq!(disk["job"]["events"].as_array().unwrap().len(), 3);
        let cfg_disk: Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(cfg_disk["control"]["paused"], false);
        assert_eq!(cfg_disk["control"]["cancelled"], true);

        // 4. Unknown job ID returns 404
        let r_missing = send_http(
            addr,
            "POST /api/jobs/no-such-job/pause HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(
            r_missing.starts_with("HTTP/1.1 404 Not Found"),
            "{r_missing}"
        );

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn post_rejects_foreign_origin_and_oversized_body() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let cfg = SkyServerConfig {
            assets_dir,
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            for _ in 0..3 {
                if let Ok((stream, _)) = listener.accept() {
                    handle_request(stream, &st);
                }
            }
        });

        // 1. Foreign origin -> 403 Forbidden
        let r_origin = send_http(
            addr,
            "POST /api/a2ui/action HTTP/1.1\r\nHost: localhost\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(r_origin.starts_with("HTTP/1.1 403 Forbidden"), "{r_origin}");

        // 2. Oversized Content-Length -> 413 Payload Too Large (header only, no allocation)
        let r_big = send_http(
            addr,
            &format!(
                "POST /api/a2ui/action HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
                MAX_POST_BODY_BYTES + 1
            ),
        );
        assert!(
            r_big.starts_with("HTTP/1.1 413 Payload Too Large"),
            "{r_big}"
        );

        // 3. Loopback origin is accepted past origin check (hits JSON validator -> 400)
        let r_ok_origin = send_http(
            addr,
            "POST /api/a2ui/action HTTP/1.1\r\nHost: localhost\r\nOrigin: http://127.0.0.1:8787\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(
            r_ok_origin.starts_with("HTTP/1.1 400 Bad Request"),
            "{r_ok_origin}"
        );

        srv.join().expect("join");
    }

    #[test]
    fn get_api_structure_returns_plan_relations() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-struct-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let plan_path = tmp.join("plan.json");
        fs::write(
            &plan_path,
            serde_json::to_string(&json!({
                "name": "StructTest",
                "capabilities": [
                    {"id": "cap_a", "label": "A", "parent": null, "files": ["a.rs"]},
                    {"id": "cap_b", "label": "B", "parent": null, "files": ["b.rs"]}
                ],
                "understanding": {
                    "relations": [
                        {"source": "cap_a", "target": "cap_b", "kind": "calls"}
                    ]
                }
            }))
            .unwrap(),
        )
        .expect("plan");

        let cfg = SkyServerConfig {
            assets_dir,
            plan_path: Some(plan_path),
            ..SkyServerConfig::default()
        };
        let state = Arc::new(build_state(&cfg).expect("build_state"));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let st = Arc::clone(&state);
        let srv = thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_request(stream, &st);
            }
        });

        let resp = send_http(addr, "GET /api/structure HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        let v = resp_json(&resp);
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["available"], true);
        assert_eq!(v["capabilities"].as_array().unwrap().len(), 2);
        assert_eq!(v["relations"].as_array().unwrap().len(), 1);
        assert_eq!(v["relations"][0]["source"], "cap_a");
        assert_eq!(v["relations"][0]["target"], "cap_b");

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zword_loader_accepts_raw_decompile_result() {
        let raw_dec = json!({
            "target_path": r"C:\bins\fixture.dll",
            "target_sha256": "deadbeef",
            "binary_id": "bin-1",
            "query": "sub_140001000",
            "status": "ok",
            "analysis_status": "done",
            "address": "0x140001000",
            "function_name": "calc_hash",
            "artifact_id": "art-1",
            "graph_artifact_id": null,
            "ir_status": "ok",
            "ssa_status": "ok",
            "decompile_status": "ok",
            "line_count": 2,
            "lines": [
                {
                    "text": "int calc_hash(int x) {",
                    "source": {"address": "0x140001000", "bytes": "55", "size": 1},
                    "control_address": "0x140001010",
                    "control_source": null
                },
                {
                    "text": "  return x ^ 0x5a; }",
                    "source": {"address": "0x140001004", "bytes": "345a", "size": 2},
                    "control_address": null,
                    "control_source": null
                }
            ],
            "pseudocode": "int calc_hash(int x) {\n  return x ^ 0x5a;\n}",
            "raw": {}
        });
        let parsed = parse_zword_value(&raw_dec);
        assert_eq!(parsed.binary_name, "fixture.dll");
        assert!(parsed.summary.contains("calc_hash"));
        assert!(parsed.summary.contains("0x140001000"));
        assert_eq!(parsed.exports, vec!["calc_hash"]);
        assert!(parsed.decompile_snippet.contains("return x ^ 0x5a;"));
        assert!(parsed.xrefs.iter().any(|x| x.contains("0x140001010")));
        assert!(parsed.xrefs.iter().any(|x| x == "0x140001000"));
    }
}
