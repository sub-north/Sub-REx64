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
pub const TARGETS_DIR: &str = "targets";

const DEFAULT_PORT_ID: &str = "pe_decompile";
const DEFAULT_THREAD_ID: &str = "main";
const DEFAULT_SESSION_DEADLINE_OFFSET_MS: i64 = 24 * 60 * 60 * 1_000;
const MAX_SNIPPET_LINES: usize = 200;
const MAX_SNIPPET_CHARS: usize = 16_000;

const SCALER_HISTORY_CAP: usize = 20;
const STALL_THRESHOLD_MS: i64 = 120_000;
const ERROR_WINDOW_SIZE: usize = 6;
const SCALER_MIN_ERROR_SAMPLE: usize = 2;
const SCALER_SCALE_UP_COOLDOWN_DONE: usize = 1;

// AdaptiveScaler AIMD thresholds (pressure -> scale_down, strict headroom -> scale_up).
const SCALER_CPU_HIGH_PCT: f64 = 85.0;
const SCALER_CPU_HEADROOM_PCT: f64 = 70.0;
const SCALER_RAM_HIGH_PCT: f64 = 82.0;
const SCALER_RAM_HEADROOM_PCT: f64 = 72.0;
const SCALER_VRAM_HIGH_PCT: f64 = 85.0;
const SCALER_VRAM_HEADROOM_PCT: f64 = 72.0;
const SCALER_GPU_TEMP_HIGH_C: f64 = 83.0;
const SCALER_GPU_TEMP_HEADROOM_C: f64 = 78.0;
const SCALER_DISK_LOW_GB: f64 = 10.0;
const SCALER_DISK_PAUSE_GB: f64 = 3.0;
const SCALER_DISK_HEADROOM_GB: f64 = 15.0;
const SCALER_ERROR_RATE_HIGH: f64 = 0.50;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_true() -> bool {
    true
}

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
    #[serde(default = "default_true")]
    pub adaptive: bool,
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
            adaptive: true,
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
// Adaptive Scaler & Live Telemetry
// ---------------------------------------------------------------------------

/// Point-in-time host resource snapshot consumed by [`AdaptiveScaler`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ResourceSample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_used_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_total_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_used_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_total_gb: Option<f64>,
}

impl ResourceSample {
    pub fn ram_percent(&self) -> Option<f64> {
        ratio_percent(self.ram_used_gb, self.ram_total_gb)
    }

    pub fn vram_percent(&self) -> Option<f64> {
        ratio_percent(self.vram_used_gb, self.vram_total_gb)
    }
}

fn ratio_percent(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    match (used, total) {
        (Some(u), Some(t)) if u.is_finite() && t.is_finite() && u >= 0.0 && t > 0.0 => {
            Some(((u / t) * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    }
}

/// Sample host telemetry dynamically via `PcStats::detect_local` serialized to JSON.
/// Automatically picks up GPU, VRAM, and disk fields whenever present on `PcStats`.
pub fn sample_from_host() -> ResourceSample {
    let stats = crate::a2ui::PcStats::detect_local("local");
    match serde_json::to_value(stats) {
        Ok(val) => ResourceSample {
            cpu_percent: val.get("cpu_percent").and_then(Value::as_f64),
            ram_used_gb: val.get("ram_used_gb").and_then(Value::as_f64),
            ram_total_gb: val.get("ram_total_gb").and_then(Value::as_f64),
            disk_free_gb: val.get("disk_free_gb").and_then(Value::as_f64),
            gpu_percent: val.get("gpu_percent").and_then(Value::as_f64),
            gpu_temp_c: val.get("gpu_temp_c").and_then(Value::as_f64),
            vram_used_gb: val.get("vram_used_gb").and_then(Value::as_f64),
            vram_total_gb: val.get("vram_total_gb").and_then(Value::as_f64),
        },
        Err(_) => ResourceSample::default(),
    }
}

/// Single recorded decision emitted by [`AdaptiveScaler`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScalerDecision {
    pub at: String,
    pub prev_workers: usize,
    pub next_workers: usize,
    /// One of `"start"`, `"scale_up"`, `"hold"`, `"scale_down"`, `"pause_guard"`.
    pub action: String,
    pub reason: String,
    pub sample: ResourceSample,
}

/// Live scaler snapshot persisted in `state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScalerState {
    pub adaptive: bool,
    pub current_workers: usize,
    pub last_decision: Option<ScalerDecision>,
    pub history: Vec<ScalerDecision>,
}

/// Live per-worker slot state persisted in `state.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerSlot {
    pub slot: usize,
    /// `"idle"` or `"running"`.
    pub status: String,
    #[serde(default)]
    pub cluster: Option<String>,
    pub target: Option<String>,
    pub action: Option<String>,
    pub started_at: Option<String>,
    pub elapsed_ms: u64,
}

/// Live throughput, ETA, and stall telemetry persisted in `state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActivityMetrics {
    pub active_workers: usize,
    pub target_workers: usize,
    pub max_workers: usize,
    pub queued: usize,
    pub in_flight: usize,
    pub done: usize,
    pub failed: usize,
    pub rate_per_min: f64,
    pub eta_seconds: Option<u64>,
    pub last_event_at: Option<String>,
    pub stalled: bool,
}

/// AIMD adaptive concurrency controller with hysteresis, thermal/disk guards,
/// and a rolling error-rate circuit breaker.
///
/// Always starts low at `1` worker when `adaptive == true` so it probes host
/// headroom before scaling up one worker at a time (`+1`) and backing off
/// multiplicatively (`max(1, cur / 2)`) under pressure.
#[derive(Debug, Clone)]
pub struct AdaptiveScaler {
    adaptive: bool,
    max_workers: usize,
    current_workers: usize,
    completed_since_change: usize,
    last_decision: Option<ScalerDecision>,
    history: Vec<ScalerDecision>,
}

impl AdaptiveScaler {
    pub fn new(adaptive: bool, max_workers: usize) -> Self {
        let max_w = max_workers.max(1);
        let start_workers = if adaptive { 1 } else { max_w };
        Self {
            adaptive,
            max_workers: max_w,
            current_workers: start_workers,
            completed_since_change: 0,
            last_decision: None,
            history: Vec::new(),
        }
    }

    pub fn current_workers(&self) -> usize {
        self.current_workers
    }

    pub fn max_workers(&self) -> usize {
        self.max_workers
    }

    pub fn is_adaptive(&self) -> bool {
        self.adaptive
    }

    pub fn set_max_workers(&mut self, max_workers: usize) {
        self.max_workers = max_workers.max(1);
        if !self.adaptive {
            self.current_workers = self.max_workers;
        } else if self.current_workers > self.max_workers {
            self.current_workers = self.max_workers;
        }
    }

    pub fn set_adaptive(&mut self, adaptive: bool) {
        self.adaptive = adaptive;
        if !adaptive {
            self.current_workers = self.max_workers;
        }
    }

    pub fn record_completion(&mut self) {
        self.completed_since_change = self.completed_since_change.saturating_add(1);
    }

    pub fn record_start(&mut self, sample: ResourceSample) -> ScalerDecision {
        let start = self.current_workers;
        let reason = if self.adaptive {
            format!(
                "starting low at {start} worker (max_workers={}) to probe host headroom",
                self.max_workers
            )
        } else {
            format!(
                "adaptive scaling disabled; starting at max_workers={start}"
            )
        };
        let decision = ScalerDecision {
            at: now_iso_utc(),
            prev_workers: start,
            next_workers: start,
            action: "start".to_string(),
            reason,
            sample,
        };
        self.push_decision(decision.clone());
        decision
    }

    /// Evaluate the latest [`ResourceSample`], queue depth, in-flight count, and
    /// optional rolling error rate (supplied when `>= 2` targets have completed).
    pub fn reflect(
        &mut self,
        sample: &ResourceSample,
        queued: usize,
        in_flight: usize,
        recent_err_rate: Option<f64>,
    ) -> ScalerDecision {
        let prev = self.current_workers;

        if !self.adaptive {
            let next = self.max_workers;
            self.current_workers = next;
            let action = if next == prev {
                "hold"
            } else if next > prev {
                "scale_up"
            } else {
                "scale_down"
            };
            let decision = ScalerDecision {
                at: now_iso_utc(),
                prev_workers: prev,
                next_workers: next,
                action: action.to_string(),
                reason: format!("adaptive scaling disabled; pinned at {next} worker(s)"),
                sample: sample.clone(),
            };
            self.push_decision(decision.clone());
            return decision;
        }

        // 1. Critical disk pause guard (< 3 GB free).
        if let Some(disk_free) = sample.disk_free_gb
            && disk_free.is_finite()
            && disk_free < SCALER_DISK_PAUSE_GB
        {
            self.current_workers = 0;
            self.completed_since_change = 0;
            let decision = ScalerDecision {
                at: now_iso_utc(),
                prev_workers: prev,
                next_workers: 0,
                action: "pause_guard".to_string(),
                reason: format!(
                    "disk critically low ({disk_free:.1} GB free < {SCALER_DISK_PAUSE_GB:.1} GB guard); pausing"
                ),
                sample: sample.clone(),
            };
            self.push_decision(decision.clone());
            return decision;
        }

        // 2. Pressure checks -> multiplicative decrease (`max(1, cur / 2)`).
        let mut pressures = Vec::new();
        if let Some(cpu) = sample.cpu_percent
            && cpu.is_finite()
            && cpu > SCALER_CPU_HIGH_PCT
        {
            pressures.push(format!("CPU {cpu:.1}% > {SCALER_CPU_HIGH_PCT:.0}%"));
        }
        if let Some(ram_pct) = sample.ram_percent()
            && ram_pct > SCALER_RAM_HIGH_PCT
        {
            pressures.push(format!("RAM {ram_pct:.1}% > {SCALER_RAM_HIGH_PCT:.0}%"));
        }
        if let Some(vram_pct) = sample.vram_percent()
            && vram_pct > SCALER_VRAM_HIGH_PCT
        {
            pressures.push(format!("VRAM {vram_pct:.1}% > {SCALER_VRAM_HIGH_PCT:.0}%"));
        }
        if let Some(gpu_temp) = sample.gpu_temp_c
            && gpu_temp.is_finite()
            && gpu_temp > SCALER_GPU_TEMP_HIGH_C
        {
            pressures.push(format!(
                "GPU temp {gpu_temp:.0}C > {SCALER_GPU_TEMP_HIGH_C:.0}C"
            ));
        }
        if let Some(disk_free) = sample.disk_free_gb
            && disk_free.is_finite()
            && disk_free < SCALER_DISK_LOW_GB
        {
            pressures.push(format!(
                "disk free {disk_free:.1} GB < {SCALER_DISK_LOW_GB:.0} GB"
            ));
        }
        if let Some(err_rate) = recent_err_rate
            && err_rate.is_finite()
            && err_rate > SCALER_ERROR_RATE_HIGH
        {
            pressures.push(format!(
                "error rate {:.0}% > {:.0}%",
                err_rate * 100.0,
                SCALER_ERROR_RATE_HIGH * 100.0
            ));
        }

        if !pressures.is_empty() {
            let next = (prev / 2).max(1).min(self.max_workers);
            let reason_detail = pressures.join(", ");
            let (action, reason) = if next < prev {
                self.completed_since_change = 0;
                (
                    "scale_down",
                    format!("scaling down {prev}->{next}: {reason_detail}"),
                )
            } else {
                (
                    "hold",
                    format!("holding at {next} worker(s) under pressure: {reason_detail}"),
                )
            };
            self.current_workers = next;
            let decision = ScalerDecision {
                at: now_iso_utc(),
                prev_workers: prev,
                next_workers: next,
                action: action.to_string(),
                reason,
                sample: sample.clone(),
            };
            self.push_decision(decision.clone());
            return decision;
        }

        // 3. Recover cleanly from a prior pause_guard if disk is no longer critical.
        if prev == 0 {
            let next = 1.min(self.max_workers);
            self.current_workers = next;
            self.completed_since_change = 0;
            let decision = ScalerDecision {
                at: now_iso_utc(),
                prev_workers: 0,
                next_workers: next,
                action: "scale_up".to_string(),
                reason: format!("pressure cleared; resuming at {next} worker(s)"),
                sample: sample.clone(),
            };
            self.push_decision(decision.clone());
            return decision;
        }

        // 4. Strict headroom checks -> additive increase (`+1`).
        let mut blockers = Vec::new();
        if let Some(cpu) = sample.cpu_percent
            && cpu.is_finite()
            && cpu >= SCALER_CPU_HEADROOM_PCT
        {
            blockers.push(format!(
                "CPU {cpu:.1}% >= {SCALER_CPU_HEADROOM_PCT:.0}% headroom"
            ));
        }
        if let Some(ram_pct) = sample.ram_percent()
            && ram_pct >= SCALER_RAM_HEADROOM_PCT
        {
            blockers.push(format!(
                "RAM {ram_pct:.1}% >= {SCALER_RAM_HEADROOM_PCT:.0}% headroom"
            ));
        }
        if let Some(vram_pct) = sample.vram_percent()
            && vram_pct >= SCALER_VRAM_HEADROOM_PCT
        {
            blockers.push(format!(
                "VRAM {vram_pct:.1}% >= {SCALER_VRAM_HEADROOM_PCT:.0}% headroom"
            ));
        }
        if let Some(gpu_temp) = sample.gpu_temp_c
            && gpu_temp.is_finite()
            && gpu_temp >= SCALER_GPU_TEMP_HEADROOM_C
        {
            blockers.push(format!(
                "GPU temp {gpu_temp:.0}C >= {SCALER_GPU_TEMP_HEADROOM_C:.0}C headroom"
            ));
        }
        if let Some(disk_free) = sample.disk_free_gb
            && disk_free.is_finite()
            && disk_free < SCALER_DISK_HEADROOM_GB
        {
            blockers.push(format!(
                "disk free {disk_free:.1} GB < {SCALER_DISK_HEADROOM_GB:.0} GB headroom"
            ));
        }

        let fast_swarm_burst = self.max_workers > 6 && prev == 1 && queued >= 3 && blockers.is_empty();
        let (action, next, reason) = if prev >= self.max_workers {
            (
                "hold",
                self.max_workers,
                format!("holding at max_workers={} (in_flight={in_flight}, queued={queued})", self.max_workers),
            )
        } else if queued <= prev && !fast_swarm_burst {
            (
                "hold",
                prev,
                format!("holding at {prev} worker(s): queued targets ({queued}) <= current workers ({prev})"),
            )
        } else if self.completed_since_change < SCALER_SCALE_UP_COOLDOWN_DONE && !fast_swarm_burst {
            (
                "hold",
                prev,
                format!(
                    "holding at {prev} worker(s): cooldown awaiting >= {SCALER_SCALE_UP_COOLDOWN_DONE} completed target"
                ),
            )
        } else if !blockers.is_empty() {
            (
                "hold",
                prev,
                format!("holding at {prev} worker(s): {}", blockers.join(", ")),
            )
        } else {
            let step = if self.max_workers > 6 {
                if queued >= prev + 4 {
                    4
                } else if queued >= prev + 2 {
                    2
                } else {
                    1
                }
            } else {
                1
            };
            let bumped = (prev + step).min(self.max_workers);
            self.completed_since_change = 0;
            (
                "scale_up",
                bumped,
                format!(
                    "scaling up {prev}->{bumped}: headroom OK (queued={queued}, in_flight={in_flight})"
                ),
            )
        };

        self.current_workers = next;
        let decision = ScalerDecision {
            at: now_iso_utc(),
            prev_workers: prev,
            next_workers: next,
            action: action.to_string(),
            reason,
            sample: sample.clone(),
        };
        self.push_decision(decision.clone());
        decision
    }

    pub fn to_state(&self) -> ScalerState {
        ScalerState {
            adaptive: self.adaptive,
            current_workers: self.current_workers,
            last_decision: self.last_decision.clone(),
            history: self.history.clone(),
        }
    }

    fn push_decision(&mut self, decision: ScalerDecision) {
        self.last_decision = Some(decision.clone());
        self.history.push(decision);
        if self.history.len() > SCALER_HISTORY_CAP {
            let excess = self.history.len() - SCALER_HISTORY_CAP;
            self.history.drain(0..excess);
        }
    }
}

fn rolling_error_rate(recent_outcomes: &[bool]) -> Option<f64> {
    if recent_outcomes.len() < SCALER_MIN_ERROR_SAMPLE {
        return None;
    }
    let failures = recent_outcomes.iter().filter(|&&ok| !ok).count();
    Some(failures as f64 / recent_outcomes.len() as f64)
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
    pub summary: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub cluster: Option<String>,
    #[serde(default)]
    pub hop: usize,
}

fn extract_first_hex_addr(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        let is_0x = bytes[i] == b'0' && bytes[i + 1] == b'x';
        let is_sub = i + 4 < bytes.len() && &bytes[i..i + 4] == b"sub_";
        if is_0x || is_sub {
            let start = if is_0x { i + 2 } else { i + 4 };
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end - start >= 6 {
                return Some(format!("0x{}", &lower[start..end]));
            }
        }
        i += 1;
    }
    None
}

fn parse_target_spec(raw: &str) -> (Option<String>, Option<String>, String) {
    let parts: Vec<&str> = raw.splitn(3, '|').collect();
    if parts.len() == 3 {
        let cluster = Some(parts[0].trim()).filter(|s| !s.is_empty()).map(str::to_string);
        let parent = Some(parts[1].trim()).filter(|s| !s.is_empty()).map(str::to_string);
        let target = parts[2].trim().to_string();
        (cluster, parent, target)
    } else {
        (None, None, raw.trim().to_string())
    }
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
    #[serde(default)]
    pub worker_slots: Vec<WorkerSlot>,
    #[serde(default)]
    pub activity: ActivityMetrics,
    #[serde(default)]
    pub scaler: ScalerState,
    #[serde(skip)]
    pub base_graph: Option<Value>,
    #[serde(skip)]
    pub base_writes: Option<Value>,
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
            let (cluster, parent_id, target_clean) = parse_target_spec(raw);
            if target_clean.is_empty() {
                continue;
            }
            let cap_id = make_unique_cap_id(&target_clean, &mut seen);
            targets.push(TargetRecord {
                target: target_clean,
                cap_id,
                status: TargetStatus::Pending,
                duration_ms: 0,
                call_id: None,
                address: None,
                function_name: None,
                summary: None,
                error: None,
                parent_id,
                cluster,
                hop: 0,
            });
        }
        let queued = targets.len();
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
            worker_slots: Vec::new(),
            activity: ActivityMetrics {
                queued,
                ..ActivityMetrics::default()
            },
            scaler: ScalerState::default(),
            base_graph: None,
            base_writes: None,
        }
    }

    pub fn refresh_activity(
        &mut self,
        active_workers: usize,
        target_workers: usize,
        max_workers: usize,
        queued: usize,
        in_flight: usize,
        run_elapsed_secs: f64,
        last_progress_epoch_ms: i64,
    ) {
        let done = self.completed_count();
        let failed = self.failed_count();
        let rate_per_min = if run_elapsed_secs > 0.05 && done > 0 {
            ((done as f64 / run_elapsed_secs) * 60.0 * 10.0).round() / 10.0
        } else {
            0.0
        };
        let remaining = queued.saturating_add(in_flight);
        let eta_seconds = if remaining == 0 {
            Some(0)
        } else if rate_per_min > 0.0 {
            Some(((remaining as f64 / (rate_per_min / 60.0)).ceil()) as u64)
        } else {
            None
        };
        let stalled = self.status == LoopStatus::Running
            && in_flight > 0
            && now_epoch_ms().saturating_sub(last_progress_epoch_ms) >= STALL_THRESHOLD_MS;
        let last_event_at = self.events.last().map(|e| e.time.clone());

        self.activity = ActivityMetrics {
            active_workers,
            target_workers,
            max_workers,
            queued,
            in_flight,
            done,
            failed,
            rate_per_min,
            eta_seconds,
            last_event_at,
            stalled,
        };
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
                    "parent": t.parent_id,
                    "cluster": t.cluster,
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

    /// Build `graph.json` matching `sky_server`, `run-progress.js`, `run-graph.js`, and `sub-rex64-gpui`.
    /// When `self.base_graph` is provided, merges active & newly crawled cluster stars IN-PLACE
    /// into the full constellation so runs never collapse the map to a single solo dot.
    pub fn to_graph_json(&self) -> Value {
        let mut nodes: Vec<Value> = self
            .base_graph
            .as_ref()
            .and_then(|g| g.get("nodes"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut checks: Vec<Value> = self
            .base_graph
            .as_ref()
            .and_then(|g| g.get("checks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let base_latest_round = self
            .base_graph
            .as_ref()
            .and_then(|g| g.get("rounds"))
            .and_then(Value::as_array)
            .and_then(|a| a.last());
        let mut round_checks = base_latest_round
            .and_then(|r| r.get("checks"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let round_caps = base_latest_round
            .and_then(|r| r.get("capabilities"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        // Track existing IDs & map known hex addresses in `base_graph` to their existing star IDs
        // so re-decompiling an existing star (even a group like `police_cop_car` that owns `0x141105ca0`)
        // updates it IN-PLACE instead of spawning a duplicate child or `Checks: 1 / 2`!
        let mut existing_ids = BTreeSet::new();
        let mut addr_to_existing: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for n in &nodes {
            if let Some(id) = n.get("id").and_then(Value::as_str) {
                existing_ids.insert(id.to_string());
                for field in [
                    Some(id),
                    n.get("label").and_then(Value::as_str),
                    n.get("description").and_then(Value::as_str),
                ]
                .into_iter()
                .flatten()
                {
                    if let Some(addr) = extract_first_hex_addr(field) {
                        addr_to_existing.entry(addr).or_insert_with(|| id.to_string());
                    }
                }
            }
        }

        // First clear stale `active: true` flags left over from any previous run snapshot
        for n in &mut nodes {
            if let Some(obj) = n.as_object_mut() {
                obj.insert("active".into(), json!(false));
            }
        }

        for t in &self.targets {
            let check_name = format!("decompile_{}", t.cap_id);
            let description = t
                .summary
                .clone()
                .or_else(|| t.error.as_ref().map(|e| format!("FAILED: {e}")))
                .unwrap_or_else(|| match t.status {
                    TargetStatus::Running => format!("Active in Zword: {}", t.target),
                    _ => format!("Queued in cluster ({})", t.target),
                });
            let baseline = match t.status {
                TargetStatus::Passed => "passed",
                TargetStatus::Failed => "failed",
                TargetStatus::Pending | TargetStatus::Running => "not_run",
            };
            let status = match t.status {
                TargetStatus::Passed => "passed",
                TargetStatus::Failed => "failed",
                TargetStatus::Pending | TargetStatus::Running => "untested",
            };
            let is_active = t.status == TargetStatus::Running;
            let norm_target = t.target.trim().to_ascii_lowercase();

            // Match existing star in-place:
            // 1) exact `cap_id` already exists in graph, OR
            // 2) `hop == 0` seed whose `parent_id` exists AND already owns `t.target` address, OR
            // 3) any existing node in `base_graph` already owns `norm_target` address!
            let matched_id = if existing_ids.contains(&t.cap_id) {
                Some(t.cap_id.clone())
            } else if let Some(eid) = addr_to_existing.get(&norm_target) {
                Some(eid.clone())
            } else if let Some(ref pid) = t.parent_id
                && t.hop == 0
                && existing_ids.contains(pid)
                && !nodes.iter().any(|n| n.get("parent").and_then(Value::as_str) == Some(pid.as_str()))
            {
                Some(pid.clone())
            } else {
                None
            };

            let target_node_id = if let Some(eid) = matched_id {
                if let Some(existing) = nodes
                    .iter_mut()
                    .find(|n| n.get("id").and_then(Value::as_str) == Some(eid.as_str()))
                    && let Some(obj) = existing.as_object_mut()
                {
                    obj.insert("active".into(), json!(is_active));
                    if let Some(ref cl) = t.cluster {
                        obj.insert("cluster".into(), json!(cl));
                    }
                    if t.summary.is_some() || t.error.is_some() || is_active {
                        obj.insert("description".into(), json!(description));
                    }
                }
                eid
            } else {
                existing_ids.insert(t.cap_id.clone());
                addr_to_existing.insert(norm_target, t.cap_id.clone());
                let label = match (&t.function_name, &t.cluster) {
                    (Some(fn_name), _) => fn_name.clone(),
                    (None, Some(cl)) if t.hop > 0 => format!("{cl}: {}", t.target),
                    _ => t.target.clone(),
                };
                // Guard against self-parenting (`parent == id`)
                let safe_parent = t
                    .parent_id
                    .as_ref()
                    .filter(|p| p.as_str() != t.cap_id.as_str())
                    .cloned();
                nodes.push(json!({
                    "id": t.cap_id,
                    "parent": safe_parent,
                    "cluster": t.cluster,
                    "hop": t.hop,
                    "active": is_active,
                    "label": label,
                    "description": description,
                    "in_scope": true,
                }));
                t.cap_id.clone()
            };

            // Replace any prior `"original"` decompile check for `target_node_id` instead of
            // appending duplicates (prevents `Checks: 1 / 2`, `1 / 3` forever!).
            let mut removed_names = Vec::new();
            checks.retain(|c| {
                let is_orig = c.get("group").and_then(Value::as_str) != Some("retained");
                let hits_target = c
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.len() == 1 && arr[0].as_str() == Some(target_node_id.as_str()));
                if is_orig && hits_target {
                    if let Some(old_name) = c.get("name").and_then(Value::as_str) {
                        removed_names.push(old_name.to_string());
                    }
                    false
                } else {
                    true
                }
            });
            for old in removed_names {
                round_checks.remove(&old);
            }

            checks.push(json!({
                "name": check_name,
                "capabilities": [target_node_id],
                "group": "original",
                "baseline": baseline,
                "tests_total": 1,
            }));
            round_checks.insert(check_name, json!({ "status": status }));
        }

        let failed = self.failed_count();
        let passed = self.passed_count();
        let total = self.targets.len();
        let all_done = total > 0 && (passed + failed) == total;
        let any_base_failed = round_caps
            .values()
            .any(|v| matches!(v.as_str(), Some("failed" | "regressed")));
        let round_status = if failed > 0 || any_base_failed {
            "regressed"
        } else if passed > 0 || all_done {
            "checks_passed"
        } else {
            "pending"
        };

        let rounds = if total == 0 && nodes.is_empty() {
            vec![]
        } else {
            vec![json!({
                "id": "r1",
                "complete": all_done,
                "partial_rewrite": true,
                "status": round_status,
                "checks": round_checks,
                "capabilities": round_caps,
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

        // Honest 6-stage state: `run-loop` performs Discover -> Scope -> Freeze/Decompile.
        // Rewrite, Verify, and Deliver remain honestly `pending` until real Rust rewrites
        // are written and verified.
        let (states, current, terminal, paused, freeze_status, rewrite_status, verify_status, deliver_status) =
            match self.status {
                LoopStatus::Idle => (
                    json!(["done", "pending", "pending", "pending", "pending", "pending"]),
                    1usize,
                    false,
                    true,
                    "pending",
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::Running => (
                    json!(["done", "done", "running", "pending", "pending", "pending"]),
                    2usize,
                    false,
                    false,
                    "running",
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::Paused => (
                    json!(["done", "done", "paused", "pending", "pending", "pending"]),
                    2usize,
                    false,
                    true,
                    "paused",
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::Cancelled => (
                    json!(["done", "done", "failed", "pending", "pending", "pending"]),
                    2usize,
                    true,
                    false,
                    "cancelled",
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::Succeeded => (
                    json!(["done", "done", "done", "pending", "pending", "pending"]),
                    2usize,
                    true,
                    false,
                    "done",
                    "pending",
                    "pending",
                    "pending",
                ),
                LoopStatus::CompletedWithGaps => (
                    json!(["done", "done", "failed", "pending", "pending", "pending"]),
                    2usize,
                    true,
                    false,
                    "failed",
                    "pending",
                    "pending",
                    "pending",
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
                    "status": freeze_status,
                    "summary": format!("{passed}/{total} decompiled, {failed} failed (rev {})", self.session_revision),
                },
                "rewrite": {
                    "status": rewrite_status,
                    "summary": "Awaiting Rust rewrite (0 rewritten)",
                },
                "verify": {
                    "status": verify_status,
                    "summary": "Awaiting rewrite verification (0 verified)",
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
                    "capabilities_decompiled": passed,
                    "capabilities_verified": 0,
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
                    "writes": self.base_writes.clone().unwrap_or_else(|| json!([])),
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
            },
            "worker_slots": self.worker_slots,
            "activity": self.activity,
            "scaler": self.scaler,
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

    fn discover_neighbors(
        &self,
        _binary: &Path,
        _target: &str,
        _per_dir_limit: usize,
    ) -> Vec<String> {
        Vec::new()
    }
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
                            let src = r.get("source").or_else(|| r.get("from")).and_then(Value::as_str);
                            let kind = r.get("kind").and_then(Value::as_str).unwrap_or("ref");
                            let caller_fn = r
                                .pointer("/function/address")
                                .and_then(Value::as_str);
                            match (src, caller_fn) {
                                (Some(s), Some(f)) => format!("{kind} {s} (in {f}) -> {target}"),
                                (Some(s), None) => format!("{kind} {s} -> {target}"),
                                _ => r.to_string(),
                            }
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

    fn discover_neighbors(
        &self,
        binary: &Path,
        target: &str,
        per_dir_limit: usize,
    ) -> Vec<String> {
        self.engine.neighbors(binary, target, per_dir_limit)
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

#[derive(Debug, Clone, Default)]
struct ClusterConfig {
    crawl_depth: usize,
    cluster_max: usize,
    base_graph: Option<Value>,
    base_writes: Option<Value>,
}

/// Public options for running the autonomous Zword loop (CLI or background server thread).
#[derive(Debug, Clone)]
pub struct RunLoopOptions {
    pub binary: PathBuf,
    pub targets: Vec<String>,
    pub out_dir: PathBuf,
    pub title: String,
    pub store_dir: Option<PathBuf>,
    pub zword_bin: Option<PathBuf>,
    pub max_scan: Option<usize>,
    pub budget_usd: Option<f64>,
    pub adaptive: bool,
    pub crawl_depth: usize,
    pub cluster_max: usize,
    pub base_graph: Option<PathBuf>,
    pub base_state: Option<PathBuf>,
}

impl Default for RunLoopOptions {
    fn default() -> Self {
        Self {
            binary: PathBuf::new(),
            targets: Vec::new(),
            out_dir: PathBuf::new(),
            title: "Sub-REx64".to_string(),
            store_dir: None,
            zword_bin: None,
            max_scan: None,
            budget_usd: None,
            adaptive: true,
            crawl_depth: 0,
            cluster_max: 0,
            base_graph: None,
            base_state: None,
        }
    }
}

/// Run the real Zword-backed autonomous loop using [`RunLoopOptions`].
pub fn run_loop(opts: &RunLoopOptions) -> Result<LoopState> {
    fs::create_dir_all(&opts.out_dir)
        .with_context(|| format!("failed to create out-dir {}", opts.out_dir.display()))?;
    let config_path = opts.out_dir.join(CONFIG_FILE);
    let mut cfg = LoopConfig::load_or_default(&config_path)?;
    cfg.adaptive = opts.adaptive;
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

    let runner = ZwordTargetRunner::from_options(
        opts.zword_bin.as_deref(),
        opts.store_dir.as_deref(),
        true,
    );

    let base_graph = opts
        .base_graph
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    let base_writes = opts
        .base_state
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.pointer("/progress/ledger/writes").cloned());

    let cluster_cfg = ClusterConfig {
        crawl_depth: opts.crawl_depth.min(3),
        cluster_max: if opts.crawl_depth > 0 && opts.cluster_max == 0 {
            32
        } else {
            opts.cluster_max
        },
        base_graph,
        base_writes,
    };

    let loop_opts = LoopOptions {
        binary: opts.binary.clone(),
        targets: opts.targets.clone(),
        out_dir: opts.out_dir.clone(),
        title: opts.title.clone(),
        max_scan: opts.max_scan,
        budget_usd: opts.budget_usd,
    };
    run_loop_inner(&loop_opts, &cluster_cfg, &runner, &sample_from_host)
}

/// Background-thread wrapper around [`run_loop`] usable from `sky_server` `/api/loop/start`.
pub fn run_loop_background(opts: RunLoopOptions) -> Result<()> {
    let _ = run_loop(&opts)?;
    Ok(())
}

struct ActiveSlotInfo {
    idx: usize,
    target: String,
    cluster: Option<String>,
    action: String,
    started: Instant,
    started_at: String,
}

type SlotTracker = Option<ActiveSlotInfo>;

fn build_worker_slots(slot_trackers: &[SlotTracker], desired_slots: usize) -> Vec<WorkerSlot> {
    let count = slot_trackers.len().max(desired_slots);
    let mut slots = Vec::with_capacity(count);
    for slot in 0..count {
        match slot_trackers.get(slot).and_then(Option::as_ref) {
            Some(info) => slots.push(WorkerSlot {
                slot,
                status: "running".to_string(),
                cluster: info.cluster.clone(),
                target: Some(info.target.clone()),
                action: Some(info.action.clone()),
                started_at: Some(info.started_at.clone()),
                elapsed_ms: info.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            }),
            None => slots.push(WorkerSlot {
                slot,
                status: "idle".to_string(),
                cluster: None,
                target: None,
                action: None,
                started_at: None,
                elapsed_ms: 0,
            }),
        }
    }
    slots
}

enum WorkerEvent {
    Neighbors {
        idx: usize,
        neighbors: Vec<String>,
    },
    Done {
        idx: usize,
        call_id: String,
        target_name: String,
        dur_ms: u64,
        outcome: std::result::Result<TargetOutput, String>,
    },
}

pub fn run_loop_with_runner(
    opts: &LoopOptions,
    runner: &(dyn TargetRunner + Sync),
) -> Result<LoopState> {
    run_loop_with_runner_and_sampler(opts, runner, &sample_from_host)
}

fn run_loop_with_runner_and_sampler(
    opts: &LoopOptions,
    runner: &(dyn TargetRunner + Sync),
    sampler: &dyn Fn() -> ResourceSample,
) -> Result<LoopState> {
    run_loop_inner(opts, &ClusterConfig::default(), runner, sampler)
}

fn run_loop_inner(
    opts: &LoopOptions,
    cluster_cfg: &ClusterConfig,
    runner: &(dyn TargetRunner + Sync),
    sampler: &dyn Fn() -> ResourceSample,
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

    let max_calls_budget = (opts.targets.len() + cluster_cfg.cluster_max).max(32) * 3;
    let mut session = open_or_init_session(&events_path, &run_id, max_calls_budget)?;
    let mut state = LoopState::new(
        run_id.clone(),
        opts.title.clone(),
        binary_name,
        binary_sha256,
        &opts.targets,
    );
    state.base_graph = cluster_cfg.base_graph.clone();
    state.base_writes = cluster_cfg.base_writes.clone();
    if cards_path.is_file() {
        state.card_count = autofa::load_cards_jsonl(&cards_path)
            .map(|c| c.len())
            .unwrap_or(0);
    }

    let run_started = Instant::now();
    let mut last_progress_epoch_ms = now_epoch_ms();
    let mut scaler = AdaptiveScaler::new(cfg.adaptive, cfg.max_scan.max(1));
    scaler.record_start(sampler());
    let mut slot_trackers: Vec<SlotTracker> = Vec::new();
    let mut recent_outcomes: Vec<bool> = Vec::new();

    state.status = LoopStatus::Running;
    state.session_revision = session.revision;
    state.scaler = scaler.to_state();
    state.worker_slots = build_worker_slots(&slot_trackers, scaler.current_workers());
    state.refresh_activity(
        0,
        scaler.current_workers(),
        scaler.max_workers(),
        state.targets.len(),
        0,
        run_started.elapsed().as_secs_f64(),
        last_progress_epoch_ms,
    );
    state.push_event(
        "discover",
        "done",
        "start",
        format!(
            "Started loop with {} target(s) (start_workers={}, max_scan={}, adaptive={})",
            state.targets.len(),
            scaler.current_workers(),
            scaler.max_workers(),
            scaler.is_adaptive()
        ),
    );
    state.write_all_artifacts(&opts.out_dir)?;

    let mut stopped_status: Option<LoopStatus> = None;

    thread::scope(|scope| -> Result<()> {
        let (tx, rx) = mpsc::channel::<WorkerEvent>();

        let mut next_idx = 0usize;
        let mut in_flight = 0usize;
        let mut discovered_count = 0usize;
        let mut seen_targets: BTreeSet<String> = state
            .targets
            .iter()
            .map(|t| t.target.to_ascii_lowercase())
            .collect();
        let mut seen_caps: BTreeSet<String> = state
            .targets
            .iter()
            .map(|t| t.cap_id.clone())
            .collect();
        if let Some(ref bg) = state.base_graph
            && let Some(arr) = bg.get("nodes").and_then(Value::as_array)
        {
            for n in arr {
                if let Some(id) = n.get("id").and_then(Value::as_str) {
                    seen_caps.insert(id.to_string());
                }
            }
        }
        // Identify base group IDs vs leaf IDs so hop-1 neighbors attach cleanly under the right star
        let base_group_ids: BTreeSet<String> = state
            .base_graph
            .as_ref()
            .and_then(|g| g.get("nodes"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|n| n.get("parent").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        loop {
            if stopped_status.is_none() && next_idx < state.targets.len() {
                let live_cfg =
                    LoopConfig::load_or_default(&config_path).unwrap_or_else(|_| cfg.clone());
                scaler.set_adaptive(live_cfg.adaptive);
                scaler.set_max_workers(live_cfg.max_scan.max(1));

                if live_cfg.control.cancel {
                    stopped_status = Some(LoopStatus::Cancelled);
                    state.push_event(
                        "rewrite",
                        "cancelled",
                        "cancel",
                        "External control.cancel observed; stopping before next target",
                    );
                } else if live_cfg.control.pause {
                    stopped_status = Some(LoopStatus::Paused);
                    state.pause_note = Some("Paused via config.json control.pause".to_string());
                    state.push_event(
                        "rewrite",
                        "paused",
                        "pause",
                        "External control.pause observed; pausing before next target",
                    );
                } else {
                    let queued = state.targets.len().saturating_sub(next_idx);
                    let err_rate = rolling_error_rate(&recent_outcomes);
                    let decision = scaler.reflect(&sampler(), queued, in_flight, err_rate);
                    state.scaler = scaler.to_state();

                    if decision.action == "pause_guard" {
                        stopped_status = Some(LoopStatus::Paused);
                        state.pause_note = Some(decision.reason.clone());
                        state.push_event(
                            "rewrite",
                            "paused",
                            "pause_guard",
                            decision.reason.clone(),
                        );
                    } else if decision.action == "scale_up" || decision.action == "scale_down" {
                        state.push_event(
                            "rewrite",
                            "running",
                            &decision.action,
                            decision.reason.clone(),
                        );
                    }

                    let active_workers = slot_trackers.iter().filter(|s| s.is_some()).count();
                    state.worker_slots = build_worker_slots(
                        &slot_trackers,
                        scaler.current_workers().max(in_flight),
                    );
                    state.refresh_activity(
                        active_workers,
                        scaler.current_workers(),
                        scaler.max_workers(),
                        queued,
                        in_flight,
                        run_started.elapsed().as_secs_f64(),
                        last_progress_epoch_ms,
                    );
                    state.write_all_artifacts(&opts.out_dir)?;
                }
            }

            while stopped_status.is_none()
                && in_flight < scaler.current_workers()
                && next_idx < state.targets.len()
            {
                let live_cfg =
                    LoopConfig::load_or_default(&config_path).unwrap_or_else(|_| cfg.clone());
                scaler.set_adaptive(live_cfg.adaptive);
                scaler.set_max_workers(live_cfg.max_scan.max(1));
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
                if in_flight >= scaler.current_workers() {
                    break;
                }

                let idx = next_idx;
                next_idx += 1;
                let target_name = state.targets[idx].target.clone();
                let target_cluster = state.targets[idx].cluster.clone();
                let target_hop = state.targets[idx].hop;
                let will_crawl = target_hop < cluster_cfg.crawl_depth;
                let now_ms = subberry::now_epoch_ms();
                let req_id = format!("{run_id}-t{idx:04}-{now_ms}");
                let req = AdmitRequest::new(
                    req_id,
                    DEFAULT_THREAD_ID,
                    DEFAULT_PORT_ID,
                    json!({ "target": target_name, "cluster": target_cluster, "binary": state.binary_name }),
                    now_ms,
                );
                let receipt = session
                    .admit(&req)
                    .map_err(|e| anyhow!("SubBerry admit failed for '{target_name}': {e}"))?;
                session
                    .confirm_dispatch(&receipt.call_id, now_ms)
                    .map_err(|e| anyhow!("SubBerry confirm_dispatch failed for '{target_name}': {e}"))?;
                persist_session_journal(&events_path, &session)?;

                let slot_idx = if let Some(pos) = slot_trackers.iter().position(Option::is_none) {
                    pos
                } else {
                    slot_trackers.push(None);
                    slot_trackers.len() - 1
                };
                slot_trackers[slot_idx] = Some(ActiveSlotInfo {
                    idx,
                    target: target_name.clone(),
                    cluster: target_cluster.clone(),
                    action: if will_crawl {
                        "crawl".to_string()
                    } else {
                        "decompile".to_string()
                    },
                    started: Instant::now(),
                    started_at: now_iso_utc(),
                });
                in_flight += 1;

                state.targets[idx].status = TargetStatus::Running;
                state.targets[idx].call_id = Some(receipt.call_id.clone());
                state.session_revision = session.revision;
                state.scaler = scaler.to_state();
                let active_workers = slot_trackers.iter().filter(|s| s.is_some()).count();
                state.worker_slots = build_worker_slots(
                    &slot_trackers,
                    scaler.current_workers().max(in_flight),
                );
                state.refresh_activity(
                    active_workers,
                    scaler.current_workers(),
                    scaler.max_workers(),
                    state.targets.len().saturating_sub(next_idx),
                    in_flight,
                    run_started.elapsed().as_secs_f64(),
                    last_progress_epoch_ms,
                );
                let cluster_tag = target_cluster
                    .as_deref()
                    .map(|c| format!("[{c}] "))
                    .unwrap_or_default();
                state.push_event(
                    "rewrite",
                    "running",
                    "dispatch",
                    format!(
                        "{cluster_tag}Dispatched '{target_name}' on W{slot_idx} (hop {target_hop})"
                    ),
                );
                state.write_all_artifacts(&opts.out_dir)?;

                let tx_c = tx.clone();
                let binary_path = opts.binary.as_path();
                let call_id = receipt.call_id;
                scope.spawn(move || {
                    let started = Instant::now();
                    if will_crawl {
                        let neighbors = runner.discover_neighbors(binary_path, &target_name, 8);
                        let _ = tx_c.send(WorkerEvent::Neighbors { idx, neighbors });
                    }
                    let res = runner.run_target(binary_path, &target_name);
                    let dur_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    let _ = tx_c.send(WorkerEvent::Done {
                        idx,
                        call_id,
                        target_name,
                        dur_ms,
                        outcome: res,
                    });
                });
            }

            if in_flight == 0 {
                break;
            }

            let evt = rx
                .recv()
                .map_err(|e| anyhow!("worker result channel closed unexpectedly: {e}"))?;

            let (idx, call_id, target_name, dur_ms, outcome) = match evt {
                WorkerEvent::Neighbors { idx, neighbors } => {
                    if let Some(Some(info)) = slot_trackers
                        .iter_mut()
                        .find(|entry| matches!(entry, Some(inf) if inf.idx == idx))
                    {
                        info.action = "decompile".to_string();
                    }
                    let parent_cluster = state.targets[idx].cluster.clone();
                    let next_hop = state.targets[idx].hop + 1;
                    // Attach hop-1 neighbors under the group node if seed's parent is a base group,
                    // otherwise under the discovering star's node ID so clusters form true 3D trees!
                    let attach_parent = if state.targets[idx].hop == 0
                        && let Some(ref pid) = state.targets[idx].parent_id
                        && base_group_ids.contains(pid)
                    {
                        Some(pid.clone())
                    } else if state.targets[idx].hop == 0
                        && let Some(ref pid) = state.targets[idx].parent_id
                    {
                        Some(pid.clone())
                    } else {
                        Some(state.targets[idx].cap_id.clone())
                    };

                    let mut added = 0usize;
                    for nb in neighbors {
                        if discovered_count >= cluster_cfg.cluster_max {
                            break;
                        }
                        let norm = nb.trim().to_ascii_lowercase();
                        if norm.is_empty() || !seen_targets.insert(norm.clone()) {
                            continue;
                        }
                        let cap_id = make_unique_cap_id(&norm, &mut seen_caps);
                        state.targets.push(TargetRecord {
                            target: norm,
                            cap_id,
                            status: TargetStatus::Pending,
                            duration_ms: 0,
                            call_id: None,
                            address: None,
                            function_name: None,
                            summary: None,
                            error: None,
                            parent_id: attach_parent.clone(),
                            cluster: parent_cluster.clone(),
                            hop: next_hop,
                        });
                        discovered_count += 1;
                        added += 1;
                    }
                    if added > 0 {
                        let ctag = parent_cluster
                            .as_deref()
                            .map(|c| format!("[{c}] "))
                            .unwrap_or_default();
                        state.push_event(
                            "discover",
                            "running",
                            "crawl",
                            format!(
                                "{ctag}Expanded +{added} neighbor function(s) from {} (cluster total={})",
                                state.targets[idx].target,
                                state.targets.len()
                            ),
                        );
                    }
                    let active_workers = slot_trackers.iter().filter(|s| s.is_some()).count();
                    state.worker_slots = build_worker_slots(
                        &slot_trackers,
                        scaler.current_workers().max(in_flight),
                    );
                    state.refresh_activity(
                        active_workers,
                        scaler.current_workers(),
                        scaler.max_workers(),
                        state.targets.len().saturating_sub(next_idx),
                        in_flight,
                        run_started.elapsed().as_secs_f64(),
                        last_progress_epoch_ms,
                    );
                    state.write_all_artifacts(&opts.out_dir)?;
                    continue;
                }
                WorkerEvent::Done {
                    idx,
                    call_id,
                    target_name,
                    dur_ms,
                    outcome,
                } => (idx, call_id, target_name, dur_ms, outcome),
            };
            in_flight -= 1;
            if let Some(pos) = slot_trackers
                .iter()
                .position(|entry| matches!(entry, Some(inf) if inf.idx == idx))
            {
                slot_trackers[pos] = None;
            }

            let now_ms = subberry::now_epoch_ms();
            last_progress_epoch_ms = now_epoch_ms();
            scaler.record_completion();
            state.targets[idx].duration_ms = dur_ms;

            match outcome {
                Ok(out) => {
                    recent_outcomes.push(true);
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
                    state.targets[idx].summary = Some(out.summary.clone());
                    state.targets[idx].error = None;
                    let target_dir = opts.out_dir.join(TARGETS_DIR);
                    let _ = fs::create_dir_all(&target_dir);
                    let _ = write_json_atomic(
                        &target_dir.join(format!("{}.json", state.targets[idx].cap_id)),
                        &json!({
                            "cap_id": state.targets[idx].cap_id,
                            "target": out.target,
                            "binary_name": out.binary_name,
                            "function_name": out.function_name,
                            "address": out.address,
                            "status": "decompiled",
                            "duration_ms": dur_ms,
                            "summary": out.summary,
                            "decompile_snippet": out.decompile_snippet,
                            "xrefs": out.xrefs,
                        }),
                    );
                    state.zword_summary = ZwordSummary {
                        binary_name: out.binary_name,
                        summary: out.summary.clone(),
                        exports: out.exports,
                        decompile_snippet: out.decompile_snippet,
                        xrefs: out.xrefs,
                    };
                    state.push_event(
                        "freeze",
                        "passed",
                        "decompile",
                        format!("Decompiled '{target_name}' in {dur_ms}ms"),
                    );
                }
                Err(err_msg) => {
                    recent_outcomes.push(false);
                    let _ = session
                        .record_dispatch_error(&call_id, err_msg.clone(), now_ms)
                        .map_err(|e| {
                            anyhow!("SubBerry record_dispatch_error failed for '{target_name}': {e}")
                        })?;
                    state.targets[idx].status = TargetStatus::Failed;
                    state.targets[idx].summary = None;
                    state.targets[idx].error = Some(err_msg.clone());
                    let target_dir = opts.out_dir.join(TARGETS_DIR);
                    let _ = fs::create_dir_all(&target_dir);
                    let _ = write_json_atomic(
                        &target_dir.join(format!("{}.json", state.targets[idx].cap_id)),
                        &json!({
                            "cap_id": state.targets[idx].cap_id,
                            "target": target_name,
                            "status": "failed",
                            "duration_ms": dur_ms,
                            "error": err_msg,
                            "xrefs": [],
                        }),
                    );
                    let card_count =
                        record_autofa_failure(&cards_path, &run_id, &target_name, &err_msg, dur_ms)?;
                    state.card_count = card_count;
                    state.push_event(
                        "freeze",
                        "failed",
                        "failure",
                        format!("Decompile failed for '{target_name}': {err_msg}"),
                    );
                }
            }
            if recent_outcomes.len() > ERROR_WINDOW_SIZE {
                let excess = recent_outcomes.len() - ERROR_WINDOW_SIZE;
                recent_outcomes.drain(0..excess);
            }

            // Persist durable SubBerry journal + all live dashboard files atomically after
            // every single completed target.
            persist_session_journal(&events_path, &session)?;
            state.session_revision = session.revision;
            state.scaler = scaler.to_state();
            let active_workers = slot_trackers.iter().filter(|s| s.is_some()).count();
            state.worker_slots =
                build_worker_slots(&slot_trackers, scaler.current_workers().max(in_flight));
            state.refresh_activity(
                active_workers,
                scaler.current_workers(),
                scaler.max_workers(),
                state.targets.len().saturating_sub(next_idx),
                in_flight,
                run_started.elapsed().as_secs_f64(),
                last_progress_epoch_ms,
            );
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
    state.scaler = scaler.to_state();
    state.worker_slots = build_worker_slots(&slot_trackers, scaler.current_workers());
    let queued_final = state
        .targets
        .iter()
        .filter(|t| t.status == TargetStatus::Pending)
        .count();
    state.refresh_activity(
        0,
        scaler.current_workers(),
        scaler.max_workers(),
        queued_final,
        0,
        run_started.elapsed().as_secs_f64(),
        last_progress_epoch_ms,
    );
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
                "adaptive" => {
                    cfg.adaptive = parse_bool_str(&key, &raw_val)?;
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
            "usage: sub-nano-rust run-loop --binary <PE> --targets <fn1,fn2,...> --out-dir <dir> [--store <dir>] [--zword <exe>] [--max-scan N] [--adaptive [true|false]] [--no-adaptive] [--budget-usd F] [--title NAME]"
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
    let adaptive = parse_adaptive_cli_flag(args)?;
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

    let crawl_depth = match cli_value_arg(args, "--crawl-depth") {
        Some(raw) => raw
            .parse::<usize>()
            .with_context(|| format!("invalid --crawl-depth: {raw}"))?
            .min(3),
        None => 0,
    };
    let cluster_max = match cli_value_arg(args, "--cluster-max") {
        Some(raw) => parse_usize_pos("--cluster-max", &raw)?.min(256),
        None => 0,
    };
    let base_graph = cli_value_arg(args, "--base-graph").map(PathBuf::from);
    let base_state = cli_value_arg(args, "--base-state").map(PathBuf::from);

    let opts = RunLoopOptions {
        binary,
        targets,
        out_dir,
        title,
        store_dir,
        zword_bin,
        max_scan,
        budget_usd,
        adaptive,
        crawl_depth,
        cluster_max,
        base_graph,
        base_state,
    };
    let state = run_loop(&opts)?;
    Ok(serde_json::to_string_pretty(&json!({
        "run_id": state.run_id,
        "status": state.status.as_str(),
        "total": state.targets.len(),
        "passed": state.passed_count(),
        "failed": state.failed_count(),
        "autofa_cards": state.card_count,
        "session_revision": state.session_revision,
        "adaptive": state.scaler.adaptive,
        "final_workers": state.scaler.current_workers,
        "scaler_decisions": state.scaler.history.len(),
        "out_dir": opts.out_dir.to_string_lossy(),
    }))?)
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

pub(crate) fn cli_value_arg(args: &[String], flag: &str) -> Option<String> {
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

fn parse_adaptive_cli_flag(args: &[String]) -> Result<bool> {
    if args.iter().any(|a| a == "--no-adaptive") {
        return Ok(false);
    }
    for i in 0..args.len() {
        if args[i] == "--adaptive" {
            if let Some(next) = args.get(i + 1)
                && !next.starts_with('-')
            {
                return parse_bool_str("--adaptive", next);
            }
            return Ok(true);
        }
        if let Some(rest) = args[i].strip_prefix("--adaptive=") {
            return parse_bool_str("--adaptive", rest);
        }
    }
    Ok(true)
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

pub(crate) fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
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
        let mut last_err = None;
        for attempt in 0..12u64 {
            match fs::rename(&tmp_path, path) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(5 * (attempt + 1)));
                }
            }
        }
        if let Some(e) = last_err {
            return Err(e).with_context(|| {
                format!(
                    "atomically rename {} -> {}",
                    tmp_path.display(),
                    path.display()
                )
            });
        }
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
pub(crate) fn now_iso_utc() -> String {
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

    #[test]
    fn adaptive_scaler_starts_low_scales_up_on_headroom_and_backs_off_on_pressure() {
        let clean = ResourceSample {
            cpu_percent: Some(25.0),
            ram_used_gb: Some(6.0),
            ram_total_gb: Some(16.0), // 37.5%
            disk_free_gb: Some(80.0),
            gpu_percent: Some(15.0),
            gpu_temp_c: Some(54.0),
            vram_used_gb: Some(2.0),
            vram_total_gb: Some(8.0), // 25%
        };

        let mut scaler = AdaptiveScaler::new(true, 4);
        assert_eq!(scaler.current_workers(), 1);
        let start = scaler.record_start(clean.clone());
        assert_eq!(start.action, "start");
        assert_eq!(start.prev_workers, 1);
        assert_eq!(start.next_workers, 1);

        // Cooldown gate: before any completed target, hold at 1.
        let hold_cd = scaler.reflect(&clean, 6, 0, None);
        assert_eq!(hold_cd.action, "hold");
        assert_eq!(hold_cd.next_workers, 1);

        // Clean headroom + 1 completion + queued > cur => scale up 1 -> 2 -> 3.
        scaler.record_completion();
        let up1 = scaler.reflect(&clean, 5, 0, Some(0.0));
        assert_eq!(up1.action, "scale_up");
        assert_eq!(up1.prev_workers, 1);
        assert_eq!(up1.next_workers, 2);

        scaler.record_completion();
        let up2 = scaler.reflect(&clean, 4, 0, Some(0.0));
        assert_eq!(up2.action, "scale_up");
        assert_eq!(up2.prev_workers, 2);
        assert_eq!(up2.next_workers, 3);

        // High RAM => scale down 3 -> 1.
        let high_ram = ResourceSample {
            ram_used_gb: Some(14.5), // 90.6%
            ..clean.clone()
        };
        let dn_ram = scaler.reflect(&high_ram, 4, 1, Some(0.0));
        assert_eq!(dn_ram.action, "scale_down");
        assert_eq!(dn_ram.next_workers, 1);
        assert!(dn_ram.reason.contains("RAM"));

        // Re-climb to 3 to verify remaining back-off triggers individually.
        scaler.record_completion();
        assert_eq!(scaler.reflect(&clean, 4, 0, Some(0.0)).next_workers, 2);
        scaler.record_completion();
        assert_eq!(scaler.reflect(&clean, 4, 0, Some(0.0)).next_workers, 3);

        // High CPU => scale down.
        let high_cpu = ResourceSample {
            cpu_percent: Some(92.0),
            ..clean.clone()
        };
        let dn_cpu = scaler.reflect(&high_cpu, 4, 1, Some(0.0));
        assert_eq!(dn_cpu.action, "scale_down");
        assert!(dn_cpu.reason.contains("CPU"));

        scaler.record_completion();
        assert_eq!(scaler.reflect(&clean, 4, 0, Some(0.0)).next_workers, 2);

        // High GPU temperature => scale down.
        let hot_gpu = ResourceSample {
            gpu_temp_c: Some(86.0),
            ..clean.clone()
        };
        let dn_gpu = scaler.reflect(&hot_gpu, 4, 1, Some(0.0));
        assert_eq!(dn_gpu.action, "scale_down");
        assert!(dn_gpu.reason.contains("GPU temp"));

        scaler.record_completion();
        assert_eq!(scaler.reflect(&clean, 4, 0, Some(0.0)).next_workers, 2);

        // Low disk (< 10 GB) => scale down.
        let low_disk = ResourceSample {
            disk_free_gb: Some(7.5),
            ..clean.clone()
        };
        let dn_disk = scaler.reflect(&low_disk, 4, 1, Some(0.0));
        assert_eq!(dn_disk.action, "scale_down");
        assert!(dn_disk.reason.contains("disk"));

        scaler.record_completion();
        assert_eq!(scaler.reflect(&clean, 4, 0, Some(0.0)).next_workers, 2);

        // High recent error rate (> 50%) => scale down.
        let dn_err = scaler.reflect(&clean, 4, 1, Some(0.75));
        assert_eq!(dn_err.action, "scale_down");
        assert!(dn_err.reason.contains("error rate"));

        // Critical disk (< 3 GB) => pause_guard.
        let critical_disk = ResourceSample {
            disk_free_gb: Some(2.0),
            ..clean
        };
        let guard = scaler.reflect(&critical_disk, 4, 0, Some(0.0));
        assert_eq!(guard.action, "pause_guard");
        assert_eq!(guard.next_workers, 0);
        assert!(guard.reason.contains("disk"));
    }

    #[test]
    fn loop_writes_worker_slots_activity_and_scaler_history() {
        let out_dir = temp_dir("engine-loop-telemetry");
        let fake_bin = out_dir.join("target.dll");
        fs::write(&fake_bin, b"MZfake").expect("write fake bin");

        let target_names = vec!["fn1", "fn2", "fn3", "fn4", "fn5"];
        let mut results = BTreeMap::new();
        for name in &target_names {
            results.insert(
                (*name).to_string(),
                Ok(TargetOutput {
                    target: (*name).to_string(),
                    binary_name: "target.dll".to_string(),
                    function_name: Some((*name).to_string()),
                    address: Some("0x180001000".to_string()),
                    summary: format!("{name}: ok"),
                    exports: vec![(*name).to_string()],
                    decompile_snippet: format!("void {name}() {{}}"),
                    xrefs: vec![],
                }),
            );
        }
        let runner = FakeRunner { results };
        let clean_sample = || ResourceSample {
            cpu_percent: Some(20.0),
            ram_used_gb: Some(4.0),
            ram_total_gb: Some(16.0),
            disk_free_gb: Some(100.0),
            gpu_percent: Some(10.0),
            gpu_temp_c: Some(50.0),
            vram_used_gb: Some(1.0),
            vram_total_gb: Some(8.0),
        };

        let opts = LoopOptions {
            binary: fake_bin,
            targets: target_names.into_iter().map(str::to_string).collect(),
            out_dir: out_dir.clone(),
            title: "TelemetryTest".to_string(),
            max_scan: Some(3),
            budget_usd: Some(5.0),
        };
        let state = run_loop_with_runner_and_sampler(&opts, &runner, &clean_sample)
            .expect("run loop with sampler");
        assert_eq!(state.status, LoopStatus::Succeeded);
        assert_eq!(state.passed_count(), 5);

        let st_val: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join(STATE_FILE)).expect("read state"))
                .expect("parse state.json");

        let slots = st_val["worker_slots"]
            .as_array()
            .expect("worker_slots array");
        assert!(!slots.is_empty());
        assert!(slots.iter().all(|s| {
            s.get("slot").is_some()
                && s.get("status").and_then(Value::as_str) == Some("idle")
                && s.get("elapsed_ms").is_some()
        }));

        let act = st_val["activity"].as_object().expect("activity object");
        for key in [
            "active_workers",
            "target_workers",
            "max_workers",
            "queued",
            "in_flight",
            "done",
            "failed",
            "rate_per_min",
            "eta_seconds",
            "last_event_at",
            "stalled",
        ] {
            assert!(act.contains_key(key), "missing activity.{key}");
        }
        assert_eq!(st_val["activity"]["done"], 5);
        assert_eq!(st_val["activity"]["failed"], 0);
        assert_eq!(st_val["activity"]["queued"], 0);
        assert_eq!(st_val["activity"]["in_flight"], 0);
        assert_eq!(st_val["activity"]["stalled"], false);

        assert_eq!(st_val["scaler"]["adaptive"], true);
        let history = st_val["scaler"]["history"]
            .as_array()
            .expect("scaler.history array");
        assert!(!history.is_empty());
        assert!(history.len() <= SCALER_HISTORY_CAP);
        assert_eq!(history[0]["action"], "start");
        assert_eq!(history[0]["next_workers"], 1);
        assert!(history.iter().any(|d| d["action"] == "scale_up"));

        let _ = fs::remove_dir_all(&out_dir);
    }
}
