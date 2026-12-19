//! Autonomous execution spine tying `ProcessLock`, `SubBerry`, `PeEngine`,
//! `AutoFA`, and live cosmic-viewer artifacts together.
//!
//! Strictly pure Rust (`std`, `anyhow`, `serde`, `serde_json`, `sha2`), zero
//! `unsafe`, zero new crates.
//!
//! Persisted artifacts in `--out-dir` (all written atomically via temp file + rename):
//! - `loop.lock`: cross-process advisory lock (`runtime_ext::ProcessLock`)
//! - `config.json`: limits, budget, profile, and external `control.{pause,cancel,approved}`
//! - `events.jsonl`: durable `subberry::Session` journal (replayable on resume)
//! - `autofa-cards.jsonl`: deduplicated `autofa::FailureCard` bank on real failures
//! - `plan.json`: discovered capability manifest for `/api/plan`
//! - `graph.json`: live capability/check/round status for `/api/graph`
//! - `state.json`: live job/model/progress/events payload for `/api/run`
//! - `zword-summary.json`: latest `{binary_name, summary, exports, decompile_snippet, xrefs}`

use crate::autofa::{
    self, FailureCard, FailureDetector, FaultKind, RunTrace, TraceEvent,
};
use crate::pe_engine::{PeEngine, ZwordConfig};
use crate::runtime_ext::ProcessLock;
use crate::subberry::{
    self, AdmitRequest, Event, LaneConfig, Outcome, Permissions, Port, PortKind, Session,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const LOCK_FILE: &str = "loop.lock";
pub const CONFIG_FILE: &str = "config.json";
pub const EVENTS_FILE: &str = "events.jsonl";
pub const CARDS_FILE: &str = "autofa-cards.jsonl";
pub const PLAN_FILE: &str = "plan.json";
pub const GRAPH_FILE: &str = "graph.json";
pub const STATE_FILE: &str = "state.json";
pub const ZWORD_SUMMARY_FILE: &str = "zword-summary.json";

const DEFAULT_PORT_ID: &str = "pe_decompile";
const DEFAULT_THREAD_ID: &str = "main";
const DEFAULT_SESSION_DEADLINE_OFFSET_MS: i64 = 24 * 60 * 60 * 1_000;
const MAX_SNIPPET_LINES: usize = 60;
const MAX_SNIPPET_CHARS: usize = 4_000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Config & Control
// ---------------------------------------------------------------------------

/// External cooperative control flags written by `sky_server` or `chat`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoopControl {
    #[serde(default, alias = "paused")]
    pub pause: bool,
    #[serde(default, alias = "cancelled")]
    pub cancel: bool,
    #[serde(default)]
    pub approved: bool,
}

/// Persisted `config.json` governing concurrency limits, budget, and control flags.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LoopConfig {
    pub max_llm: usize,
    pub max_scan: usize,
    pub max_build: usize,
    pub max_review: usize,
    pub budget_usd: f64,
    pub require_approval: bool,
    pub profile: Vec<String>,
    #[serde(default)]
    pub control: LoopControl,
}

impl Default for LoopConfig {
    fn default() -> Self {
        let lanes = LaneConfig::default();
        Self {
            max_llm: lanes.llm_api,
            max_scan: lanes.static_scan,
            max_build: lanes.heavy_build,
            max_review: lanes.reviewer,
            budget_usd: 10.0,
            require_approval: true,
            profile: vec!["balanced".to_string()],
            control: LoopControl::default(),
        }
    }
}

impl LoopConfig {
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, &serde_json::to_value(self)?)
    }
}

// ---------------------------------------------------------------------------
// Runtime State & Target Outcomes
// ---------------------------------------------------------------------------

/// Per-target execution status tracked in `LoopState`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TargetStatus {
    Pending,
    Running,
    Passed,
    Failed,
}

/// Persisted summary of a single PE target within a run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetRecord {
    pub target: String,
    pub cap_id: String,
    pub status: TargetStatus,
    pub duration_ms: u64,
    pub call_id: Option<String>,
    pub address: Option<String>,
    pub function_name: Option<String>,
    pub error: Option<String>,
}

/// Top-level run status emitted into `state.json`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoopStatus {
    Idle,
    Running,
    Paused,
    Cancelled,
    Succeeded,
    CompletedWithGaps,
}

impl LoopStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Cancelled => "cancelled",
            Self::Succeeded => "succeeded",
            Self::CompletedWithGaps => "completed_with_gaps",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Cancelled | Self::Succeeded | Self::CompletedWithGaps)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewEvent {
    pub time: String,
    pub stage: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobEvent {
    pub time: String,
    pub phase: String,
    pub message: String,
}

/// Latest `zword-summary.json` shape consumed by `sky_server.rs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ZwordSummary {
    pub binary_name: String,
    pub summary: String,
    pub exports: Vec<String>,
    pub decompile_snippet: String,
    pub xrefs: Vec<String>,
}

/// In-memory aggregate state persisted across live JSON artifacts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopState {
    pub run_id: String,
    pub title: String,
    pub binary_name: String,
    pub binary_sha256: String,
    pub status: LoopStatus,
    pub created_at: String,
    pub updated_at: String,
    pub pause_note: Option<String>,
    pub targets: Vec<TargetRecord>,
    pub events: Vec<ViewEvent>,
    pub job_events: Vec<JobEvent>,
    pub zword_summary: ZwordSummary,
    pub card_count: usize,
    pub session_revision: u64,
}

impl LoopState {
    pub fn new(
        run_id: String,
        title: String,
        binary_name: String,
        binary_sha256: String,
        target_names: &[String],
    ) -> Self {
        let now = now_iso_utc();
        let mut seen = BTreeSet::new();
        let mut targets = Vec::with_capacity(target_names.len());
        for raw in target_names {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cap_id = make_unique_cap_id(trimmed, &mut seen);
            targets.push(TargetRecord {
                target: trimmed.to_string(),
                cap_id,
                status: TargetStatus::Pending,
                duration_ms: 0,
                call_id: None,
                address: None,
                function_name: None,
                error: None,
            });
        }
        Self {
            run_id,
            title,
            binary_name: binary_name.clone(),
            binary_sha256,
            status: LoopStatus::Idle,
            created_at: now.clone(),
            updated_at: now,
            pause_note: None,
            targets,
            events: Vec::new(),
            job_events: Vec::new(),
            zword_summary: ZwordSummary {
                binary_name,
                summary: "Initialized; no targets completed yet".to_string(),
                exports: Vec::new(),
                decompile_snippet: String::new(),
                xrefs: Vec::new(),
            },
            card_count: 0,
            session_revision: 0,
        }
    }

    pub fn passed_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|t| t.status == TargetStatus::Passed)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|t| t.status == TargetStatus::Failed)
            .count()
    }

    pub fn completed_count(&self) -> usize {
        self.passed_count() + self.failed_count()
    }

    pub fn push_event(&mut self, stage: &str, status: &str, phase: &str, message: impl Into<String>) {
        let time = now_iso_utc();
        let msg = message.into();
        self.updated_at = time.clone();
        self.events.push(ViewEvent {
            time: time.clone(),
            stage: stage.to_string(),
            status: status.to_string(),
            message: msg.clone(),
        });
        self.job_events.push(JobEvent {
            time,
            phase: phase.to_string(),
            message: msg,
        });
    }

    /// Build `plan.json` matching `sky_server::build_plan_payload`.
    pub fn to_plan_json(&self) -> Value {
        let caps: Vec<Value> = self
            .targets
            .iter()
            .map(|t| {
                let state_word = match t.status {
                    TargetStatus::Pending => "pending",
                    TargetStatus::Running => "running",
                    TargetStatus::Passed => "passed",
                    TargetStatus::Failed => "failed",
                };
                json!({
                    "id": t.cap_id,
                    "label": t.target,
                    "parent": Value::Null,
                    "description": format!("PE target {} ({state_word})", t.target),
                    "required": true,
                    "surface": "external",
                    "depends_on": [],
                    "files": [self.binary_name],
                    "tokens": 0,
                    "interface": [t.target],
                })
            })
            .collect();

        let manifest_sha256 = if !self.binary_sha256.is_empty() {
            self.binary_sha256.clone()
        } else {
            sha256_hex(
                self.targets
                    .iter()
                    .map(|t| t.target.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
                    .as_bytes(),
            )
        };

        json!({
            "schema_version": 1,
            "name": self.title,
            "goal": format!("Decompile and check PE targets in {}", self.binary_name),
            "manifest_sha256": manifest_sha256,
            "capabilities": caps,
            "locked": [],
            "excluded": [],
            "understanding": {
                "available": false,
                "relations": [],
            }
        })
    }

    /// Build `graph.json` matching `sky_server`, `run-progress.js`, and `run-graph.js`.
    pub fn to_graph_json(&self) -> Value {
        let mut nodes = Vec::with_capacity(self.targets.len());
        let mut checks = Vec::with_capacity(self.targets.len());
        let mut round_checks = serde_json::Map::new();

        for t in &self.targets {
            let check_name = format!("decompile_{}", t.cap_id);
            nodes.push(json!({
                "id": t.cap_id,
                "parent": Value::Null,
                "label": t.target,
                "in_scope": true,
            }));
            checks.push(json!({
                "name": check_name,
                "capabilities": [t.cap_id],
                "group": "retained",
                "baseline": "passed",
                "tests_total": 1,
            }));
            let status = match t.status {
                TargetStatus::Passed => "passed",
                TargetStatus::Failed => "failed",
                TargetStatus::Pending | TargetStatus::Running => "untested",
            };
            round_checks.insert(check_name, json!({ "status": status }));
        }

        let failed = self.failed_count();
        let passed = self.passed_count();
        let total = self.targets.len();
        let all_done = total > 0 && (passed + failed) == total;
        let round_status = if failed > 0 {
            "regressed"
        } else if passed > 0 || all_done {
            "checks_passed"
        } else {
            "pending"
        };

        let rounds = if total == 0 {
            vec![]
        } else {
            vec![json!({
                "id": "r1",
                "complete": all_done,
                "partial_rewrite": true,
                "status": round_status,
                "checks": round_checks,
            })]
        };

        json!({
            "schema_version": 1,
            "available": true,
            "job_id": self.run_id,
            "nodes": nodes,
            "checks": checks,
            "rounds": rounds,
        })
    }

    /// Build `state.json` matching `sky_server.rs`, `run-progress.js`, and `run-dashboard.js`.
    ///
    /// Note: uses `"freeze"` (never `"baseline"`) in `model.stages`, keeps at most
    /// one active stage while running/paused, and populates all required empty
    /// arrays inside `progress.ledger`.
    pub fn to_state_json(&self) -> Value {
        let total = self.targets.len();
        let passed = self.passed_count();
        let failed = self.failed_count();
        let done = passed + failed;

        let stage_defs = json!([
            {"id": "discover", "title": "Discover", "role": "verifier"},
            {"id": "scope", "title": "Select scope", "role": "verifier"},
            {"id": "freeze", "title": "Freeze baseline", "role": "verifier"},
            {"id": "rewrite", "title": "Rewrite", "role": "author"},
            {"id": "verify", "title": "Verify", "role": "verifier"},
            {"id": "deliver", "title": "Deliver", "role": "verifier"}
        ]);

        let (states, current, terminal, paused, rewrite_status, verify_status, deliver_status) =
            match self.status {
                LoopStatus::Idle => (
                    json!(["done", "pending", "pending", "pending", "pending", "pending"]),
                    1usize,
                    false,
                    true,
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::Running => (
                    json!(["done", "done", "done", "running", "pending", "pending"]),
                    3usize,
                    false,
                    false,
                    "running",
                    "pending",
                    "pending",
                ),
                LoopStatus::Paused => (
                    json!(["done", "done", "done", "paused", "pending", "pending"]),
                    3usize,
                    false,
                    true,
                    "paused",
                    "pending",
                    "pending",
                ),
                LoopStatus::Cancelled => (
                    json!(["done", "done", "done", "failed", "pending", "pending"]),
                    3usize,
                    true,
                    false,
                    "cancelled",
                    "pending",
                    "pending",
                ),
                LoopStatus::Succeeded => (
                    json!(["done", "done", "done", "done", "done", "done"]),
                    5usize,
                    true,
                    false,
                    "done",
                    "done",
                    "done",
                ),
                LoopStatus::CompletedWithGaps => (
                    json!(["done", "done", "done", "done", "failed", "done"]),
                    5usize,
                    true,
                    false,
                    "done",
                    "failed",
                    "done",
                ),
            };

        let event_stages: Vec<&str> = {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for ev in &self.events {
                if seen.insert(ev.stage.as_str()) {
                    out.push(ev.stage.as_str());
                }
            }
            out
        };

        let delivery_summary = match self.status {
            LoopStatus::Succeeded => json!({
                "summary": format!("{passed}/{total} targets succeeded with 0 failures")
            }),
            LoopStatus::CompletedWithGaps => json!({
                "summary": format!("{passed}/{total} passed, {failed} failed ({} AutoFA card(s))", self.card_count)
            }),
            LoopStatus::Cancelled => json!({
                "summary": format!("Cancelled after {done}/{total} target(s)")
            }),
            _ => Value::Null,
        };

        let pause_obj = match self.status {
            LoopStatus::Paused => json!({
                "reason": "owner_paused",
                "note": self.pause_note.clone().unwrap_or_else(|| "Paused via control.pause".to_string()),
                "awaiting": []
            }),
            _ => Value::Null,
        };

        let job = json!({
            "id": self.run_id,
            "status": self.status.as_str(),
            "events": self.job_events,
            "pause": pause_obj,
            "delivery": delivery_summary,
        });

        json!({
            "schema_version": 1,
            "run_id": self.run_id,
            "project": self.title,
            "language": "en",
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "stages": {
                "discover": {
                    "status": "done",
                    "summary": format!("{total} target(s) configured for {}", self.binary_name),
                },
                "scope": {
                    "status": if matches!(self.status, LoopStatus::Idle) { "pending" } else { "done" },
                    "summary": format!("{total} target(s) selected"),
                },
                "freeze": {
                    "status": if matches!(self.status, LoopStatus::Idle) { "pending" } else { "done" },
                    "summary": format!("Session journal rev {}", self.session_revision),
                },
                "rewrite": {
                    "status": rewrite_status,
                    "summary": format!("{done}/{total} target(s) processed"),
                },
                "verify": {
                    "status": verify_status,
                    "summary": format!("{passed} passed, {failed} failed"),
                },
                "deliver": {
                    "status": deliver_status,
                    "summary": format!("{} AutoFA card(s) recorded", self.card_count),
                }
            },
            "events": self.events,
            "review": Value::Null,
            "job": job,
            "progress": {
                "capabilities_total": total,
                "capabilities_done": done,
                "counters": {
                    "capabilities_total": total,
                    "capabilities_done": done,
                    "capabilities_verified": passed,
                    "capabilities_failed": failed,
                },
                "freeze": {
                    "checkpoint": if matches!(self.status, LoopStatus::Idle) { Value::Null } else { json!(self.session_revision) },
                },
                "attempts": [],
                "ledger": {
                    "head": [],
                    "candidates": [],
                    "rounds": [],
                    "layers": [],
                    "groups": [],
                    "operations": [],
                    "questions": [],
                    "revisions": [],
                    "flagged_checks": [],
                    "held": [],
                    "writes": [],
                },
            },
            "model": {
                "stages": stage_defs,
                "states": states,
                "current": current,
                "event_stages": event_stages,
                "calls": [],
                "loops": {"repair": 0, "optimization": 0, "performance": 0},
                "terminal": terminal,
                "paused": paused,
            }
        })
    }

    pub fn write_all_artifacts(&self, out_dir: &Path) -> Result<()> {
        fs::create_dir_all(out_dir)
            .with_context(|| format!("failed to create out-dir {}", out_dir.display()))?;
        write_json_atomic(&out_dir.join(PLAN_FILE), &self.to_plan_json())?;
        write_json_atomic(&out_dir.join(GRAPH_FILE), &self.to_graph_json())?;
        write_json_atomic(&out_dir.join(STATE_FILE), &self.to_state_json())?;
        write_json_atomic(
            &out_dir.join(ZWORD_SUMMARY_FILE),
            &serde_json::to_value(&self.zword_summary)?,
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// TargetRunner Abstraction (Real Zword + Fakeable for Unit Tests)
// ---------------------------------------------------------------------------

/// Output returned by a single PE target execution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetOutput {
    pub target: String,
    pub binary_name: String,
    pub function_name: Option<String>,
    pub address: Option<String>,
    pub summary: String,
    pub exports: Vec<String>,
    pub decompile_snippet: String,
    pub xrefs: Vec<String>,
}

/// Strategy trait for executing one target (real `PeEngine` or test double).
pub trait TargetRunner: Sync {
    fn run_target(
        &self,
        binary: &Path,
        target: &str,
    ) -> std::result::Result<TargetOutput, String>;
}

/// Real `PeEngine` runner backed by a persistent `--store` directory so Zword
/// reuses its index across functions.
#[derive(Debug, Clone)]
pub struct ZwordTargetRunner {
    engine: PeEngine,
    cached_exports: Vec<String>,
    include_xrefs: bool,
}

impl ZwordTargetRunner {
    pub fn new(engine: PeEngine, include_xrefs: bool) -> Self {
        Self {
            engine,
            cached_exports: Vec::new(),
            include_xrefs,
        }
    }

    pub fn from_options(
        zword_bin: Option<&Path>,
        store_dir: Option<&Path>,
        include_xrefs: bool,
    ) -> Self {
        let mut cfg = ZwordConfig::resolve(zword_bin);
        if let Some(dir) = store_dir {
            cfg = cfg.with_store_dir(dir.to_path_buf());
        }
        Self::new(PeEngine::new(cfg), include_xrefs)
    }

    pub fn with_exports(mut self, exports: Vec<String>) -> Self {
        self.cached_exports = exports;
        self
    }

    pub fn engine(&self) -> &PeEngine {
        &self.engine
    }
}

impl TargetRunner for ZwordTargetRunner {
    fn run_target(
        &self,
        binary: &Path,
        target: &str,
    ) -> std::result::Result<TargetOutput, String> {
        let dec = self
            .engine
            .decompile_function(binary, target)
            .map_err(|err| err.to_string())?;
        let binary_name = binary
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary")
            .to_string();
        let line_count = dec.lines.len();
        let status_label = dec
            .decompile_status
            .as_deref()
            .or(dec.status.as_deref())
            .unwrap_or("ok");
        let snippet = truncate_snippet(&dec.pseudocode, MAX_SNIPPET_LINES, MAX_SNIPPET_CHARS);
        let mut exports = self.cached_exports.clone();
        if exports.is_empty()
            && let Some(ref name) = dec.function_name
        {
            exports.push(name.clone());
        }
        let xrefs = if self.include_xrefs {
            self.engine
                .xrefs(binary, dec.address.as_deref().unwrap_or(target))
                .map(|xr| {
                    xr.references
                        .iter()
                        .take(16)
                        .map(|r| {
                            r.get("from")
                                .and_then(Value::as_str)
                                .map(|from| format!("{from}->{target}"))
                                .unwrap_or_else(|| r.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let summary = format!(
            "{} ({}): {} line(s) [{}]",
            dec.function_name.as_deref().unwrap_or(target),
            dec.address.as_deref().unwrap_or("?"),
            line_count,
            status_label
        );
        Ok(TargetOutput {
            target: target.to_string(),
            binary_name,
            function_name: dec.function_name,
            address: dec.address,
            summary,
            exports,
            decompile_snippet: snippet,
            xrefs,
        })
    }
}

// ---------------------------------------------------------------------------
// AutoFA Integration
// ---------------------------------------------------------------------------

fn zword_extra_detectors() -> Vec<FailureDetector> {
    vec![FailureDetector {
        id: "det.zword_panic".to_string(),
        name: "Zword Decompiler Panic or Graph Limit".to_string(),
        category: "decompiler".to_string(),
        contains_any: vec![
            "emit_text.rs".to_string(),
            "panicked at".to_string(),
            "rust_begin_unwind".to_string(),
            "graph limit".to_string(),
            "stack overflow".to_string(),
            "panic".to_string(),
        ],
        min_events: 1,
        fault_kind: FaultKind::HarnessFault,
    }]
}

fn record_autofa_failure(
    cards_path: &Path,
    run_id: &str,
    target: &str,
    error_msg: &str,
    duration_ms: u64,
) -> Result<usize> {
    let trace = RunTrace {
        run_id: format!("{run_id}:{target}"),
        passed: false,
        total_cost_usd: 0.0,
        total_turns: 1,
        total_tokens: 0,
        wall_ms: duration_ms,
        expected_baseline_sha256: None,
        observed_baseline_sha256: None,
        events: vec![TraceEvent {
            seq: 1,
            role: "executor".to_string(),
            kind: "error".to_string(),
            tool: Some("zword_decompile".to_string()),
            status: Some("failed".to_string()),
            exit_code: Some(1),
            tokens: 0,
            duration_ms,
            message: error_msg.to_string(),
            artifact_sha256: None,
            metadata: json!({ "target": target }),
        }],
    };
    let report = autofa::analyze_runs(&[trace], &zword_extra_detectors());
    let existing = if cards_path.is_file() {
        autofa::load_cards_jsonl(cards_path).unwrap_or_default()
    } else {
        Vec::new()
    };
    let merged = autofa::merge_cards(&existing, &report.cards);
    autofa::save_cards_jsonl(cards_path, &merged)?;
    Ok(merged.len())
}

// ---------------------------------------------------------------------------
// SubBerry Journal Helpers
// ---------------------------------------------------------------------------

fn open_or_init_session(
    events_path: &Path,
    run_id: &str,
    call_capacity: usize,
) -> Result<Session> {
    let now_ms = subberry::now_epoch_ms();
    if events_path.is_file() {
        let raw = fs::read_to_string(events_path)
            .with_context(|| format!("failed to read {}", events_path.display()))?;
        if !raw.trim().is_empty() {
            let events: Vec<Event> = subberry::events_from_jsonl(&raw)
                .map_err(|e| anyhow!("failed to parse SubBerry journal {}: {e}", events_path.display()))?;
            let mut session = subberry::replay_events(&events)
                .map_err(|e| anyhow!("failed to replay SubBerry journal {}: {e}", events_path.display()))?;
            if session.active && session.accepting_calls && !session.root_deadline.is_expired(now_ms) {
                ensure_port_and_thread(&mut session, now_ms)?;
                return Ok(session);
            }
        }
    }
    let perms = Permissions::allow_only([DEFAULT_PORT_ID]);
    let deadline_ms = now_ms.saturating_add(DEFAULT_SESSION_DEADLINE_OFFSET_MS);
    let mut session = Session::new(
        run_id.to_string(),
        format!("custody-{run_id}"),
        perms,
        deadline_ms,
        call_capacity.max(256),
        10_000,
        now_ms,
    );
    ensure_port_and_thread(&mut session, now_ms)?;
    persist_session_journal(events_path, &session)?;
    Ok(session)
}

fn ensure_port_and_thread(session: &mut Session, now_ms: i64) -> Result<()> {
    if !session.ports.contains_key(DEFAULT_PORT_ID) {
        let port = Port::new(
            DEFAULT_PORT_ID,
            PortKind::Tool,
            "Read-only PE function decompilation via Zword",
            true,
        );
        session
            .register_port(port, now_ms)
            .map_err(|e| anyhow!("register_port failed: {e}"))?;
    }
    if !session.threads.contains_key(DEFAULT_THREAD_ID) {
        session
            .open_thread(DEFAULT_THREAD_ID, None, None, None, now_ms)
            .map_err(|e| anyhow!("open_thread failed: {e}"))?;
    }
    Ok(())
}

fn persist_session_journal(events_path: &Path, session: &Session) -> Result<()> {
    let jsonl = session
        .to_jsonl()
        .map_err(|e| anyhow!("failed to serialize SubBerry journal: {e}"))?;
    write_bytes_atomic(events_path, jsonl.as_bytes())
}

// ---------------------------------------------------------------------------
// Core Autonomous Loop
// ---------------------------------------------------------------------------

/// Options passed to [`run_loop_with_runner`].
#[derive(Debug, Clone)]
pub struct LoopOptions {
    pub binary: PathBuf,
    pub targets: Vec<String>,
    pub out_dir: PathBuf,
    pub title: String,
    pub max_scan: Option<usize>,
    pub budget_usd: Option<f64>,
}

/// Run the autonomous loop under `ProcessLock`, `SubBerry` admission gating,
/// bounded `std::thread::scope` concurrency, automatic `AutoFA` card recording
/// on failure, external `control.pause` / `control.cancel` checks, and atomic
/// live file updates after every single completed target.
pub fn run_loop_with_runner(
    opts: &LoopOptions,
    runner: &(dyn TargetRunner + Sync),
) -> Result<LoopState> {
    fs::create_dir_all(&opts.out_dir)
        .with_context(|| format!("failed to create out-dir {}", opts.out_dir.display()))?;

    let lock_path = opts.out_dir.join(LOCK_FILE);
    let owner = format!("engine-loop-pid-{}", std::process::id());
    let _lock = ProcessLock::try_acquire(&lock_path, "sub-nano-rust-loop", &owner)?
        .ok_or_else(|| {
            anyhow!(
                "another worker already holds {}",
                lock_path.display()
            )
        })?;

    let config_path = opts.out_dir.join(CONFIG_FILE);
    let mut cfg = LoopConfig::load_or_default(&config_path)?;
    if let Some(n) = opts.max_scan {
        cfg.max_scan = n.max(1);
    }
    if let Some(b) = opts.budget_usd
        && b.is_finite()
        && b >= 0.0
    {
        cfg.budget_usd = b;
    }
    cfg.save_atomic(&config_path)?;

    let events_path = opts.out_dir.join(EVENTS_FILE);
    let cards_path = opts.out_dir.join(CARDS_FILE);
    let run_id = format!("loop-{}", now_epoch_ms());
    let binary_name = opts
        .binary
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("binary")
        .to_string();
    let binary_sha256 = sha256_file_optional(&opts.binary);

    let mut session = open_or_init_session(&events_path, &run_id, opts.targets.len().max(16) * 2)?;
    let mut state = LoopState::new(
        run_id.clone(),
        opts.title.clone(),
        binary_name,
        binary_sha256,
        &opts.targets,
    );
    if cards_path.is_file() {
        state.card_count = autofa::load_cards_jsonl(&cards_path)
            .map(|c| c.len())
            .unwrap_or(0);
    }
    state.status = LoopStatus::Running;
    state.session_revision = session.revision;
    state.push_event(
        "discover",
        "done",
        "start",
        format!(
            "Started loop with {} target(s) (max_scan={})",
            state.targets.len(),
            cfg.max_scan.max(1)
        ),
    );
    state.write_all_artifacts(&opts.out_dir)?;

    let mut max_scan = cfg.max_scan.max(1);
    let mut stopped_status: Option<LoopStatus> = None;

    thread::scope(|scope| -> Result<()> {
        let (tx, rx) = mpsc::channel::<(
            usize,
            String,
            String,
            u64,
            std::result::Result<TargetOutput, String>,
        )>();

        let mut next_idx = 0usize;
        let mut in_flight = 0usize;
        let total = state.targets.len();

        loop {
            while stopped_status.is_none() && in_flight < max_scan && next_idx < total {
                // Re-read config.json before starting every single target so external
                // pause / cancel / limit updates take effect cleanly between targets.
                let live_cfg = LoopConfig::load_or_default(&config_path).unwrap_or_else(|_| cfg.clone());
                max_scan = live_cfg.max_scan.max(1);
                if live_cfg.control.cancel {
                    stopped_status = Some(LoopStatus::Cancelled);
                    state.push_event(
                        "rewrite",
                        "cancelled",
                        "cancel",
                        "External control.cancel observed; stopping before next target",
                    );
                    break;
                }
                if live_cfg.control.pause {
                    stopped_status = Some(LoopStatus::Paused);
                    state.pause_note = Some("Paused via config.json control.pause".to_string());
                    state.push_event(
                        "rewrite",
                        "paused",
                        "pause",
                        "External control.pause observed; pausing before next target",
                    );
                    break;
                }
                if in_flight >= max_scan {
                    break;
                }

                let idx = next_idx;
                next_idx += 1;
                let target_name = state.targets[idx].target.clone();
                let now_ms = subberry::now_epoch_ms();
                let req_id = format!("{run_id}-t{idx:04}-{now_ms}");
                let req = AdmitRequest::new(
                    req_id,
                    DEFAULT_THREAD_ID,
                    DEFAULT_PORT_ID,
                    json!({ "target": target_name, "binary": state.binary_name }),
                    now_ms,
                );
                let receipt = session
                    .admit(&req)
                    .map_err(|e| anyhow!("SubBerry admit failed for '{target_name}': {e}"))?;
                session
                    .confirm_dispatch(&receipt.call_id, now_ms)
                    .map_err(|e| anyhow!("SubBerry confirm_dispatch failed for '{target_name}': {e}"))?;
                persist_session_journal(&events_path, &session)?;

                state.targets[idx].status = TargetStatus::Running;
                state.targets[idx].call_id = Some(receipt.call_id.clone());
                state.session_revision = session.revision;
                state.push_event(
                    "rewrite",
                    "running",
                    "dispatch",
                    format!("Dispatched target '{target_name}' (call {})", receipt.call_id),
                );
                state.write_all_artifacts(&opts.out_dir)?;

                let tx_c = tx.clone();
                let binary_path = opts.binary.as_path();
                let call_id = receipt.call_id;
                scope.spawn(move || {
                    let started = Instant::now();
                    let res = runner.run_target(binary_path, &target_name);
                    let dur_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    let _ = tx_c.send((idx, call_id, target_name, dur_ms, res));
                });
                in_flight += 1;
            }

            if in_flight == 0 {
                break;
            }

            let (idx, call_id, target_name, dur_ms, outcome) = rx
                .recv()
                .map_err(|e| anyhow!("worker result channel closed unexpectedly: {e}"))?;
            in_flight -= 1;

            let now_ms = subberry::now_epoch_ms();
            state.targets[idx].duration_ms = dur_ms;

            match outcome {
                Ok(out) => {
                    session
                        .settle_call(
                            &call_id,
                            Outcome::Ok,
                            Some(json!({
                                "target": out.target,
                                "address": out.address,
                                "function_name": out.function_name,
                                "summary": out.summary,
                                "duration_ms": dur_ms,
                            })),
                            None,
                            now_ms,
                        )
                        .map_err(|e| anyhow!("SubBerry settle_call failed for '{target_name}': {e}"))?;
                    state.targets[idx].status = TargetStatus::Passed;
                    state.targets[idx].address = out.address.clone();
                    state.targets[idx].function_name = out.function_name.clone();
                    state.targets[idx].error = None;
                    state.zword_summary = ZwordSummary {
                        binary_name: out.binary_name,
                        summary: out.summary.clone(),
                        exports: out.exports,
                        decompile_snippet: out.decompile_snippet,
                        xrefs: out.xrefs,
                    };
                    state.push_event(
                        "verify",
                        "passed",
                        "complete",
                        format!("Target '{target_name}' passed in {dur_ms}ms"),
                    );
                }
                Err(err_msg) => {
                    let _ = session
                        .record_dispatch_error(&call_id, err_msg.clone(), now_ms)
                        .map_err(|e| {
                            anyhow!("SubBerry record_dispatch_error failed for '{target_name}': {e}")
                        })?;
                    state.targets[idx].status = TargetStatus::Failed;
                    state.targets[idx].error = Some(err_msg.clone());
                    let card_count =
                        record_autofa_failure(&cards_path, &run_id, &target_name, &err_msg, dur_ms)?;
                    state.card_count = card_count;
                    state.push_event(
                        "verify",
                        "failed",
                        "failure",
                        format!("Target '{target_name}' failed: {err_msg}"),
                    );
                }
            }

            // Persist durable SubBerry journal + all live dashboard files atomically after
            // every single completed target.
            persist_session_journal(&events_path, &session)?;
            state.session_revision = session.revision;
            state.write_all_artifacts(&opts.out_dir)?;
        }

        drop(tx);
        Ok(())
    })?;

    state.status = match stopped_status {
        Some(st) => st,
        None => {
            if state.failed_count() > 0 {
                LoopStatus::CompletedWithGaps
            } else {
                LoopStatus::Succeeded
            }
        }
    };
    state.session_revision = session.revision;
    let final_stage = match state.status {
        LoopStatus::Paused | LoopStatus::Cancelled => "rewrite",
        _ => "deliver",
    };
    state.push_event(
        final_stage,
        state.status.as_str(),
        "finish",
        format!(
            "Loop ended with status={}: {}/{} passed, {} failed, {} AutoFA card(s)",
            state.status.as_str(),
            state.passed_count(),
            state.targets.len(),
            state.failed_count(),
            state.card_count
        ),
    );
    persist_session_journal(&events_path, &session)?;
    state.write_all_artifacts(&opts.out_dir)?;
    Ok(state)
}

// ---------------------------------------------------------------------------
// Interactive Front-Door Chat REPL
// ---------------------------------------------------------------------------

/// Context held by the interactive `chat` loop (also directly unit-testable).
pub struct ChatContext {
    pub out_dir: PathBuf,
    pub binary: Option<PathBuf>,
    pub store_dir: Option<PathBuf>,
    pub zword_bin: Option<PathBuf>,
    pub title: String,
}

impl ChatContext {
    pub fn new(
        out_dir: PathBuf,
        binary: Option<PathBuf>,
        store_dir: Option<PathBuf>,
        zword_bin: Option<PathBuf>,
    ) -> Self {
        let title = out_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Sub-REx64")
            .to_string();
        Self {
            out_dir,
            binary,
            store_dir,
            zword_bin,
            title,
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.out_dir.join(CONFIG_FILE)
    }

    pub fn state_path(&self) -> PathBuf {
        self.out_dir.join(STATE_FILE)
    }

    pub fn cards_path(&self) -> PathBuf {
        self.out_dir.join(CARDS_FILE)
    }
}

/// Result of executing one line in the interactive `chat` front door.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReply {
    pub output: String,
    pub exit: bool,
}

/// Execute a single `chat` command without blocking on stdin.
pub fn handle_chat_command(ctx: &mut ChatContext, line: &str) -> Result<ChatReply> {
    let runner = ZwordTargetRunner::from_options(
        ctx.zword_bin.as_deref(),
        ctx.store_dir.as_deref(),
        true,
    );
    handle_chat_command_with_runner(ctx, line, &runner)
}

/// Testable variant of [`handle_chat_command`] accepting any [`TargetRunner`].
pub fn handle_chat_command_with_runner(
    ctx: &mut ChatContext,
    line: &str,
    runner: &(dyn TargetRunner + Sync),
) -> Result<ChatReply> {
    fs::create_dir_all(&ctx.out_dir)
        .with_context(|| format!("failed to create out-dir {}", ctx.out_dir.display()))?;

    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(ChatReply {
            output: String::new(),
            exit: false,
        });
    }

    let mut parts = trimmed.split_whitespace();
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest: Vec<&str> = parts.collect();

    match cmd.as_str() {
        "help" | "?" => Ok(ChatReply {
            output: [
                "Commands:",
                "  help                    Show this help",
                "  status                  Show live run status from state.json",
                "  limits                  Show config.json limits and control flags",
                "  set <key> <val>         Update config.json (max_llm, max_scan, max_build, max_review, budget_usd, require_approval, profile)",
                "  pause                   Set control.pause=true in config.json",
                "  resume                  Clear control.pause and control.cancel",
                "  cancel                  Set control.cancel=true in config.json",
                "  approve                 Set control.approved=true in config.json",
                "  cards                   List AutoFA failure cards",
                "  decompile <fn_or_addr>  Run PE decompile and update live files + AutoFA cards",
                "  quit | exit             Exit chat",
            ]
            .join("\n"),
            exit: false,
        }),
        "quit" | "exit" => Ok(ChatReply {
            output: "bye".to_string(),
            exit: true,
        }),
        "status" => {
            let state_path = ctx.state_path();
            if !state_path.is_file() {
                return Ok(ChatReply {
                    output: format!(
                        "status: idle (no state.json in {})",
                        ctx.out_dir.display()
                    ),
                    exit: false,
                });
            }
            let raw = fs::read_to_string(&state_path)?;
            let val: Value = serde_json::from_str(&raw)?;
            let job_status = val
                .pointer("/job/status")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let total = val
                .pointer("/progress/capabilities_total")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let done = val
                .pointer("/progress/capabilities_done")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let passed = val
                .pointer("/progress/counters/capabilities_verified")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let failed = val
                .pointer("/progress/counters/capabilities_failed")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Ok(ChatReply {
                output: format!(
                    "status: {job_status} ({done}/{total} done, {passed} passed, {failed} failed)"
                ),
                exit: false,
            })
        }
        "limits" => {
            let cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            Ok(ChatReply {
                output: serde_json::to_string_pretty(&cfg)?,
                exit: false,
            })
        }
        "set" => {
            if rest.len() < 2 {
                bail!("usage: set <key> <val>");
            }
            let key = rest[0].to_ascii_lowercase();
            let raw_val = rest[1..].join(" ");
            let mut cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            match key.as_str() {
                "max_llm" => cfg.max_llm = parse_usize_pos(&key, &raw_val)?,
                "max_scan" => cfg.max_scan = parse_usize_pos(&key, &raw_val)?,
                "max_build" => cfg.max_build = parse_usize_pos(&key, &raw_val)?,
                "max_review" => cfg.max_review = parse_usize_pos(&key, &raw_val)?,
                "budget_usd" => {
                    let v: f64 = raw_val
                        .parse()
                        .with_context(|| format!("invalid budget_usd: {raw_val}"))?;
                    ensure!(v.is_finite() && v >= 0.0, "budget_usd must be finite and >= 0");
                    cfg.budget_usd = v;
                }
                "require_approval" => {
                    cfg.require_approval = parse_bool_str(&key, &raw_val)?;
                }
                "profile" => {
                    let items: Vec<String> = raw_val
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    ensure!(!items.is_empty(), "profile must not be empty");
                    cfg.profile = items;
                }
                other => bail!("unknown config key: {other}"),
            }
            cfg.save_atomic(&ctx.config_path())?;
            Ok(ChatReply {
                output: format!("updated {key} = {raw_val}"),
                exit: false,
            })
        }
        "pause" => {
            let mut cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            cfg.control.pause = true;
            cfg.save_atomic(&ctx.config_path())?;
            Ok(ChatReply {
                output: "control.pause = true".to_string(),
                exit: false,
            })
        }
        "resume" => {
            let mut cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            cfg.control.pause = false;
            cfg.control.cancel = false;
            cfg.save_atomic(&ctx.config_path())?;
            Ok(ChatReply {
                output: "control.pause = false, control.cancel = false".to_string(),
                exit: false,
            })
        }
        "cancel" => {
            let mut cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            cfg.control.cancel = true;
            cfg.save_atomic(&ctx.config_path())?;
            Ok(ChatReply {
                output: "control.cancel = true".to_string(),
                exit: false,
            })
        }
        "approve" => {
            let mut cfg = LoopConfig::load_or_default(&ctx.config_path())?;
            cfg.control.approved = true;
            cfg.save_atomic(&ctx.config_path())?;
            Ok(ChatReply {
                output: "control.approved = true".to_string(),
                exit: false,
            })
        }
        "cards" => {
            let cards_path = ctx.cards_path();
            if !cards_path.is_file() {
                return Ok(ChatReply {
                    output: "cards: none recorded".to_string(),
                    exit: false,
                });
            }
            let cards: Vec<FailureCard> = autofa::load_cards_jsonl(&cards_path)?;
            if cards.is_empty() {
                return Ok(ChatReply {
                    output: "cards: none recorded".to_string(),
                    exit: false,
                });
            }
            let lines: Vec<String> = cards
                .iter()
                .map(|c| format!("[{}] {} — {}", c.fault_kind, c.card_id, c.summary))
                .collect();
            Ok(ChatReply {
                output: lines.join("\n"),
                exit: false,
            })
        }
        "decompile" => {
            let target = rest
                .first()
                .ok_or_else(|| anyhow!("usage: decompile <fn_or_addr>"))?;
            let binary = ctx
                .binary
                .clone()
                .ok_or_else(|| anyhow!("no --binary configured for chat session"))?;
            let opts = LoopOptions {
                binary,
                targets: vec![(*target).to_string()],
                out_dir: ctx.out_dir.clone(),
                title: ctx.title.clone(),
                max_scan: Some(1),
                budget_usd: None,
            };
            let state = run_loop_with_runner(&opts, runner)?;
            let rec = state.targets.first();
            let output = match rec {
                Some(r) if r.status == TargetStatus::Passed => {
                    format!(
                        "decompiled {} ({}ms): {}",
                        r.target, r.duration_ms, state.zword_summary.summary
                    )
                }
                Some(r) => {
                    format!(
                        "failed {} ({}ms): {}",
                        r.target,
                        r.duration_ms,
                        r.error.as_deref().unwrap_or("unknown error")
                    )
                }
                None => "no target executed".to_string(),
            };
            Ok(ChatReply {
                output,
                exit: false,
            })
        }
        other => Ok(ChatReply {
            output: format!("unknown command '{other}'; type 'help'"),
            exit: false,
        }),
    }
}

/// Run the interactive stdin/stdout `chat` REPL.
pub fn run_chat_cli(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "usage: sub-nano-rust chat --out-dir <dir> [--binary <PE>] [--store <dir>] [--zword <exe>]"
        );
        return Ok(());
    }
    let out_dir = PathBuf::from(
        cli_value_arg(args, "--out-dir").context("--out-dir is required for chat")?,
    );
    let binary = cli_value_arg(args, "--binary").map(PathBuf::from);
    let store_dir = cli_value_arg(args, "--store").map(PathBuf::from);
    let zword_bin = cli_value_arg(args, "--zword").map(PathBuf::from);

    let mut ctx = ChatContext::new(out_dir, binary, store_dir, zword_bin);
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    writeln!(stdout, "Sub-REx64 chat ready. Type 'help' for commands.")?;
    loop {
        write!(stdout, "rex> ")?;
        stdout.flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        match handle_chat_command(&mut ctx, &line) {
            Ok(reply) => {
                if !reply.output.is_empty() {
                    writeln!(stdout, "{}", reply.output)?;
                }
                if reply.exit {
                    break;
                }
            }
            Err(err) => {
                writeln!(stdout, "error: {err:#}")?;
            }
        }
    }
    Ok(())
}

/// CLI entrypoint for `sub-nano-rust run-loop ...`.
pub fn run_loop_cli(args: &[String]) -> Result<String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(
            "usage: sub-nano-rust run-loop --binary <PE> --targets <fn1,fn2,...> --out-dir <dir> [--store <dir>] [--zword <exe>] [--max-scan N] [--budget-usd F] [--title NAME]"
                .to_string(),
        );
    }
    let binary = PathBuf::from(
        cli_value_arg(args, "--binary").context("--binary is required for run-loop")?,
    );
    let targets_raw =
        cli_value_arg(args, "--targets").context("--targets is required for run-loop")?;
    let targets: Vec<String> = targets_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    ensure!(!targets.is_empty(), "--targets must list at least one function or address");

    let out_dir = PathBuf::from(
        cli_value_arg(args, "--out-dir").context("--out-dir is required for run-loop")?,
    );
    let store_dir = cli_value_arg(args, "--store").map(PathBuf::from);
    let zword_bin = cli_value_arg(args, "--zword").map(PathBuf::from);
    let max_scan = match cli_value_arg(args, "--max-scan") {
        Some(raw) => Some(parse_usize_pos("--max-scan", &raw)?),
        None => None,
    };
    let budget_usd = match cli_value_arg(args, "--budget-usd") {
        Some(raw) => {
            let v: f64 = raw
                .parse()
                .with_context(|| format!("invalid --budget-usd: {raw}"))?;
            ensure!(v.is_finite() && v >= 0.0, "--budget-usd must be finite and >= 0");
            Some(v)
        }
        None => None,
    };
    let title = cli_value_arg(args, "--title").unwrap_or_else(|| {
        binary
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Sub-REx64")
            .to_string()
    });

    let mut runner =
        ZwordTargetRunner::from_options(zword_bin.as_deref(), store_dir.as_deref(), false);
    if let Ok(insp) = runner.engine().inspect(&binary) {
        let exports: Vec<String> = insp
            .exports
            .into_iter()
            .filter_map(|e| e.name)
            .take(64)
            .collect();
        if !exports.is_empty() {
            runner = runner.with_exports(exports);
        }
    }

    let opts = LoopOptions {
        binary,
        targets,
        out_dir,
        title,
        max_scan,
        budget_usd,
    };
    let state = run_loop_with_runner(&opts, &runner)?;
    Ok(serde_json::to_string_pretty(&json!({
        "run_id": state.run_id,
        "status": state.status.as_str(),
        "total": state.targets.len(),
        "passed": state.passed_count(),
        "failed": state.failed_count(),
        "autofa_cards": state.card_count,
        "session_revision": state.session_revision,
        "out_dir": opts.out_dir.to_string_lossy(),
    }))?)
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn cli_value_arg(args: &[String], flag: &str) -> Option<String> {
    for i in 0..args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(flag).and_then(|s| s.strip_prefix('=')) {
            return Some(rest.to_string());
        }
    }
    None
}

fn parse_usize_pos(name: &str, raw: &str) -> Result<usize> {
    let v: usize = raw
        .parse()
        .with_context(|| format!("invalid integer for {name}: {raw}"))?;
    ensure!(v >= 1, "{name} must be >= 1");
    Ok(v)
}

fn parse_bool_str(name: &str, raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(anyhow!("invalid boolean for {name}: {raw}")),
    }
}

fn make_unique_cap_id(raw: &str, seen: &mut BTreeSet<String>) -> String {
    let mut base: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() {
        base = "target".to_string();
    }
    if seen.insert(base.clone()) {
        return base;
    }
    let mut idx = 2usize;
    loop {
        let candidate = format!("{base}_{idx}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

fn truncate_snippet(text: &str, max_lines: usize, max_chars: usize) -> String {
    let joined = text.lines().take(max_lines).collect::<Vec<_>>().join("\n");
    if joined.chars().count() <= max_chars {
        joined
    } else {
        let mut s: String = joined.chars().take(max_chars).collect();
        s.push_str("\n...");
        s
    }
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
    let encoded = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &encoded)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent dir {}", parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.tmp");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp_path)
            .with_context(|| format!("create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temp file {}", tmp_path.display()))?;
        drop(file);
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "atomically rename {} -> {}",
                tmp_path.display(),
                path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn sha256_file_optional(path: &Path) -> String {
    if !path.is_file() {
        return String::new();
    }
    crate::pe_engine::sha256_file(path).unwrap_or_default()
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Format current UTC time as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`) using pure std.
fn now_iso_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeRunner {
        results: BTreeMap<String, std::result::Result<TargetOutput, String>>,
    }

    impl TargetRunner for FakeRunner {
        fn run_target(
            &self,
            _binary: &Path,
            target: &str,
        ) -> std::result::Result<TargetOutput, String> {
            self.results
                .get(target)
                .cloned()
                .unwrap_or_else(|| Err(format!("missing fake target {target}")))
        }
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{stamp}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn loop_runs_targets_writes_live_files_and_autofa_card_on_failure() {
        let out_dir = temp_dir("engine-loop-pass-fail");
        let fake_bin = out_dir.join("sample.dll");
        fs::write(&fake_bin, b"MZfake").expect("write fake bin");

        let mut results = BTreeMap::new();
        results.insert(
            "zAdd".to_string(),
            Ok(TargetOutput {
                target: "zAdd".to_string(),
                binary_name: "sample.dll".to_string(),
                function_name: Some("zAdd".to_string()),
                address: Some("0x180001000".to_string()),
                summary: "zAdd (0x180001000): 3 line(s) [complete]".to_string(),
                exports: vec!["zAdd".to_string()],
                decompile_snippet: "uint64_t zAdd(uint64_t rcx, uint64_t rdx) { return rcx + rdx; }".to_string(),
                xrefs: vec!["0x180002000->zAdd".to_string()],
            }),
        );
        results.insert(
            "zCrash".to_string(),
            Err("thread 'main' panicked at crates/zword/src/emit_text.rs:42:13: graph limit exceeded".to_string()),
        );
        let runner = FakeRunner { results };

        let opts = LoopOptions {
            binary: fake_bin,
            targets: vec!["zAdd".to_string(), "zCrash".to_string()],
            out_dir: out_dir.clone(),
            title: "UnitTest".to_string(),
            max_scan: Some(1),
            budget_usd: Some(5.0),
        };
        let state = run_loop_with_runner(&opts, &runner).expect("run loop");
        assert_eq!(state.status, LoopStatus::CompletedWithGaps);
        assert_eq!(state.passed_count(), 1);
        assert_eq!(state.failed_count(), 1);
        assert!(state.card_count >= 1);

        // 1. events.jsonl is replayable via subberry::replay_events
        let events_raw = fs::read_to_string(out_dir.join(EVENTS_FILE)).expect("read events.jsonl");
        let events = subberry::events_from_jsonl(&events_raw).expect("parse events");
        let replayed = subberry::replay_events(&events).expect("replay events");
        assert_eq!(replayed.revision, state.session_revision);
        assert_eq!(replayed.calls.len(), 2);

        // 2. autofa-cards.jsonl contains real failure card for emit_text.rs panic
        let cards = autofa::load_cards_jsonl(&out_dir.join(CARDS_FILE)).expect("load cards");
        assert!(!cards.is_empty());
        assert!(cards.iter().any(|c| {
            c.detector_id == "det.zword_panic"
                || c.evidence_lines.iter().any(|l| l.contains("emit_text.rs"))
        }));

        // 3. state.json has valid schema, "freeze" (not "baseline"), and all required ledger arrays
        let st_val: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join(STATE_FILE)).expect("read state"))
                .expect("parse state.json");
        assert_eq!(st_val["job"]["status"], "completed_with_gaps");
        let stages = st_val["model"]["stages"].as_array().expect("stages");
        assert!(stages.iter().any(|s| s["id"] == "freeze"));
        assert!(!stages.iter().any(|s| s["id"] == "baseline"));
        let ledger = st_val["progress"]["ledger"].as_object().expect("ledger object");
        for key in [
            "head",
            "candidates",
            "rounds",
            "layers",
            "groups",
            "operations",
            "questions",
            "revisions",
            "flagged_checks",
            "held",
            "writes",
        ] {
            assert!(
                ledger.get(key).is_some_and(Value::is_array),
                "missing or non-array progress.ledger.{key}"
            );
        }
        assert!(st_val["events"][0].get("time").is_some());
        assert!(st_val["events"][0].get("stage").is_some());
        assert!(st_val["events"][0].get("status").is_some());
        assert!(st_val["events"][0].get("message").is_some());
        assert!(st_val["job"]["events"][0].get("time").is_some());
        assert!(st_val["job"]["events"][0].get("phase").is_some());
        assert!(st_val["job"]["events"][0].get("message").is_some());

        // 4. graph.json marks round honestly as "regressed" with partial_rewrite: true
        let gv: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join(GRAPH_FILE)).expect("read graph"))
                .expect("parse graph.json");
        assert_eq!(gv["available"], true);
        assert_eq!(gv["rounds"][0]["partial_rewrite"], true);
        assert_eq!(gv["rounds"][0]["status"], "regressed");

        // 5. plan.json & zword-summary.json are valid JSON with expected fields
        let pv: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join(PLAN_FILE)).expect("read plan"))
                .expect("parse plan.json");
        assert_eq!(pv["capabilities"].as_array().unwrap().len(), 2);

        let zv: Value = serde_json::from_str(
            &fs::read_to_string(out_dir.join(ZWORD_SUMMARY_FILE)).expect("read zword summary"),
        )
        .expect("parse zword-summary.json");
        assert_eq!(zv["binary_name"], "sample.dll");
        assert_eq!(zv["exports"][0], "zAdd");
        assert!(zv["decompile_snippet"].as_str().unwrap().contains("zAdd"));
        assert_eq!(zv["xrefs"][0], "0x180002000->zAdd");

        // Lockfile released cleanly after return
        assert!(!out_dir.join(LOCK_FILE).exists());

        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn loop_respects_external_pause_flag() {
        let out_dir = temp_dir("engine-loop-pause");
        let fake_bin = out_dir.join("app.exe");
        fs::write(&fake_bin, b"MZfake").expect("write fake bin");

        let mut cfg = LoopConfig::default();
        cfg.control.pause = true;
        cfg.save_atomic(&out_dir.join(CONFIG_FILE)).expect("save config");

        let runner = FakeRunner {
            results: BTreeMap::new(),
        };
        let opts = LoopOptions {
            binary: fake_bin,
            targets: vec!["fnA".to_string(), "fnB".to_string()],
            out_dir: out_dir.clone(),
            title: "PauseTest".to_string(),
            max_scan: Some(2),
            budget_usd: None,
        };
        let state = run_loop_with_runner(&opts, &runner).expect("run loop");
        assert_eq!(state.status, LoopStatus::Paused);
        assert_eq!(state.completed_count(), 0);

        let st_val: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join(STATE_FILE)).expect("read state"))
                .expect("parse state.json");
        assert_eq!(st_val["job"]["status"], "paused");
        assert_eq!(st_val["model"]["paused"], true);
        assert!(!out_dir.join(LOCK_FILE).exists());

        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn chat_commands_update_config_and_status() {
        let out_dir = temp_dir("engine-chat-test");
        let fake_bin = out_dir.join("lib.dll");
        fs::write(&fake_bin, b"MZfake").expect("write fake bin");

        let mut ctx = ChatContext::new(out_dir.clone(), Some(fake_bin), None, None);

        let mut results = BTreeMap::new();
        results.insert(
            "foo".to_string(),
            Ok(TargetOutput {
                target: "foo".to_string(),
                binary_name: "lib.dll".to_string(),
                function_name: Some("foo".to_string()),
                address: Some("0x1000".to_string()),
                summary: "foo (0x1000): 2 line(s) [complete]".to_string(),
                exports: vec!["foo".to_string()],
                decompile_snippet: "void foo() {}".to_string(),
                xrefs: vec![],
            }),
        );
        let runner = FakeRunner { results };

        assert!(handle_chat_command_with_runner(&mut ctx, "status", &runner)
            .expect("status")
            .output
            .contains("idle"));

        handle_chat_command_with_runner(&mut ctx, "set max_scan 4", &runner).expect("set max_scan");
        handle_chat_command_with_runner(&mut ctx, "set budget_usd 25.5", &runner).expect("set budget");
        handle_chat_command_with_runner(&mut ctx, "pause", &runner).expect("pause");
        handle_chat_command_with_runner(&mut ctx, "approve", &runner).expect("approve");

        let cfg = LoopConfig::load_or_default(&ctx.config_path()).expect("load cfg");
        assert_eq!(cfg.max_scan, 4);
        assert!((cfg.budget_usd - 25.5).abs() < 1e-9);
        assert!(cfg.control.pause);
        assert!(cfg.control.approved);

        handle_chat_command_with_runner(&mut ctx, "resume", &runner).expect("resume");
        let cfg = LoopConfig::load_or_default(&ctx.config_path()).expect("load cfg");
        assert!(!cfg.control.pause);
        assert!(!cfg.control.cancel);

        let dec = handle_chat_command_with_runner(&mut ctx, "decompile foo", &runner).expect("decompile");
        assert!(dec.output.contains("decompiled foo"));

        let st = handle_chat_command_with_runner(&mut ctx, "status", &runner).expect("status after");
        assert!(st.output.contains("succeeded"));

        let cards = handle_chat_command_with_runner(&mut ctx, "cards", &runner).expect("cards");
        assert!(cards.output.contains("none"));

        let bye = handle_chat_command_with_runner(&mut ctx, "quit", &runner).expect("quit");
        assert!(bye.exit);

        let _ = fs::remove_dir_all(&out_dir);
    }
}
