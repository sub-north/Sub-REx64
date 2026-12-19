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
use std::collections::{BTreeMap, BTreeSet};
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

fn read_graph_json(graph_path: Option<&Path>) -> Option<Value> {
    let path = graph_path?;
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn is_truthy_json(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn combine_check_states(states: &[&str]) -> &'static str {
    if states.contains(&"failed") {
        "failed"
    } else if states.contains(&"pending") {
        "pending"
    } else if states.contains(&"partial")
        || (states.contains(&"passed") && states.contains(&"untested"))
    {
        "partial"
    } else if states.contains(&"passed") {
        "passed"
    } else {
        "untested"
    }
}

fn baseline_check_state(check: &Value) -> &'static str {
    if check.get("group").and_then(Value::as_str) == Some("retired") {
        return "retired";
    }
    match check.get("baseline").and_then(Value::as_str) {
        Some("passed") => "passed",
        Some("failed") => "failed",
        Some("unstable") | Some("not_run") => "untested",
        _ => "pending",
    }
}

fn round_has_results(round: &Value) -> bool {
    round
        .get("checks")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
}

fn round_check_state(check: &Value, round: &Value, has_results: bool) -> &'static str {
    if check.get("group").and_then(Value::as_str) == Some("retired") {
        return "retired";
    }
    let name = check.get("name").and_then(Value::as_str).unwrap_or("");
    let status = round
        .get("checks")
        .and_then(|c| c.get(name))
        .and_then(|c| c.get("status"))
        .and_then(Value::as_str);
    match status {
        Some("passed") => "passed",
        Some("failed") => "failed",
        Some("untested") => "untested",
        _ if has_results => "untested",
        _ => "pending",
    }
}

fn proven_state<'a>(state: &'a str, round: Option<&Value>) -> &'a str {
    if state == "passed"
        && let Some(st) = round.and_then(|r| r.get("status")).and_then(Value::as_str)
        && st != "checks_passed"
        && st != "regressed"
    {
        "partial"
    } else {
        state
    }
}

fn milestone_reached(view: Option<&Value>, id: &str) -> bool {
    let Some(v) = view else {
        return false;
    };
    if let Some(found) = v
        .get("flow")
        .and_then(|f| f.get("milestones"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        })
    {
        return found.get("reached").and_then(Value::as_bool) == Some(true);
    }
    let job = v.get("job").filter(|j| j.is_object());
    let progress = v.get("progress");
    let ledger = progress.and_then(|p| p.get("ledger"));
    match id {
        "accepted" => {
            ledger
                .and_then(|l| l.get("candidates"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|c| c.get("accepted").and_then(Value::as_bool) == Some(true))
                })
                || progress
                    .and_then(|p| p.get("counters"))
                    .and_then(|c| c.get("accepted_attempt"))
                    .is_some_and(|a| !a.is_null())
                || progress
                    .and_then(|p| p.get("attempts"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|a| {
                            a.get("decision")
                                .and_then(|d| d.get("behavior_accepted"))
                                .and_then(Value::as_bool)
                                == Some(true)
                        })
                    })
        }
        "candidate" => {
            ledger
                .and_then(|l| l.get("candidates"))
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
                || progress
                    .and_then(|p| p.get("attempts"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|a| a.get("head").is_some_and(|h| !h.is_null()))
                    })
        }
        "delivered" => job
            .and_then(|j| j.get("status"))
            .and_then(Value::as_str)
            .is_some_and(|s| {
                matches!(
                    s,
                    "succeeded" | "completed_with_gaps" | "delivered_with_failures"
                )
            }),
        _ => false,
    }
}

fn compute_written_leaves(
    view: Option<&Value>,
    leaves: &[String],
    full_round: Option<&Value>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Some(v) = view else {
        return found;
    };
    if v.get("job").is_none_or(|j| !j.is_object()) || leaves.is_empty() {
        return found;
    }
    let ledger = v.get("progress").and_then(|p| p.get("ledger"));
    let delivered = milestone_reached(view, "delivered");
    let accepted = milestone_reached(view, "accepted");
    let full_non_partial = full_round.is_some_and(|r| {
        r.get("partial_rewrite").and_then(Value::as_bool) != Some(true)
    });
    let layers = ledger
        .and_then(|l| l.get("layers"))
        .and_then(Value::as_array);
    let implemented = if delivered || accepted || full_non_partial {
        true
    } else if let Some(arr) = layers.filter(|a| !a.is_empty()) {
        arr.iter()
            .filter(|item| item.is_object())
            .all(|item| item.get("state").and_then(Value::as_str) == Some("done"))
    } else {
        milestone_reached(view, "candidate")
    };
    if implemented {
        found.extend(leaves.iter().cloned());
        return found;
    }

    let leaf_set: BTreeSet<&str> = leaves.iter().map(String::as_str).collect();
    let mut scopes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let add_ids = |found: &mut BTreeSet<String>, ids: Option<&Value>| {
        if let Some(arr) = ids.and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.as_str()
                    && leaf_set.contains(id)
                {
                    found.insert(id.to_string());
                }
            }
        }
    };
    let note_scope =
        |scopes: &mut BTreeMap<String, BTreeSet<String>>, scope: Option<&str>, ids: Option<&Value>| {
            let Some(sc) = scope.filter(|s| !s.is_empty()) else {
                return;
            };
            if let Some(arr) = ids.and_then(Value::as_array) {
                let entry = scopes.entry(sc.to_string()).or_default();
                for item in arr {
                    if let Some(id) = item.as_str() {
                        entry.insert(id.to_string());
                    }
                }
            }
        };

    for list_val in [
        v.get("flow").and_then(|f| f.get("steps")),
        v.get("draft").and_then(|d| d.get("steps")),
    ] {
        if let Some(steps) = list_val.and_then(Value::as_array) {
            for step in steps {
                let detail = step.get("detail");
                note_scope(
                    &mut scopes,
                    detail.and_then(|d| d.get("scope")).and_then(Value::as_str),
                    detail.and_then(|d| d.get("writes")),
                );
                if let Some(authors) = detail
                    .and_then(|d| d.get("authors"))
                    .and_then(Value::as_array)
                {
                    for author in authors {
                        note_scope(
                            &mut scopes,
                            author.get("scope").and_then(Value::as_str),
                            author.get("capabilities"),
                        );
                    }
                }
            }
        }
    }

    if let Some(groups) = ledger
        .and_then(|l| l.get("groups"))
        .and_then(Value::as_array)
    {
        for group in groups {
            if let Some(reqs) = group.get("requests").and_then(Value::as_array) {
                for req in reqs {
                    note_scope(
                        &mut scopes,
                        req.get("scope").and_then(Value::as_str),
                        req.get("capabilities"),
                    );
                    if req.get("state").and_then(Value::as_str) == Some("ended")
                        && req.get("status").and_then(Value::as_str) == Some("completed")
                        && req.get("role").and_then(Value::as_str) != Some("reviewer")
                    {
                        add_ids(&mut found, req.get("capabilities"));
                    }
                }
            }
        }
    }

    let mut mine: BTreeMap<&str, &Value> = BTreeMap::new();
    if let Some(steps) = v
        .get("flow")
        .and_then(|f| f.get("steps"))
        .and_then(Value::as_array)
    {
        for step in steps {
            if step.get("kind").and_then(Value::as_str) == Some("tool")
                && let Some(id) = step.get("id").and_then(Value::as_str)
            {
                mine.insert(id, step);
            }
        }
    }
    let open_ops: BTreeSet<&str> = ledger
        .and_then(|l| l.get("operations"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|op| op.get("id").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if let Some(writes) = ledger
        .and_then(|l| l.get("writes"))
        .and_then(Value::as_object)
    {
        for (id, ids) in writes {
            let include = match mine.get(id.as_str()) {
                Some(step) => {
                    step.get("state").and_then(Value::as_str) == Some("done")
                        && step.get("outcome").and_then(Value::as_str) == Some("completed")
                        && step
                            .get("detail")
                            .and_then(|d| d.get("role"))
                            .and_then(Value::as_str)
                            != Some("reviewer")
                }
                None => !open_ops.contains(id.as_str()),
            };
            if include {
                add_ids(&mut found, Some(ids));
            }
        }
    }
    if let Some(arr) = layers {
        for layer in arr {
            if layer.get("state").and_then(Value::as_str) == Some("done")
                && let Some(layer_scopes) = layer.get("scopes").and_then(Value::as_array)
            {
                for sc in layer_scopes {
                    if let Some(sc_name) = sc.as_str()
                        && let Some(ids) = scopes.get(sc_name)
                    {
                        for id in ids {
                            if leaf_set.contains(id.as_str()) {
                                found.insert(id.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    let draft_status = v
        .get("draft")
        .and_then(|d| d.get("status"))
        .and_then(Value::as_str);
    if !matches!(draft_status, Some("failed") | Some("cancelled"))
        && let Some(steps) = v
            .get("draft")
            .and_then(|d| d.get("steps"))
            .and_then(Value::as_array)
    {
        for step in steps {
            if step
                .get("detail")
                .and_then(|d| d.get("role"))
                .and_then(Value::as_str)
                == Some("reviewer")
            {
                continue;
            }
            if let Some(authors) = step
                .get("detail")
                .and_then(|d| d.get("authors"))
                .and_then(Value::as_array)
            {
                for author in authors {
                    if author.get("state").and_then(Value::as_str) == Some("ended")
                        && author.get("status").and_then(Value::as_str) == Some("completed")
                    {
                        add_ids(&mut found, author.get("capabilities"));
                    }
                }
            }
            if step.get("kind").and_then(Value::as_str) == Some("tool")
                && step.get("state").and_then(Value::as_str) == Some("done")
                && step.get("outcome").and_then(Value::as_str) == Some("completed")
            {
                add_ids(&mut found, step.get("detail").and_then(|d| d.get("writes")));
            }
        }
    }
    found
}

/// Computes exact mutually exclusive leaf target counts matching `run-progress.js` `states()`.
/// Guarantee: `verified + rewritten + decompiled + pending + failed == total_targets`.
/// Harness (`kept.state == "whole"`) leaves are counted separately and excluded from `%`.
fn compute_telemetry_counts(graph: Option<&Value>, live: Option<&Value>) -> Value {
    let Some(g) = graph else {
        return json!({
            "total_targets": 0,
            "verified": 0,
            "rewritten": 0,
            "decompiled": 0,
            "pending": 0,
            "failed": 0,
            "harness": 0,
            "pct_verified": 0,
            "pct_mapped": 0
        });
    };

    let mut nodes: BTreeMap<String, &Value> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    if let Some(arr) = g.get("nodes").and_then(Value::as_array) {
        for node in arr {
            if let Some(id) = node.get("id").and_then(Value::as_str)
                && !nodes.contains_key(id)
            {
                nodes.insert(id.to_string(), node);
                order.push(id.to_string());
            }
        }
    }
    if nodes.is_empty() {
        return json!({
            "total_targets": 0,
            "verified": 0,
            "rewritten": 0,
            "decompiled": 0,
            "pending": 0,
            "failed": 0,
            "harness": 0,
            "pct_verified": 0,
            "pct_mapped": 0
        });
    }

    let mut children: BTreeMap<String, Vec<String>> =
        order.iter().map(|id| (id.clone(), Vec::new())).collect();
    let mut roots: Vec<String> = Vec::new();
    for id in &order {
        let node = nodes[id];
        let parent = node
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| *p != id.as_str() && nodes.contains_key(*p));
        match parent {
            Some(p) => {
                if let Some(list) = children.get_mut(p) {
                    list.push(id.clone());
                }
            }
            None => roots.push(id.clone()),
        }
    }

    // Break parent cycles exactly like run-progress.js.
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let walk = |reached: &mut BTreeSet<String>,
                children: &BTreeMap<String, Vec<String>>,
                start: &str| {
        let mut stack = vec![start.to_string()];
        while let Some(cur) = stack.pop() {
            if !reached.insert(cur.clone()) {
                continue;
            }
            if let Some(kids) = children.get(&cur) {
                for kid in kids {
                    stack.push(kid.clone());
                }
            }
        }
    };
    for root in roots.clone() {
        walk(&mut reached, &children, &root);
    }
    for id in &order {
        if reached.contains(id) {
            continue;
        }
        if let Some(p) = nodes[id].get("parent").and_then(Value::as_str)
            && let Some(siblings) = children.get_mut(p)
        {
            siblings.retain(|s| s != id);
        }
        roots.push(id.clone());
        walk(&mut reached, &children, id);
    }

    let in_scope = |id: &str| {
        nodes
            .get(id)
            .and_then(|n| n.get("in_scope"))
            .and_then(Value::as_bool)
            != Some(false)
    };
    let leaves: Vec<String> = order
        .iter()
        .filter(|id| {
            in_scope(id)
                && !children
                    .get(*id)
                    .is_some_and(|kids| kids.iter().any(|k| in_scope(k)))
        })
        .cloned()
        .collect();

    let raw_checks: Vec<&Value> = g
        .get("checks")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|c| c.is_object()).collect())
        .unwrap_or_default();
    let mut adapters: BTreeMap<String, String> = BTreeMap::new();
    for check in &raw_checks {
        if check.get("group").and_then(Value::as_str) != Some("retired")
            && let Some(adapts) = check.get("adapts").and_then(Value::as_str)
            && let Some(name) = check.get("name").and_then(Value::as_str)
        {
            adapters.insert(adapts.to_string(), name.to_string());
        }
    }
    let mut assigned: BTreeMap<String, Vec<&Value>> =
        order.iter().map(|id| (id.clone(), Vec::new())).collect();
    for check in &raw_checks {
        let named: Vec<&str> = check
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if named.is_empty() {
            for root in &roots {
                if let Some(bucket) = assigned.get_mut(root) {
                    bucket.push(*check);
                }
            }
        } else {
            for id in named {
                if let Some(bucket) = assigned.get_mut(id) {
                    bucket.push(*check);
                }
            }
        }
    }

    let full_round = g
        .get("rounds")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .filter(|r| {
                    r.is_object()
                        && round_has_results(r)
                        && r.get("complete").and_then(Value::as_bool) != Some(false)
                })
                .last()
        });
    let written = compute_written_leaves(live, &leaves, full_round);

    let mut verified: u64 = 0;
    let mut rewritten: u64 = 0;
    let mut decompiled: u64 = 0;
    let mut pending: u64 = 0;
    let mut failed: u64 = 0;
    let mut harness: u64 = 0;

    for id in &leaves {
        let node = nodes[id];
        let kept_whole = node
            .get("kept")
            .and_then(|k| k.get("state"))
            .and_then(Value::as_str)
            == Some("whole");
        if kept_whole {
            harness += 1;
            continue;
        }

        let live_checks: Vec<&Value> = assigned
            .get(id)
            .map(|list| {
                list.iter()
                    .copied()
                    .filter(|c| {
                        let grp = c.get("group").and_then(Value::as_str);
                        let name = c.get("name").and_then(Value::as_str).unwrap_or("");
                        let replaced = grp == Some("needs_adaptation") && adapters.contains_key(name);
                        grp != Some("retired") && !replaced
                    })
                    .collect()
            })
            .unwrap_or_default();

        let base_states: Vec<&str> = live_checks.iter().map(|c| baseline_check_state(c)).collect();
        let assignment_status = if base_states.is_empty() {
            "untested"
        } else {
            combine_check_states(&base_states)
        };
        let marked = is_truthy_json(node.get("leaf_test"))
            || node.get("uncovered").and_then(Value::as_bool) == Some(true);
        let seen_base: Vec<&str> = base_states
            .iter()
            .copied()
            .filter(|s| *s != "pending")
            .collect();
        let ready = !marked && !seen_base.is_empty() && combine_check_states(&seen_base) == "passed";
        let has_write = written.contains(id);

        if has_write && let Some(round) = full_round {
            let verdict = round
                .get("capabilities")
                .and_then(Value::as_object)
                .and_then(|caps| caps.get(id))
                .and_then(Value::as_str);
            let r_states: Vec<&str> = live_checks
                .iter()
                .map(|c| round_check_state(c, round, true))
                .collect();
            let raw_passed = r_states.iter().filter(|s| **s == "passed").count();
            let raw_failed = r_states.iter().filter(|s| **s == "failed").count();
            let nr_status = if r_states.is_empty() {
                "untested"
            } else {
                proven_state(combine_check_states(&r_states), Some(round))
            };
            match verdict {
                Some("failed") | Some("regressed") => failed += 1,
                Some("passed") if !marked && raw_passed > 0 && raw_failed == 0 => verified += 1,
                Some(_) => rewritten += 1,
                None => match nr_status {
                    "failed" => failed += 1,
                    "passed" if !marked => verified += 1,
                    _ => rewritten += 1,
                },
            }
        } else if has_write {
            rewritten += 1;
        } else if full_round
            .is_some_and(|r| r.get("partial_rewrite").and_then(Value::as_bool) == Some(true))
            && assignment_status == "failed"
        {
            failed += 1;
        } else if ready {
            decompiled += 1;
        } else {
            pending += 1;
        }
    }

    let total_targets = verified + rewritten + decompiled + pending + failed;
    let pct_verified = if total_targets > 0 {
        ((verified as f64 / total_targets as f64) * 100.0).round() as u64
    } else {
        0
    };
    let pct_mapped = if total_targets > 0 {
        (((verified + rewritten + decompiled) as f64 / total_targets as f64) * 100.0).round() as u64
    } else {
        0
    };

    json!({
        "total_targets": total_targets,
        "verified": verified,
        "rewritten": rewritten,
        "decompiled": decompiled,
        "pending": pending,
        "failed": failed,
        "harness": harness,
        "pct_verified": pct_verified,
        "pct_mapped": pct_mapped
    })
}

fn build_telemetry_stages(cfg: &SkyServerConfig, live: Option<&Value>) -> Value {
    let defs: &[(&str, &str)] = &[
        ("discover", "1 Map"),
        ("scope", "2 Target"),
        ("freeze", "3 Decompile"),
        ("rewrite", "4 Rewrite"),
        ("verify", "5 Verify"),
        ("deliver", "6 Deliver"),
    ];
    let has_plan = cfg.plan_path.as_ref().is_some_and(|p| p.is_file());
    let model_states = live
        .and_then(|v| v.get("model"))
        .and_then(|m| m.get("states"))
        .and_then(Value::as_array);
    let stages_obj = live
        .and_then(|v| v.get("stages"))
        .and_then(Value::as_object);
    let is_paused = live
        .and_then(|v| v.get("model"))
        .and_then(|m| m.get("paused"))
        .and_then(Value::as_bool)
        == Some(true)
        || live
            .and_then(|v| v.get("job"))
            .and_then(|j| j.get("status"))
            .and_then(Value::as_str)
            == Some("paused");

    let items: Vec<Value> = defs
        .iter()
        .enumerate()
        .map(|(idx, (id, label))| {
            let mut st = stages_obj
                .and_then(|m| m.get(*id))
                .and_then(|s| s.get("status"))
                .and_then(Value::as_str)
                .or_else(|| {
                    model_states
                        .and_then(|arr| arr.get(idx))
                        .and_then(Value::as_str)
                })
                .unwrap_or_else(|| {
                    if live.is_none() && idx == 0 && has_plan {
                        "done"
                    } else {
                        "pending"
                    }
                })
                .to_string();
            if is_paused && (st == "running" || st == "active") {
                st = "paused".to_string();
            }
            json!({
                "id": id,
                "label": label,
                "state": st
            })
        })
        .collect();
    Value::Array(items)
}

fn build_telemetry_payload(cfg: &SkyServerConfig) -> Value {
    let pc = PcStats::detect_local(&cfg.host);
    let pc_val = serde_json::to_value(&pc).unwrap_or_else(|_| json!({}));
    let live = read_live_state(cfg.state_path.as_deref());
    let graph = read_graph_json(cfg.graph_path.as_deref());

    let job_id = live
        .as_ref()
        .and_then(|v| v.get("job"))
        .and_then(|j| j.get("job_id").or_else(|| j.get("id")))
        .and_then(Value::as_str)
        .map(str::to_string);
    let job_status = live
        .as_ref()
        .and_then(|v| v.get("job"))
        .and_then(|j| j.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("idle")
        .to_string();
    let source = if live.is_some() {
        "state_file"
    } else {
        "idle_no_worker"
    };

    let counts = compute_telemetry_counts(graph.as_ref(), live.as_ref());
    let worker_slots = live
        .as_ref()
        .and_then(|v| v.get("worker_slots"))
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let scaler = live
        .as_ref()
        .and_then(|v| v.get("scaler"))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null);

    let activity = if let Some(act) = live
        .as_ref()
        .and_then(|v| v.get("activity"))
        .filter(|v| v.is_object())
    {
        act.clone()
    } else {
        let active_slots = worker_slots
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter(|s| {
                        matches!(
                            s.get("state").and_then(Value::as_str),
                            Some("running") | Some("active")
                        )
                    })
                    .count() as u64
            })
            .unwrap_or(0);
        let c_verified = counts.get("verified").and_then(Value::as_u64).unwrap_or(0);
        let c_failed = counts.get("failed").and_then(Value::as_u64).unwrap_or(0);
        let c_pending = counts.get("pending").and_then(Value::as_u64).unwrap_or(0);
        let c_decomp = counts.get("decompiled").and_then(Value::as_u64).unwrap_or(0);
        let c_rewr = counts.get("rewritten").and_then(Value::as_u64).unwrap_or(0);
        let is_live_job = matches!(job_status.as_str(), "running" | "queued" | "paused");
        let queued = if is_live_job {
            c_pending + c_decomp + c_rewr
        } else {
            0
        };
        json!({
            "queued": queued,
            "active": active_slots,
            "done": c_verified,
            "failed": c_failed,
            "rate_per_min": Value::Null,
            "eta_s": Value::Null
        })
    };

    let stages = build_telemetry_stages(cfg, live.as_ref());

    json!({
        "schema_version": 1,
        "pc": pc_val,
        "job_status": job_status,
        "job_id": job_id,
        "source": source,
        "worker_slots": worker_slots,
        "activity": activity,
        "scaler": scaler,
        "stages": stages,
        "counts": counts
    })
}

fn handle_loop_start(cfg: &SkyServerConfig, body: &[u8]) -> (&'static str, String) {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "invalid JSON body"}).to_string(),
        );
    };
    let Some(obj) = req.as_object() else {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "request body must be a JSON object"}).to_string(),
        );
    };

    let binary = obj
        .get("binary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if binary.is_empty() || binary.starts_with('-') {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "binary path is required and cannot start with '-'"}).to_string(),
        );
    }
    if !Path::new(binary).is_file() {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": format!("binary file not found: {binary}")}).to_string(),
        );
    }

    let targets: Vec<String> = match obj.get("targets") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if targets.is_empty() {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "at least one target function or address is required"}).to_string(),
        );
    }
    if let Some(bad) = targets.iter().find(|t| t.starts_with('-')) {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": format!("target cannot start with '-': {bad}")}).to_string(),
        );
    }

    let out_dir_path = match obj.get("out_dir").and_then(Value::as_str).map(str::trim) {
        Some(s) if !s.is_empty() => {
            if s.starts_with('-') {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "out_dir cannot start with '-'"}).to_string(),
                );
            }
            PathBuf::from(s)
        }
        _ => cfg
            .state_path
            .as_ref()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("live-run")
            }),
    };
    let out_dir_str = out_dir_path.to_string_lossy().to_string();

    let max_scan: Option<usize> = match obj.get("max_scan").or_else(|| obj.get("max_workers")) {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if (1..=64).contains(&v) => Some(v as usize),
            _ => {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "max_scan must be an integer between 1 and 64"}).to_string(),
                );
            }
        },
        _ => {
            return (
                "400 Bad Request",
                json!({"ok": false, "error": "max_scan must be an integer between 1 and 64"}).to_string(),
            );
        }
    };

    let budget_usd: Option<f64> = match obj.get("budget_usd") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_f64() {
            Some(v) if v.is_finite() && v >= 0.0 => Some((v * 100.0).round() / 100.0),
            _ => {
                return (
                    "400 Bad Request",
                    json!({"ok": false, "error": "budget_usd must be a finite number >= 0"}).to_string(),
                );
            }
        },
        _ => {
            return (
                "400 Bad Request",
                json!({"ok": false, "error": "budget_usd must be a finite number >= 0"}).to_string(),
            );
        }
    };

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(t) = title
        && t.starts_with('-')
    {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "title cannot start with '-'"}).to_string(),
        );
    }

    let store = obj
        .get("store")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(s) = store
        && s.starts_with('-')
    {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "store cannot start with '-'"}).to_string(),
        );
    }

    let zword = obj
        .get("zword")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(z) = zword
        && z.starts_with('-')
    {
        return (
            "400 Bad Request",
            json!({"ok": false, "error": "zword cannot start with '-'"}).to_string(),
        );
    }

    let mut args = vec![
        "--binary".to_string(),
        binary.to_string(),
        "--targets".to_string(),
        targets.join(","),
        "--out-dir".to_string(),
        out_dir_str.clone(),
    ];
    if let Some(n) = max_scan {
        args.push("--max-scan".to_string());
        args.push(n.to_string());
    }
    if let Some(b) = budget_usd {
        args.push("--budget-usd".to_string());
        args.push(format!("{b:.2}"));
    }
    if let Some(t) = title {
        args.push("--title".to_string());
        args.push(t.to_string());
    }
    if let Some(s) = store {
        args.push("--store".to_string());
        args.push(s.to_string());
    }
    if let Some(z) = zword {
        args.push("--zword".to_string());
        args.push(z.to_string());
    }

    let spawned = thread::Builder::new()
        .name("sky-loop-runner".to_string())
        .spawn(move || {
            let _ = crate::engine_loop::run_loop_cli(&args);
        });
    if let Err(err) = spawned {
        return (
            "500 Internal Server Error",
            json!({"ok": false, "error": format!("failed to spawn loop thread: {err}")}).to_string(),
        );
    }

    (
        "202 Accepted",
        json!({
            "ok": true,
            "launched": true,
            "binary": binary,
            "targets": targets,
            "out_dir": out_dir_str
        })
        .to_string(),
    )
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

/* Hide misleading Nanolize running clock while paused or idle */
body.rex-paused #time, body.rex-idle #time {{ display: none !important; }}
body.rex-hud-active .ov-tools {{ top: 44px; }}
body.rex-hud-active #foot > .ov-foot-row,
body.rex-hud-active #foot > #bar,
body.rex-hud-active #foot > #stages {{ display: none !important; }}

/* New Run button beside Generative UI dock button */
#rex-new-run-btn {{
  position: fixed; right: 178px; bottom: 86px; z-index: 9998;
  background: linear-gradient(135deg,#0891b2,#0e7490); color: #ecfeff;
  border: 1px solid rgba(103,232,249,.48); border-radius: 999px;
  padding: 9px 15px; font: 600 13px/1.1 system-ui,sans-serif; cursor: pointer;
  box-shadow: 0 8px 28px rgba(8,145,178,.42); letter-spacing: .02em;
}}
#rex-new-run-btn:hover {{ filter: brightness(1.12); }}

/* Top-left 6-stage strip */
#rex-stages {{
  position: fixed; top: 62px; left: 28px; z-index: 9990;
  display: flex; flex-wrap: wrap; gap: 6px; align-items: center;
  max-width: calc(100vw - 360px); pointer-events: auto;
}}
.rex-stage-pill {{
  display: inline-flex; align-items: center; gap: 6px;
  padding: 4px 10px; border-radius: 999px;
  background: rgba(11,13,24,.76); backdrop-filter: blur(10px);
  border: 1px solid rgba(148,163,184,.24);
  color: #cbd5e1; font: 500 11px/1.1 ui-monospace,Consolas,monospace;
}}
.rex-stage-dot {{
  width: 7px; height: 7px; border-radius: 50%; flex: none; background: #4b5568;
}}
.rex-stage-pill.st-done {{ border-color: rgba(118,185,0,.45); color: #e2f5bf; }}
.rex-stage-pill.st-done .rex-stage-dot {{ background: #76b900; }}
.rex-stage-pill.st-active {{ border-color: rgba(34,211,238,.55); color: #cffafe; }}
.rex-stage-pill.st-active .rex-stage-dot {{
  background: #22d3ee; box-shadow: 0 0 8px #22d3ee; animation: rex-pulse 1.3s ease-in-out infinite;
}}
.rex-stage-pill.st-paused {{ border-color: rgba(245,158,11,.55); color: #fef3c7; }}
.rex-stage-pill.st-paused .rex-stage-dot {{ background: #f59e0b; }}
.rex-stage-pill.st-failed {{ border-color: rgba(230,54,78,.55); color: #fecdd3; }}
.rex-stage-pill.st-failed .rex-stage-dot {{ background: #e6364e; }}
@keyframes rex-pulse {{ 0%,100% {{ opacity: 1; }} 50% {{ opacity: .35; }} }}

/* Top-right compact live PC & Runners HUD */
#rex-hud {{
  position: fixed; top: 62px; right: 18px; width: 282px; z-index: 9990;
  background: rgba(10,12,22,.82); backdrop-filter: blur(14px);
  border: 1px solid rgba(148,163,184,.25); border-radius: 12px;
  color: #e2e8f0; font: 11px/1.35 system-ui,sans-serif;
  box-shadow: 0 10px 30px rgba(0,0,0,.45); overflow: hidden;
}}
#rex-hud-head {{
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding: 8px 11px; border-bottom: 1px solid rgba(148,163,184,.18);
}}
#rex-hud-head strong {{ font-size: 11px; letter-spacing: .06em; text-transform: uppercase; color: #a5f3fc; }}
#rex-hud-toggle {{
  background: transparent; color: #94a3b8; border: 1px solid rgba(148,163,184,.28);
  border-radius: 5px; padding: 2px 7px; font: 500 10px/1.2 system-ui,sans-serif; cursor: pointer;
}}
#rex-hud-toggle:hover {{ color: #f8fafc; }}
#rex-hud.collapsed #rex-hud-body {{ display: none; }}
#rex-hud-body {{ padding: 9px 11px 10px; display: grid; gap: 7px; }}
.rex-meter {{ display: grid; gap: 2px; }}
.rex-meter-top {{ display: flex; justify-content: space-between; gap: 8px; font: 500 10.5px/1.2 ui-monospace,Consolas,monospace; color: #cbd5e1; }}
.rex-meter-top span:first-child {{ color: #94a3b8; }}
.rex-track {{ height: 5px; border-radius: 999px; background: rgba(71,85,105,.45); overflow: hidden; }}
.rex-fill {{ height: 100%; border-radius: 999px; background: #22d3ee; transition: width .35s ease; }}
.rex-fill.lvl-ok {{ background: #76b900; }}
.rex-fill.lvl-warn {{ background: #f59e0b; }}
.rex-fill.lvl-bad {{ background: #e6364e; }}
.rex-fill.lvl-muted {{ background: #4b5568; }}
.rex-hud-sep {{ height: 1px; background: rgba(148,163,184,.16); margin: 1px 0; }}
.rex-slot-list {{ display: flex; flex-wrap: wrap; gap: 4px; margin-top: 2px; }}
.rex-slot-pill {{
  display: inline-block; padding: 2px 6px; border-radius: 6px; font: 500 10px/1.2 ui-monospace,Consolas,monospace;
  background: rgba(34,211,238,.12); border: 1px solid rgba(34,211,238,.28); color: #cffafe;
  max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}}
.rex-slot-pill.idle {{ background: rgba(71,85,105,.25); border-color: rgba(148,163,184,.2); color: #94a3b8; }}
.rex-slot-pill.fail {{ background: rgba(230,54,78,.16); border-color: rgba(230,54,78,.4); color: #fecdd3; }}
.rex-hud-line {{ font: 500 10.5px/1.3 ui-monospace,Consolas,monospace; color: #cbd5e1; }}
.rex-scaler-line {{ font-size: 10.5px; color: #94a3b8; line-height: 1.3; }}

/* Truthful 1-to-1 bottom progress bar */
#rex-bar-wrap {{ display: grid; gap: 7px; width: 100%; }}
.rex-bar-top {{ display: flex; align-items: baseline; justify-content: space-between; gap: 10px 18px; flex-wrap: wrap; }}
.rex-bar-legend {{ display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; font: 500 12px/1.3 ui-monospace,Consolas,monospace; color: #e2e8f0; }}
.rex-leg-item {{ display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; }}
.rex-swatch {{ width: 9px; height: 9px; border-radius: 50%; flex: none; }}
.rex-harness-pill {{
  display: inline-flex; align-items: center; gap: 5px; padding: 1px 8px; border-radius: 999px;
  background: rgba(122,182,255,.15); border: 1px solid rgba(122,182,255,.4); color: #bfdbfe; font-size: 11px;
}}
.rex-bar-pct {{ font: 600 13px/1.2 ui-monospace,Consolas,monospace; color: #f8fafc; white-space: nowrap; }}
.rex-stack-bar {{
  display: flex; width: 100%; height: 9px; border-radius: 999px; overflow: hidden;
  background: rgba(75,85,104,.35); border: 1px solid rgba(148,163,184,.2);
}}
.rex-seg {{ height: 100%; transition: width .35s ease; }}
.rex-bar-note {{ font-size: 10.5px; color: #94a3b8; }}

/* Guided New Run Wizard modal */
#rex-wizard-backdrop {{
  position: fixed; inset: 0; z-index: 10010; display: none; align-items: center; justify-content: center;
  background: rgba(4,6,14,.74); backdrop-filter: blur(8px); padding: 16px;
}}
#rex-wizard-backdrop.open {{ display: flex; }}
#rex-wizard {{
  width: min(560px, 96vw); max-height: 92vh; overflow-y: auto;
  background: rgba(13,15,28,.97); border: 1px solid rgba(103,232,249,.34); border-radius: 14px;
  color: #e2e8f0; font: 13px/1.45 system-ui,sans-serif; box-shadow: 0 24px 64px rgba(0,0,0,.65);
  display: flex; flex-direction: column;
}}
#rex-wiz-head {{
  display: flex; align-items: center; justify-content: space-between;
  padding: 14px 18px; border-bottom: 1px solid rgba(148,163,184,.2);
}}
#rex-wiz-head strong {{ font-size: 15px; color: #cffafe; }}
#rex-wiz-steps {{ display: flex; gap: 6px; padding: 10px 18px 0; flex-wrap: wrap; }}
.rex-wiz-step-tag {{
  padding: 3px 9px; border-radius: 999px; font: 600 11px/1.2 ui-monospace,Consolas,monospace;
  background: rgba(71,85,105,.3); color: #94a3b8; border: 1px solid rgba(148,163,184,.22);
}}
.rex-wiz-step-tag.active {{ background: rgba(8,145,178,.28); color: #cffafe; border-color: rgba(103,232,249,.55); }}
.rex-wiz-step-tag.done {{ background: rgba(118,185,0,.18); color: #d9f99d; border-color: rgba(118,185,0,.45); }}
#rex-wiz-body {{ padding: 14px 18px; display: grid; gap: 12px; }}
.rex-wiz-pane {{ display: none; gap: 10px; }}
.rex-wiz-pane.active {{ display: grid; }}
.rex-wiz-pane label {{ display: grid; gap: 4px; font-size: 12px; color: #cbd5e1; }}
.rex-wiz-pane input[type="text"], .rex-wiz-pane input[type="number"], .rex-wiz-pane textarea {{
  background: rgba(6,8,16,.92); color: #f8fafc; border: 1px solid rgba(148,163,184,.35);
  border-radius: 7px; padding: 7px 10px; font: 12px/1.35 ui-monospace,Consolas,monospace;
}}
.rex-wiz-pane textarea {{ min-height: 68px; resize: vertical; }}
.rex-wiz-rec {{
  padding: 9px 11px; border-radius: 8px;
  background: rgba(8,145,178,.14); border: 1px solid rgba(103,232,249,.32); color: #cffafe; font-size: 12px;
}}
.rex-preset-row {{ display: flex; flex-wrap: wrap; gap: 8px; }}
.rex-preset {{
  background: rgba(30,41,59,.85); color: #e2e8f0; border: 1px solid rgba(148,163,184,.32);
  border-radius: 8px; padding: 7px 12px; font: 600 12px/1.2 system-ui,sans-serif; cursor: pointer;
}}
.rex-preset.selected {{ background: rgba(8,145,178,.32); border-color: rgba(103,232,249,.65); color: #ecfeff; }}
.rex-wiz-check {{ display: flex !important; flex-direction: row; align-items: center; gap: 8px; cursor: pointer; }}
#rex-wiz-foot {{
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding: 12px 18px 14px; border-top: 1px solid rgba(148,163,184,.2);
}}
</style>
<div id="rex-stages" aria-label="Pipeline stages"></div>
<aside id="rex-hud" aria-label="Live PC and Workers Telemetry">
  <div id="rex-hud-head">
    <strong>Live PC &amp; Runners</strong>
    <button id="rex-hud-toggle" type="button" title="Collapse or expand telemetry">Hide</button>
  </div>
  <div id="rex-hud-body"><div class="rex-hud-line">Reading telemetry&hellip;</div></div>
</aside>
<button id="rex-new-run-btn" type="button" title="Start a guided live run">&#65291; New Run</button>
<button id="rex-dock-btn" type="button" title="Open Sub-REx64 Generative UI">&#9889; {safe_title} UI</button>
<div id="rex-wizard-backdrop" role="dialog" aria-modal="true" aria-labelledby="rex-wiz-title">
  <div id="rex-wizard">
    <div id="rex-wiz-head">
      <strong id="rex-wiz-title">&#65291; New Live Run &middot; {safe_title}</strong>
      <button id="rex-wiz-close" type="button" class="rex-btn">Close</button>
    </div>
    <div id="rex-wiz-steps">
      <span class="rex-wiz-step-tag active" data-step-tag="1">1 Target</span>
      <span class="rex-wiz-step-tag" data-step-tag="2">2 Agents</span>
      <span class="rex-wiz-step-tag" data-step-tag="3">3 Limits</span>
      <span class="rex-wiz-step-tag" data-step-tag="4">4 Review &amp; Launch</span>
    </div>
    <div id="rex-wiz-body">
      <div class="rex-wiz-pane active" data-pane="1">
        <label>Binary Path (.exe / .dll)
          <input id="rex-wiz-binary" type="text" placeholder="C:\path\to\target.exe" autocomplete="off">
        </label>
        <label>Target Functions / Addresses (comma-separated)
          <textarea id="rex-wiz-targets" placeholder="0x140625160, 0x1419568e0"></textarea>
        </label>
        <label>Run Title
          <input id="rex-wiz-title-in" type="text" value="{safe_title} Live Run">
        </label>
        <label>Output Directory (optional, defaults beside state.json)
          <input id="rex-wiz-outdir" type="text" placeholder="leave blank for default">
        </label>
      </div>
      <div class="rex-wiz-pane" data-pane="2">
        <div style="color:#cbd5e1;font-size:12px">Starts at 1 worker, watches live CPU / RAM / Disk / GPU / VRAM, scales up on headroom &amp; backs off on pressure.</div>
        <div class="rex-wiz-rec" id="rex-wiz-rec">Checking live PC headroom&hellip;</div>
        <div class="rex-preset-row">
          <button type="button" class="rex-preset" data-ceiling="2">Conservative 2</button>
          <button type="button" class="rex-preset selected" data-ceiling="6">Balanced 6 (rec)</button>
          <button type="button" class="rex-preset" data-ceiling="12">Fast 12</button>
        </div>
        <label>Custom Max Workers Ceiling (1&ndash;64)
          <input id="rex-wiz-max-scan" type="number" min="1" max="64" value="6">
        </label>
      </div>
      <div class="rex-wiz-pane" data-pane="3">
        <label>Budget Limit (USD, 0 = no cap)
          <input id="rex-wiz-budget" type="number" min="0" step="0.01" value="10.00">
        </label>
        <label class="rex-wiz-check">
          <input id="rex-wiz-approval" type="checkbox" checked>
          <span>Require Owner Approval before risky actions</span>
        </label>
      </div>
      <div class="rex-wiz-pane" data-pane="4">
        <div class="rex-card" style="margin:0"><h3 style="margin-bottom:6px">Launch Summary</h3><div class="rex-kv" id="rex-wiz-review"></div></div>
        <div class="rex-feedback" id="rex-wiz-fb"></div>
      </div>
    </div>
    <div id="rex-wiz-foot">
      <button type="button" class="rex-btn" id="rex-wiz-back">Back</button>
      <div style="display:flex;gap:8px;align-items:center">
        <button type="button" class="rex-btn rex-btn-primary" id="rex-wiz-next">Next</button>
        <button type="button" class="rex-btn rex-btn-primary" id="rex-wiz-launch" style="display:none">Launch Live Run</button>
      </div>
    </div>
  </div>
</div>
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

  // --- Always-visible HUD, truthful 1-to-1 bottom bar & Guided New Run Wizard ---
  const stagesEl = document.getElementById('rex-stages');
  const hudEl = document.getElementById('rex-hud');
  const hudBody = document.getElementById('rex-hud-body');
  const hudToggle = document.getElementById('rex-hud-toggle');
  const footEl = document.getElementById('foot');
  let barWrap = null;
  if (footEl) {{
    document.body.classList.add('rex-hud-active');
    barWrap = document.createElement('div');
    barWrap.id = 'rex-bar-wrap';
    footEl.insertBefore(barWrap, footEl.firstChild);
  }}
  if (hudToggle && hudEl) {{
    hudToggle.addEventListener('click', () => {{
      const collapsed = hudEl.classList.toggle('collapsed');
      hudToggle.textContent = collapsed ? 'Show' : 'Hide';
    }});
  }}
  const fmtNum = (v, d) => (typeof v === 'number' && Number.isFinite(v)) ? v.toFixed(d) : null;
  const clampPct = (v) => (typeof v === 'number' && Number.isFinite(v)) ? Math.max(0, Math.min(100, v)) : 0;
  const meterHtml = (label, text, pct, cls) => `
    <div class="rex-meter">
      <div class="rex-meter-top"><span>${{esc(label)}}</span><span>${{esc(text)}}</span></div>
      <div class="rex-track"><div class="rex-fill ${{esc(cls)}}" style="width:${{clampPct(pct).toFixed(1)}}%"></div></div>
    </div>`;
  let lastTel = null;

  function renderStages(stages) {{
    if (!stagesEl) return;
    const list = Array.isArray(stages) && stages.length ? stages : [
      {{ label: '1 Map', state: 'pending' }},
      {{ label: '2 Target', state: 'pending' }},
      {{ label: '3 Decompile', state: 'pending' }},
      {{ label: '4 Rewrite', state: 'pending' }},
      {{ label: '5 Verify', state: 'pending' }},
      {{ label: '6 Deliver', state: 'pending' }},
    ];
    stagesEl.innerHTML = list.map(st => {{
      const raw = String(st.state || 'pending').toLowerCase();
      let cls = 'st-pending';
      if (raw === 'done' || raw === 'passed' || raw === 'succeeded') cls = 'st-done';
      else if (raw === 'running' || raw === 'active') cls = 'st-active';
      else if (raw === 'paused' || raw === 'completed_with_gaps') cls = 'st-paused';
      else if (raw === 'failed' || raw === 'cancelled') cls = 'st-failed';
      return `<span class="rex-stage-pill ${{cls}}" title="${{esc(raw)}}"><i class="rex-stage-dot"></i>${{esc(st.label || st.id || '')}}</span>`;
    }}).join('');
  }}

  function renderHud(data) {{
    if (!hudBody) return;
    const pc = data.pc || {{}};
    const act = data.activity || {{}};
    const slots = Array.isArray(data.worker_slots) ? data.worker_slots : [];
    const scaler = data.scaler && typeof data.scaler === 'object' ? data.scaler : null;

    const threads = pc.logical_threads != null ? `${{pc.logical_threads}}t` : '';
    const cpuPct = typeof pc.cpu_percent === 'number' && Number.isFinite(pc.cpu_percent) ? pc.cpu_percent : null;
    const cpuCls = cpuPct == null ? 'lvl-muted' : cpuPct >= 88 ? 'lvl-bad' : cpuPct >= 70 ? 'lvl-warn' : 'lvl-ok';
    const cpuRow = meterHtml('CPU', cpuPct != null ? `${{cpuPct.toFixed(0)}}% ${{threads}}` : `N/A ${{threads}}`, cpuPct ?? 0, cpuCls);

    const ramUsed = fmtNum(pc.ram_used_gb, 1);
    const ramTotal = fmtNum(pc.ram_total_gb, 1);
    const ramPct = (pc.ram_used_gb != null && pc.ram_total_gb > 0) ? (pc.ram_used_gb / pc.ram_total_gb) * 100 : null;
    const ramCls = ramPct == null ? 'lvl-muted' : ramPct >= 90 ? 'lvl-bad' : ramPct >= 78 ? 'lvl-warn' : 'lvl-ok';
    const ramRow = meterHtml('RAM', (ramUsed && ramTotal) ? `${{ramUsed}}/${{ramTotal}} GB` : 'N/A', ramPct ?? 0, ramCls);

    const diskFree = (typeof pc.disk_free_gb === 'number' && Number.isFinite(pc.disk_free_gb)) ? pc.disk_free_gb : null;
    const diskTotal = (typeof pc.disk_total_gb === 'number' && Number.isFinite(pc.disk_total_gb)) ? pc.disk_total_gb : null;
    const diskDrive = pc.disk_drive ? ` ${{pc.disk_drive}}` : '';
    let diskUsedPct = 0, diskCls = 'lvl-muted', diskText = 'N/A';
    if (diskFree != null && diskTotal != null && diskTotal > 0) {{
      const freePct = (diskFree / diskTotal) * 100;
      diskUsedPct = 100 - freePct;
      diskCls = diskFree < 10 ? 'lvl-bad' : freePct < 15 ? 'lvl-warn' : 'lvl-ok';
      diskText = `${{diskFree.toFixed(1)}} GB free${{diskDrive}}`;
    }} else if (diskFree != null) {{
      diskCls = diskFree < 10 ? 'lvl-bad' : 'lvl-ok';
      diskText = `${{diskFree.toFixed(1)}} GB free${{diskDrive}}`;
    }}
    const diskRow = meterHtml('Disk', diskText, diskUsedPct, diskCls);

    const gpuPct = (typeof pc.gpu_percent === 'number' && Number.isFinite(pc.gpu_percent)) ? pc.gpu_percent : null;
    const gpuTemp = (typeof pc.gpu_temp_c === 'number' && Number.isFinite(pc.gpu_temp_c)) ? pc.gpu_temp_c : null;
    const gpuCls = gpuTemp != null && gpuTemp > 83 ? 'lvl-bad' : gpuTemp != null && gpuTemp > 75 ? 'lvl-warn' : gpuPct != null ? 'lvl-ok' : 'lvl-muted';
    const gpuText = gpuPct != null ? `${{gpuPct.toFixed(0)}}%${{gpuTemp != null ? ' · ' + gpuTemp.toFixed(0) + '°C' : ''}}` : (gpuTemp != null ? `${{gpuTemp.toFixed(0)}}°C` : 'N/A');
    const gpuRow = meterHtml('GPU', gpuText, gpuPct ?? 0, gpuCls);

    const vramUsed = fmtNum(pc.vram_used_gb, 1);
    const vramTotal = fmtNum(pc.vram_total_gb, 1);
    const vramPct = (pc.vram_used_gb != null && pc.vram_total_gb > 0) ? (pc.vram_used_gb / pc.vram_total_gb) * 100 : null;
    const vramCls = vramPct == null ? 'lvl-muted' : vramPct >= 92 ? 'lvl-bad' : vramPct >= 80 ? 'lvl-warn' : 'lvl-ok';
    const vramRow = meterHtml('VRAM', (vramUsed && vramTotal) ? `${{vramUsed}}/${{vramTotal}} GB` : 'N/A', vramPct ?? 0, vramCls);

    const activeWorkers = act.active != null ? Number(act.active) : slots.filter(s => s.state === 'running' || s.state === 'active').length;
    const targetWorkers = scaler && scaler.target_workers != null ? scaler.target_workers : (slots.length || 0);
    const maxWorkers = scaler && scaler.max_workers != null ? scaler.max_workers : (scaler && scaler.ceiling != null ? scaler.ceiling : '-');
    const slotHtml = slots.length
      ? slots.slice(0, 6).map((s, idx) => {{
          const st = String(s.state || 'idle');
          const cls = st === 'failed' ? 'fail' : (st === 'running' || st === 'active') ? '' : 'idle';
          const name = s.label || s.slot_id || `W${{idx + 1}}`;
          const task = s.task || s.target || s.phase || st;
          const el = s.elapsed_s != null ? ` · ${{Number(s.elapsed_s).toFixed(1)}}s` : (s.duration_ms != null ? ` · ${{(Number(s.duration_ms)/1000).toFixed(1)}}s` : '');
          return `<span class="rex-slot-pill ${{cls}}" title="${{esc(name + ' ' + task)}}">${{esc(name)}} · ${{esc(task)}}${{esc(el)}}</span>`;
        }}).join('')
      : `<span class="rex-slot-pill idle">Idle &mdash; no worker running</span>`;

    const rateTxt = (typeof act.rate_per_min === 'number' && Number.isFinite(act.rate_per_min)) ? `${{act.rate_per_min.toFixed(1)}}/m` : '—';
    const etaTxt = (typeof act.eta_s === 'number' && Number.isFinite(act.eta_s)) ? `${{Math.round(act.eta_s)}}s` : '—';
    const actLine = `q:${{esc(act.queued ?? 0)}} · a:${{esc(activeWorkers)}} · ok:${{esc(act.done ?? 0)}} · f:${{esc(act.failed ?? 0)}} · ${{esc(rateTxt)}} · ETA ${{esc(etaTxt)}}`;
    const scalerReason = (scaler && scaler.last_decision && scaler.last_decision.reason)
      ? String(scaler.last_decision.reason)
      : (data.job_status === 'idle' ? 'Idle' : 'Running with current worker ceiling');

    hudBody.innerHTML = [
      cpuRow, ramRow, diskRow, gpuRow, vramRow,
      `<div class="rex-hud-sep"></div>`,
      `<div class="rex-hud-line">Workers: <strong>${{esc(activeWorkers)}}</strong> / ${{esc(targetWorkers)}} (${{esc(maxWorkers)}})</div>`,
      `<div class="rex-slot-list">${{slotHtml}}</div>`,
      `<div class="rex-hud-sep"></div>`,
      `<div class="rex-hud-line">${{actLine}}</div>`,
      `<div class="rex-scaler-line">${{esc(scalerReason)}}</div>`,
    ].join('');
  }}

  function renderBottomBar(counts) {{
    if (!barWrap) return;
    const c = counts || {{}};
    const total = Number(c.total_targets || 0);
    const verified = Number(c.verified || 0);
    const rewritten = Number(c.rewritten || 0);
    const decompiled = Number(c.decompiled || 0);
    const pending = Number(c.pending || 0);
    const failed = Number(c.failed || 0);
    const harness = Number(c.harness || 0);
    const pctVer = Number(c.pct_verified || 0);
    const pctMap = Number(c.pct_mapped || 0);
    const segW = (n) => total > 0 ? ((n / total) * 100).toFixed(3) : '0';

    const legendItems = [
      `<span class="rex-leg-item"><i class="rex-swatch" style="background:#76b900"></i>Verified ${{verified}}</span>`,
      rewritten > 0 ? `<span class="rex-leg-item"><i class="rex-swatch" style="background:#467608"></i>Rewritten ${{rewritten}}</span>` : '',
      `<span class="rex-leg-item"><i class="rex-swatch" style="background:#e6ecff"></i>Decompiled ${{decompiled}}</span>`,
      `<span class="rex-leg-item"><i class="rex-swatch" style="background:#4b5568"></i>Pending ${{pending}}</span>`,
      `<span class="rex-leg-item"><i class="rex-swatch" style="background:#e6364e"></i>Failed ${{failed}}</span>`,
      `<span class="rex-harness-pill"><i class="rex-swatch" style="background:#7ab6ff"></i>Harness ${{harness}}</span>`,
      `<span style="color:#94a3b8">(${{total}} targets)</span>`,
    ].filter(Boolean).join(' · ');

    barWrap.innerHTML = `
      <div class="rex-bar-top">
        <div class="rex-bar-legend" title="Parent stars glow red/green to summarize their branch; counts above are exact targets only.">${{legendItems}}</div>
        <div class="rex-bar-pct">${{pctVer}}% verified &middot; ${{pctMap}}% decompiled</div>
      </div>
      <div class="rex-stack-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${{pctVer}}" title="Parent stars glow red/green to summarize their branch; counts above are exact targets only.">
        <div class="rex-seg" style="width:${{segW(verified)}}%;background:#76b900"></div>
        ${{rewritten > 0 ? `<div class="rex-seg" style="width:${{segW(rewritten)}}%;background:#467608"></div>` : ''}}
        <div class="rex-seg" style="width:${{segW(decompiled)}}%;background:#e6ecff"></div>
        <div class="rex-seg" style="width:${{segW(pending)}}%;background:#4b5568"></div>
        <div class="rex-seg" style="width:${{segW(failed)}}%;background:#e6364e"></div>
      </div>
      <div class="rex-bar-note">Parent stars glow red/green to summarize their branch; counts above are exact targets only.</div>
    `;
  }}

  function recommendCeiling(pc) {{
    const threads = Number(pc && pc.logical_threads) || 4;
    const ramFree = (pc && pc.ram_total_gb != null && pc.ram_used_gb != null) ? (pc.ram_total_gb - pc.ram_used_gb) : null;
    const diskFree = (pc && pc.disk_free_gb != null) ? Number(pc.disk_free_gb) : null;
    let rec = Math.max(1, Math.min(12, Math.floor(threads / 2)));
    if (ramFree != null && ramFree < 6) rec = Math.min(rec, 2);
    if (diskFree != null && diskFree < 15) rec = Math.min(rec, 2);
    return rec;
  }}

  function updateWizardRec(data) {{
    const el = document.getElementById('rex-wiz-rec');
    if (!el || !data || !data.pc) return;
    const pc = data.pc;
    const rec = recommendCeiling(pc);
    const bits = [`${{pc.logical_threads || '?'}} threads`];
    if (pc.cpu_percent != null) bits.push(`CPU ${{Number(pc.cpu_percent).toFixed(0)}}%`);
    if (pc.ram_total_gb != null && pc.ram_used_gb != null) bits.push(`RAM ${{(pc.ram_total_gb - pc.ram_used_gb).toFixed(1)}} GB free`);
    if (pc.disk_free_gb != null) bits.push(`Disk ${{Number(pc.disk_free_gb).toFixed(1)}} GB free`);
    if (pc.vram_total_gb != null && pc.vram_used_gb != null) bits.push(`VRAM ${{(pc.vram_total_gb - pc.vram_used_gb).toFixed(1)}} GB free`);
    el.textContent = `Live PC headroom (${{bits.join(' · ')}}) -> Recommended max ceiling: ${{rec}} workers (starts low at 1).`;
  }}

  async function pollTelemetry() {{
    try {{
      const res = await fetch('/api/telemetry', {{ cache: 'no-store' }});
      if (!res.ok) return;
      const data = await res.json();
      lastTel = data;
      const st = String(data.job_status || 'idle').toLowerCase();
      document.body.classList.toggle('rex-paused', st === 'paused');
      document.body.classList.toggle('rex-idle', st === 'idle');
      renderStages(data.stages);
      renderHud(data);
      renderBottomBar(data.counts);
      updateWizardRec(data);
    }} catch (_e) {{}}
  }}

  pollTelemetry();
  setInterval(pollTelemetry, 2000);

  // Guided 4-step New Run Wizard
  const wizBtn = document.getElementById('rex-new-run-btn');
  const wizBackdrop = document.getElementById('rex-wizard-backdrop');
  const wizClose = document.getElementById('rex-wiz-close');
  const wizBack = document.getElementById('rex-wiz-back');
  const wizNext = document.getElementById('rex-wiz-next');
  const wizLaunch = document.getElementById('rex-wiz-launch');
  const wizFb = document.getElementById('rex-wiz-fb');
  let wizStep = 1;

  const setWizStep = (n) => {{
    wizStep = Math.max(1, Math.min(4, n));
    for (const pane of wizBackdrop.querySelectorAll('.rex-wiz-pane')) {{
      pane.classList.toggle('active', Number(pane.dataset.pane) === wizStep);
    }}
    for (const tag of wizBackdrop.querySelectorAll('.rex-wiz-step-tag')) {{
      const k = Number(tag.dataset.stepTag);
      tag.classList.toggle('active', k === wizStep);
      tag.classList.toggle('done', k < wizStep);
    }}
    wizBack.disabled = wizStep === 1;
    wizNext.style.display = wizStep < 4 ? 'inline-block' : 'none';
    wizLaunch.style.display = wizStep === 4 ? 'inline-block' : 'none';
    if (wizStep === 4) {{
      const rev = document.getElementById('rex-wiz-review');
      const bin = document.getElementById('rex-wiz-binary').value.trim();
      const tgt = document.getElementById('rex-wiz-targets').value.trim();
      const ttl = document.getElementById('rex-wiz-title-in').value.trim();
      const out = document.getElementById('rex-wiz-outdir').value.trim() || '(default beside state.json)';
      const maxS = document.getElementById('rex-wiz-max-scan').value.trim();
      const bud = document.getElementById('rex-wiz-budget').value.trim();
      const app = document.getElementById('rex-wiz-approval').checked ? 'Required' : 'Off';
      rev.innerHTML = [
        `<span>Binary</span><span>${{esc(bin || '(missing)')}}</span>`,
        `<span>Targets</span><span>${{esc(tgt || '(missing)')}}</span>`,
        `<span>Title</span><span>${{esc(ttl)}}</span>`,
        `<span>Out Dir</span><span>${{esc(out)}}</span>`,
        `<span>Max Workers</span><span>${{esc(maxS)}} (starts at 1)</span>`,
        `<span>Budget</span><span>$${{esc(bud)}}</span>`,
        `<span>Approval</span><span>${{esc(app)}}</span>`,
      ].join('');
    }}
  }};

  if (wizBtn && wizBackdrop) {{
    wizBtn.addEventListener('click', () => {{
      wizFb.textContent = '';
      wizFb.className = 'rex-feedback';
      setWizStep(1);
      if (lastTel) updateWizardRec(lastTel);
      wizBackdrop.classList.add('open');
    }});
    wizClose.addEventListener('click', () => wizBackdrop.classList.remove('open'));
    wizBackdrop.addEventListener('click', (ev) => {{ if (ev.target === wizBackdrop) wizBackdrop.classList.remove('open'); }});
    wizBack.addEventListener('click', () => setWizStep(wizStep - 1));
    wizNext.addEventListener('click', () => setWizStep(wizStep + 1));
    const maxInput = document.getElementById('rex-wiz-max-scan');
    for (const pBtn of wizBackdrop.querySelectorAll('.rex-preset')) {{
      pBtn.addEventListener('click', () => {{
        for (const b of wizBackdrop.querySelectorAll('.rex-preset')) b.classList.remove('selected');
        pBtn.classList.add('selected');
        maxInput.value = pBtn.dataset.ceiling;
      }});
    }}
    wizLaunch.addEventListener('click', async () => {{
      const binary = document.getElementById('rex-wiz-binary').value.trim();
      const targets = document.getElementById('rex-wiz-targets').value.split(',').map(s => s.trim()).filter(Boolean);
      const titleVal = document.getElementById('rex-wiz-title-in').value.trim();
      const outDir = document.getElementById('rex-wiz-outdir').value.trim();
      const maxScan = Number(maxInput.value);
      const budgetUsd = Number(document.getElementById('rex-wiz-budget').value);
      wizFb.textContent = 'Launching live run...';
      wizFb.className = 'rex-feedback';
      wizLaunch.disabled = true;
      try {{
        const payload = {{ binary, targets }};
        if (titleVal) payload.title = titleVal;
        if (outDir) payload.out_dir = outDir;
        if (Number.isInteger(maxScan) && maxScan >= 1 && maxScan <= 64) payload.max_scan = maxScan;
        if (Number.isFinite(budgetUsd) && budgetUsd >= 0) payload.budget_usd = budgetUsd;
        const res = await fetch('/api/loop/start', {{
          method: 'POST',
          headers: {{ 'Content-Type': 'application/json' }},
          body: JSON.stringify(payload),
        }});
        const out = await res.json().catch(() => ({{}}));
        if (!res.ok || out.ok === false) {{
          wizFb.textContent = out.error || `Launch failed (${{res.status}})`;
          wizFb.className = 'rex-feedback err';
          wizLaunch.disabled = false;
          return;
        }}
        wizLaunch.disabled = false;
        wizBackdrop.classList.remove('open');
        pollTelemetry();
      }} catch (err) {{
        wizFb.textContent = `Launch error: ${{err}}`;
        wizFb.className = 'rex-feedback err';
        wizLaunch.disabled = false;
      }}
    }});
  }}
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
        if path == "/api/loop/start" {
            let (status, resp) = handle_loop_start(&state.cfg, &body);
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
                | "/api/telemetry"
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
        "/api/a2ui/action" | "/api/loop/start" => write_http(
            &mut stream,
            "405 Method Not Allowed",
            "application/json; charset=utf-8",
            br#"{"error":"method not allowed"}"#,
        ),
        "/api/telemetry" => {
            let body = serde_json::to_string(&build_telemetry_payload(&state.cfg))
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

    #[test]
    fn get_api_telemetry_returns_exact_mutually_exclusive_counts() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-tel-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let graph_path = tmp.join("graph.json");
        let state_path = tmp.join("state.json");

        // 1 parent group + 6 leaves:
        // - leaf_verified: written + passed in full round -> verified
        // - leaf_rewritten: written + untested in full round -> rewritten
        // - leaf_decompiled: not written + baseline passed -> decompiled
        // - leaf_pending: not written + no baseline checks -> pending
        // - leaf_failed: written + failed in full round -> failed
        // - leaf_harness: kept.state == "whole" -> harness (excluded from total_targets & %)
        fs::write(
            &graph_path,
            serde_json::to_string(&json!({
                "available": true,
                "nodes": [
                    {"id": "grp", "parent": null, "label": "Group", "in_scope": true},
                    {"id": "leaf_verified", "parent": "grp", "label": "V", "in_scope": true},
                    {"id": "leaf_rewritten", "parent": "grp", "label": "R", "in_scope": true},
                    {"id": "leaf_decompiled", "parent": "grp", "label": "D", "in_scope": true},
                    {"id": "leaf_pending", "parent": "grp", "label": "P", "in_scope": true},
                    {"id": "leaf_failed", "parent": "grp", "label": "F", "in_scope": true},
                    {"id": "leaf_harness", "parent": "grp", "label": "H", "in_scope": true, "kept": {"state": "whole", "reason": "owner"}}
                ],
                "checks": [
                    {"name": "chk_v", "capabilities": ["leaf_verified"], "group": "retained", "baseline": "passed", "tests_total": 1},
                    {"name": "chk_r", "capabilities": ["leaf_rewritten"], "group": "retained", "baseline": "passed", "tests_total": 1},
                    {"name": "chk_d", "capabilities": ["leaf_decompiled"], "group": "retained", "baseline": "passed", "tests_total": 1},
                    {"name": "chk_f", "capabilities": ["leaf_failed"], "group": "retained", "baseline": "passed", "tests_total": 1}
                ],
                "rounds": [
                    {
                        "id": "r1",
                        "complete": true,
                        "partial_rewrite": true,
                        "status": "regressed",
                        "checks": {
                            "chk_v": {"status": "passed"},
                            "chk_r": {"status": "untested"},
                            "chk_f": {"status": "failed"}
                        }
                    }
                ]
            }))
            .unwrap(),
        )
        .expect("graph");

        fs::write(
            &state_path,
            serde_json::to_string(&json!({
                "schema_version": 1,
                "run_id": "run-tel",
                "job": {"id": "job-tel", "status": "running"},
                "worker_slots": [
                    {"slot_id": "W1", "state": "running", "target": "leaf_rewritten", "elapsed_s": 1.2}
                ],
                "scaler": {
                    "target_workers": 2,
                    "max_workers": 6,
                    "last_decision": {"reason": "Started low at 1 worker — measuring headroom"}
                },
                "progress": {
                    "ledger": {
                        "writes": {
                            "step-1": ["leaf_verified", "leaf_rewritten", "leaf_failed"]
                        },
                        "operations": []
                    }
                }
            }))
            .unwrap(),
        )
        .expect("state");

        let cfg = SkyServerConfig {
            assets_dir,
            graph_path: Some(graph_path),
            state_path: Some(state_path),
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

        let resp = send_http(addr, "GET /api/telemetry HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        let v = resp_json(&resp);
        assert_eq!(v["source"], "state_file");
        assert_eq!(v["job_id"], "job-tel");
        assert_eq!(v["job_status"], "running");
        assert!(v["pc"].is_object());
        assert_eq!(v["worker_slots"].as_array().unwrap().len(), 1);
        assert_eq!(v["scaler"]["max_workers"], 6);

        let c = &v["counts"];
        let total = c["total_targets"].as_u64().unwrap();
        let verified = c["verified"].as_u64().unwrap();
        let rewritten = c["rewritten"].as_u64().unwrap();
        let decompiled = c["decompiled"].as_u64().unwrap();
        let pending = c["pending"].as_u64().unwrap();
        let failed = c["failed"].as_u64().unwrap();
        let harness = c["harness"].as_u64().unwrap();

        assert_eq!(total, 5);
        assert_eq!(verified, 1);
        assert_eq!(rewritten, 1);
        assert_eq!(decompiled, 1);
        assert_eq!(pending, 1);
        assert_eq!(failed, 1);
        assert_eq!(harness, 1);
        assert_eq!(verified + rewritten + decompiled + pending + failed, total);
        assert_eq!(c["pct_verified"], 20);
        assert_eq!(c["pct_mapped"], 60);

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn post_loop_start_rejects_missing_binary_and_bad_targets() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("sub-rex64-sky-loop-test-{stamp}"));
        fs::create_dir_all(&tmp).expect("mkdir");
        let real_bin = tmp.join("dummy.exe");
        fs::write(&real_bin, b"MZ").expect("dummy bin");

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

        // 1. Missing binary file -> 400
        let b1 = json!({
            "binary": tmp.join("does-not-exist.exe").to_string_lossy(),
            "targets": ["0x140001000"]
        })
        .to_string();
        let r1 = send_http(
            addr,
            &format!(
                "POST /api/loop/start HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b1}",
                b1.len()
            ),
        );
        assert!(r1.starts_with("HTTP/1.1 400 Bad Request"), "{r1}");

        // 2. Leading '-' target -> 400
        let b2 = json!({
            "binary": real_bin.to_string_lossy(),
            "targets": ["--help"]
        })
        .to_string();
        let r2 = send_http(
            addr,
            &format!(
                "POST /api/loop/start HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b2}",
                b2.len()
            ),
        );
        assert!(r2.starts_with("HTTP/1.1 400 Bad Request"), "{r2}");

        // 3. Empty targets -> 400
        let b3 = json!({
            "binary": real_bin.to_string_lossy(),
            "targets": " , "
        })
        .to_string();
        let r3 = send_http(
            addr,
            &format!(
                "POST /api/loop/start HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b3}",
                b3.len()
            ),
        );
        assert!(r3.starts_with("HTTP/1.1 400 Bad Request"), "{r3}");

        srv.join().expect("join");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hud_html_contains_stages_telemetry_bar_and_wizard() {
        let assets_dir = default_assets_dir();
        if !assets_dir.join("run-overview.html").is_file() {
            return;
        }
        let cfg = SkyServerConfig {
            assets_dir,
            title: "HUD Test".into(),
            project: "HUD Test".into(),
            ..SkyServerConfig::default()
        };
        let state = build_state(&cfg).expect("build_state");
        for needle in [
            "body.rex-paused #time, body.rex-idle #time",
            "id=\"rex-stages\"",
            "id=\"rex-hud\"",
            "barWrap.id = 'rex-bar-wrap'",
            "id=\"rex-new-run-btn\"",
            "id=\"rex-wizard\"",
            "/api/telemetry",
            "/api/loop/start",
            "1 Map",
            "2 Target",
            "3 Decompile",
            "4 Rewrite",
            "5 Verify",
            "6 Deliver",
            "#76b900",
            "#467608",
            "#e6ecff",
            "#4b5568",
            "#e6364e",
            "#7ab6ff",
            "Parent stars glow red/green to summarize their branch; counts above are exact targets only.",
            "Starts at 1 worker, watches live CPU / RAM / Disk / GPU / VRAM, scales up on headroom",
            "Conservative 2",
            "Balanced 6 (rec)",
            "Fast 12",
            "Launch Live Run",
            "rex-dock-btn",
        ] {
            assert!(state.index_html.contains(needle), "HUD HTML missing {needle}");
        }
        assert!(!state.index_html.contains("Frozen "));
    }
}
