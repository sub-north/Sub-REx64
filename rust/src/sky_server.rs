//! Pure-Rust loopback server for Nanolize's real cosmic stars-map viewer (`run-overview.html`)
//! with a toggleable A2UI `v0.9.1` generative UI dock attached directly to the sky canvas.
//!
//! Serves `/`, `/detail`, `/api/run`, `/api/plan`, `/api/catalog`, `/api/graph`, `/api/a2ui`,
//! and allowlisted static assets from `rust/assets`. Uses workspace crates only (zero Python/JS runtime, zero unsafe).

use crate::a2ui::{
    A2uiSession, BudgetStatus, HarnessSnapshot, LaneUsage, PcStats, RoleStatus, StageStatus,
    autofa_failure_card_surface, config_form_surface, pe_gate_surface, zword_inspection_surface,
};
use crate::pe_gate;
use crate::subberry::LaneConfig;
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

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
    let lanes = LaneConfig::default();
    let pc = PcStats::detect_local(&cfg.host);
    let live = read_live_state(cfg.state_path.as_deref());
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
            limit_usd: 0.0,
            tokens_used: 0,
            token_limit: 0,
            lanes: vec![
                LaneUsage {
                    name: "waiting".into(),
                    active: 0,
                    limit: lanes.waiting_limit,
                },
                LaneUsage {
                    name: "llm_api".into(),
                    active: 0,
                    limit: lanes.llm_api,
                },
                LaneUsage {
                    name: "static_scan".into(),
                    active: 0,
                    limit: lanes.static_scan,
                },
                LaneUsage {
                    name: "heavy_build".into(),
                    active: 0,
                    limit: lanes.heavy_build,
                },
                LaneUsage {
                    name: "reviewer".into(),
                    active: 0,
                    limit: lanes.reviewer,
                },
            ],
        },
        pc,
        pending_approvals: Vec::new(),
        recent_errors,
    };

    let mut session = A2uiSession::new();
    for line in config_form_surface(
        "rex64-config",
        lanes.llm_api,
        lanes.static_scan,
        lanes.heavy_build,
        lanes.reviewer,
        snapshot.budget.limit_usd,
    ) {
        let _ = session.apply(&line);
    }

    if let Some(zpath) = &cfg.zword_path
        && zpath.is_file()
    {
        let raw = fs::read_to_string(zpath)?;
        let z: Value = serde_json::from_str(&raw)?;
        let exports: Vec<String> = z
            .get("exports")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let xrefs: Vec<String> = z
            .get("xrefs")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let export_refs: Vec<&str> = exports.iter().map(String::as_str).collect();
        let xref_refs: Vec<&str> = xrefs.iter().map(String::as_str).collect();
        for line in zword_inspection_surface(
            "zword-target",
            z.get("binary_name").and_then(Value::as_str).unwrap_or("binary"),
            z.get("summary").and_then(Value::as_str).unwrap_or(""),
            &export_refs,
            z.get("decompile_snippet").and_then(Value::as_str).unwrap_or(""),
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
  const startPoll = () => {{ if (!pollId) pollId = setInterval(() => {{ if (dock.classList.contains('open')) load(); }}, 5000); }};
  const stopPoll = () => {{ if (pollId) {{ clearInterval(pollId); pollId = 0; }} }};
  const toggle = () => {{ dock.classList.toggle('open'); if (dock.classList.contains('open')) {{ load(); startPoll(); }} else {{ stopPoll(); }} }};
  btn.addEventListener('click', toggle);
  close.addEventListener('click', () => {{ dock.classList.remove('open'); stopPoll(); }});
  refresh.addEventListener('click', load);
  async function load() {{
    try {{
      const res = await fetch('/api/a2ui', {{ cache: 'no-store' }});
      const data = await res.json();
      const s = data.snapshot || {{}};
      const pc = s.pc || {{}};
      const b = s.budget || {{}};
      const parts = [];
      parts.push(`<div class="rex-card"><h3>Status (Truthful Source)</h3><div class="rex-kv">
        <span>Worker</span><span>${{esc(data.source === 'state_file' ? s.run_id : 'IDLE — no worker running')}}</span>
        <span>Threads</span><span>${{esc(pc.logical_threads)}} logical</span>
        <span>Host</span><span>${{esc(pc.host_label)}}</span>
        <span>Budget</span><span>${{b.limit_usd > 0 ? '$' + esc(b.spend_usd) + ' / $' + esc(b.limit_usd) : 'unset (no active job)'}}</span>
        <span>Tokens</span><span>${{b.token_limit > 0 ? esc(b.tokens_used) + ' / ' + esc(b.token_limit) : 'unset (no active job)'}}</span>
      </div></div>`);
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
        let inner = `<div class="rex-card"><h3>A2UI &middot; ${{esc(sf.surfaceId)}}</h3>`;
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
          const profile = Array.isArray(c.profile) ? c.profile.join(', ') : (c.profile ?? '');
          inner += `<div class="rex-kv"><span>LLM</span><span>${{esc(c.max_llm)}}</span><span>Scan</span><span>${{esc(c.max_scan)}}</span><span>Build</span><span>${{esc(c.max_build)}}</span><span>Review</span><span>${{esc(c.max_review)}}</span><span>Budget</span><span>$${{esc(c.budget_usd)}}</span><span>Profile</span><span>${{esc(profile)}}</span></div>`;
        }}
        inner += `</div>`;
        parts.push(inner);
      }}
      body.innerHTML = parts.join('');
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
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.trim().eq_ignore_ascii_case("if-none-match")
        {
            if_none_match = Some(v.trim().trim_matches('"').to_string());
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");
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
                    "usage: sky [--host 127.0.0.1] [--port 8787] [--title NAME] [--plan plan.json] [--state state.json] [--graph graph.json] [--gate result.json] [--zword summary.json] [--cards cards.jsonl] [--assets dir]"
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
}
