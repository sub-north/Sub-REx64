//! Native live review/job controller core.
//!
//! Inspired by the original `execution.py`, `execution_server.py` and `job_runner.py`, this module
//! implements a pragmatic first slice that stays shell-free and non-destructive:
//!
//! - Review directory layout (`review.json`, `state.json`, `events.jsonl`, `jobs/<job_id>/`) with
//!   atomic JSON writes and an append-only JSONL event log.
//! - `ReviewConfig`, `Selection` (schema version 3 with `manifest_sha256`, `retain_percent`,
//!   `locked`, `excluded` and optional `carried`), `ReviewState`, `JobStatus` and `Stage`.
//! - `ReviewService` (create/open a review, submit a selection, current status snapshot, event
//!   log, delegates for step/run/cancel/hold/resume/cleanup) and `JobController` (one review job
//!   backed by `JobStore`/`JobJournal`).
//! - `AgentRunnerSpec` and `invoke_agent_runner`: a bounded, explicit-argv (no shell) external
//!   command invocation with cwd, environment overrides, timeout and captured output hashes.
//! - A deterministic execution loop that drives prepare -> freeze -> rewrite (optional agent
//!   invocation) -> verify (`verification::run_check`/`run_repeated`) -> deliver, persisting
//!   results and artifacts in the job store/journal and syncing the review snapshot.
//! - Structured refusals (`Refusal`/`RefusalError`) for invalid transitions. Terminal states
//!   (`delivered`, `failed`, `cancelled`) are immutable: control calls refuse and never rewrite
//!   `state.json`; only the separate cleanup bookkeeping file/event can be added by cleanup.
//!
//! Deliberately not ported yet: HTTP review server, owner request tickets, multi-worker process
//! supervision, Git worktrees/branches, budgets/tokens, failure repair loops, and the full
//! Python journal/event schema.

use crate::job_runtime::{
    self, ArtifactRef, CheckCounts, JobConfig, JobPhase, JobStage, JobState, JobStore,
    JobWorkspaces, OperationRecord, OperationStatus, atomic_write_json, branch_for_job, read_json,
    sha256_hex, validate_relative_path,
};
use crate::verification::{self, CheckDefinition, Compare, RunOptions};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const REVIEW_SCHEMA_VERSION: u32 = 1;
pub const REVIEW_CONFIG_FILE: &str = "review.json";
pub const REVIEW_STATE_FILE: &str = "state.json";
pub const REVIEW_EVENTS_FILE: &str = "events.jsonl";
pub const REVIEW_JOBS_DIR: &str = "jobs";
pub const REVIEW_CLEANUP_FILE: &str = "cleanup.json";
pub const SELECTION_SCHEMA_VERSION: u32 = 3;
pub const DEFAULT_RETAIN_PERCENT: f64 = 50.0;
pub const DEFAULT_RUNNER_TIMEOUT_SECONDS: f64 = 60.0;
pub const MAX_RUNNER_TIMEOUT_SECONDS: f64 = 3600.0;
pub const MAX_CARRIED_NAMES: usize = 500;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn default_retain_percent() -> f64 {
    DEFAULT_RETAIN_PERCENT
}

fn default_check_repeats() -> u32 {
    1
}

fn default_runner_timeout() -> f64 {
    DEFAULT_RUNNER_TIMEOUT_SECONDS
}

// ---------------------------------------------------------------------------
// Job status and stages
// ---------------------------------------------------------------------------

/// Lifecycle status of a live review job.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Preparing,
    Freezing,
    Rewriting,
    Verifying,
    Delivered,
    Held,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Freezing => "freezing",
            Self::Rewriting => "rewriting",
            Self::Verifying => "verifying",
            Self::Delivered => "delivered",
            Self::Held => "held",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "queued" => Self::Queued,
            "preparing" => Self::Preparing,
            "freezing" => Self::Freezing,
            "rewriting" => Self::Rewriting,
            "verifying" => Self::Verifying,
            "delivered" => Self::Delivered,
            "held" => Self::Held,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    /// Terminal states are immutable: delivered, failed and cancelled.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::Failed | Self::Cancelled)
    }
}

impl fmt::Display for JobStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Detailed stage of a live review job (including the transient `delivering` stage).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Queued,
    Preparing,
    Freezing,
    Rewriting,
    Verifying,
    Delivering,
    Delivered,
    Failed,
    Cancelled,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Freezing => "freezing",
            Self::Rewriting => "rewriting",
            Self::Verifying => "verifying",
            Self::Delivering => "delivering",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "queued" => Self::Queued,
            "preparing" => Self::Preparing,
            "freezing" => Self::Freezing,
            "rewriting" => Self::Rewriting,
            "verifying" => Self::Verifying,
            "delivering" => Self::Delivering,
            "delivered" => Self::Delivered,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

fn status_from_phase(phase: JobPhase) -> JobStatus {
    match phase {
        JobPhase::Queued => JobStatus::Queued,
        JobPhase::Freezing => JobStatus::Freezing,
        JobPhase::Rewriting => JobStatus::Rewriting,
        JobPhase::Verifying | JobPhase::Delivering => JobStatus::Verifying,
        JobPhase::Succeeded | JobPhase::CompletedWithGaps => JobStatus::Delivered,
        JobPhase::Failed => JobStatus::Failed,
        JobPhase::Cancelled => JobStatus::Cancelled,
        JobPhase::Paused => JobStatus::Held,
    }
}

fn stage_from_phase(phase: JobPhase) -> Stage {
    match phase {
        JobPhase::Queued => Stage::Queued,
        JobPhase::Freezing => Stage::Freezing,
        JobPhase::Rewriting => Stage::Rewriting,
        JobPhase::Verifying => Stage::Verifying,
        JobPhase::Delivering => Stage::Delivering,
        JobPhase::Succeeded | JobPhase::CompletedWithGaps => Stage::Delivered,
        JobPhase::Failed => Stage::Failed,
        JobPhase::Cancelled => Stage::Cancelled,
        JobPhase::Paused => Stage::Queued,
    }
}

// ---------------------------------------------------------------------------
// Structured refusals
// ---------------------------------------------------------------------------

/// Structured refusal reason returned by state-transition APIs and embedded in step reports.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<Stage>,
}

impl Refusal {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            stage: None,
        }
    }

    pub fn at(mut self, status: JobStatus, stage: Stage) -> Self {
        self.status = Some(status);
        self.stage = Some(stage);
        self
    }
}

/// Error wrapper that carries a structured `Refusal` (downcastable from `anyhow::Error`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusalError {
    pub refusal: Refusal,
}

impl RefusalError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            refusal: Refusal::new(code, message),
        }
    }

    pub fn code(&self) -> &str {
        &self.refusal.code
    }
}

impl fmt::Display for RefusalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.refusal.code, self.refusal.message)
    }
}

impl std::error::Error for RefusalError {}

// ---------------------------------------------------------------------------
// Canonical JSON and manifest digest
// ---------------------------------------------------------------------------

fn canonicalize_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .into_iter()
                .map(|(key, item)| (key, canonicalize_value(item)))
                .collect();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            let mut sorted = Map::new();
            for (key, item) in entries {
                sorted.insert(key, item);
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_value).collect()),
        other => other,
    }
}

/// Canonical SHA-256 of a JSON value (object keys sorted recursively), matching the planner's
/// `manifest_sha256` digest for a normalized manifest.
pub fn manifest_sha256(manifest: &Value) -> String {
    let canonical = canonicalize_value(manifest.clone());
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    sha256_hex(&bytes)
}

fn validate_sha256_digest(value: &str, label: &str) -> Result<()> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{label} must be a lowercase 64-character SHA-256 digest"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Selection (schema version 3)
// ---------------------------------------------------------------------------

/// Command-free selection choices, mirroring `modes.validate_selection` (schema 3).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Selection {
    pub schema_version: u32,
    pub manifest_sha256: String,
    pub retain_percent: f64,
    pub locked: Vec<String>,
    pub excluded: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried: Vec<String>,
}

fn selection_string_list(value: &Value, label: &str) -> Result<Vec<String>> {
    let items = value
        .as_array()
        .with_context(|| format!("Selection locked/excluded must be lists ({label})"))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .with_context(|| format!("Selection locked/excluded entries must be strings ({label})"))?;
        ensure!(
            !text.trim().is_empty(),
            "Selection locked/excluded entries must not be empty ({label})"
        );
        out.push(text.to_owned());
    }
    Ok(out)
}

impl Selection {
    /// Parse and validate a schema-3 selection JSON value.
    pub fn from_value(value: &Value) -> Result<Self> {
        let object = value
            .as_object()
            .context("Selection must be an object")?;
        let version_ok = matches!(
            object.get("schema_version"),
            Some(Value::Number(number)) if number.as_i64() == Some(SELECTION_SCHEMA_VERSION as i64)
        );
        if !version_ok {
            bail!("Legacy selections require a fresh review; refresh the graph and export a schema-3 selection before starting graph rewriting.");
        }
        const REQUIRED: [&str; 5] = [
            "schema_version",
            "manifest_sha256",
            "retain_percent",
            "locked",
            "excluded",
        ];
        const ALLOWED: [&str; 6] = [
            "schema_version",
            "manifest_sha256",
            "retain_percent",
            "locked",
            "excluded",
            "carried",
        ];
        let mut unknown: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| !ALLOWED.contains(key))
            .collect();
        unknown.sort_unstable();
        let mut missing: Vec<&str> = REQUIRED
            .iter()
            .copied()
            .filter(|key| !object.contains_key(*key))
            .collect();
        missing.sort_unstable();
        if !unknown.is_empty() || !missing.is_empty() {
            let mut parts = Vec::new();
            if !unknown.is_empty() {
                parts.push(format!("unknown {}", unknown.join(", ")));
            }
            if !missing.is_empty() {
                parts.push(format!("missing {}", missing.join(", ")));
            }
            bail!(
                "Invalid selection fields for schema_version: {}",
                parts.join("; ")
            );
        }
        let locked = selection_string_list(&object["locked"], "locked")?;
        let excluded = selection_string_list(&object["excluded"], "excluded")?;
        let carried = match object.get("carried") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                let mut names = Vec::with_capacity(items.len());
                for item in items {
                    let text = item
                        .as_str()
                        .context("Selection carried must be a list of distinct capability ids")?;
                    ensure!(
                        !text.is_empty(),
                        "Selection carried must be a list of distinct capability ids"
                    );
                    ensure!(
                        !names.contains(&text.to_owned()),
                        "Selection carried must be a list of distinct capability ids"
                    );
                    names.push(text.to_owned());
                }
                ensure!(
                    names.len() <= MAX_CARRIED_NAMES,
                    "Selection carried must be a list of distinct capability ids"
                );
                names
            }
            Some(_) => bail!("Selection carried must be a list of distinct capability ids"),
        };
        let manifest_digest = object["manifest_sha256"]
            .as_str()
            .context("Selection manifest_sha256 must be a string")?
            .to_owned();
        validate_sha256_digest(&manifest_digest, "Selection manifest_sha256")?;
        let retain_percent = match object.get("retain_percent") {
            Some(Value::Number(number)) => number
                .as_f64()
                .context("retain_percent must be a finite number between 0 and 100")?,
            _ => bail!("retain_percent must be a finite number between 0 and 100"),
        };
        ensure!(
            retain_percent.is_finite() && (0.0..=100.0).contains(&retain_percent),
            "retain_percent must be a finite number between 0 and 100"
        );
        ensure!(
            retain_percent > 0.0,
            "A rewrite source target must be greater than 0 percent"
        );
        let selection = Self {
            schema_version: SELECTION_SCHEMA_VERSION,
            manifest_sha256: manifest_digest,
            retain_percent,
            locked,
            excluded,
            carried,
        };
        selection.validate()?;
        Ok(selection.normalized())
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SELECTION_SCHEMA_VERSION,
            "Legacy selections require a fresh review; refresh the graph and export a schema-3 selection before starting graph rewriting."
        );
        validate_sha256_digest(&self.manifest_sha256, "Selection manifest_sha256")?;
        ensure!(
            self.retain_percent.is_finite() && (0.0..=100.0).contains(&self.retain_percent),
            "retain_percent must be a finite number between 0 and 100"
        );
        ensure!(
            self.retain_percent > 0.0,
            "A rewrite source target must be greater than 0 percent"
        );
        for (label, list) in [
            ("locked", &self.locked),
            ("excluded", &self.excluded),
        ] {
            for item in list {
                ensure!(
                    !item.trim().is_empty(),
                    "Selection {label} entries must not be empty"
                );
            }
        }
        ensure!(
            self.carried.len() <= MAX_CARRIED_NAMES,
            "Selection carried must be a list of distinct capability ids"
        );
        let mut seen = std::collections::BTreeSet::new();
        for name in &self.carried {
            ensure!(
                !name.is_empty(),
                "Selection carried must be a list of distinct capability ids"
            );
            ensure!(
                seen.insert(name),
                "Selection carried must be a list of distinct capability ids"
            );
        }
        Ok(())
    }

    /// Sort and deduplicate choice lists so equivalent selections fingerprint identically.
    pub fn normalized(&self) -> Self {
        let mut normalized = self.clone();
        normalized.locked.sort();
        normalized.locked.dedup();
        normalized.excluded.sort();
        normalized.excluded.dedup();
        normalized.carried.sort();
        normalized.carried.dedup();
        normalized
    }

    /// Canonical JSON value used for selection fingerprinting.
    pub fn canonical_value(&self) -> Value {
        canonicalize_value(serde_json::to_value(self.normalized()).unwrap_or(Value::Null))
    }

    /// SHA-256 of the canonical selection JSON.
    pub fn fingerprint(&self) -> String {
        let bytes = serde_json::to_vec(&self.canonical_value()).unwrap_or_default();
        sha256_hex(&bytes)
    }

    /// Deterministic job id (32 lowercase hex characters) derived from the selection fingerprint.
    pub fn job_id(&self) -> String {
        self.fingerprint().chars().take(32).collect()
    }
}

// ---------------------------------------------------------------------------
// Agent runner specification and bounded invocation
// ---------------------------------------------------------------------------

/// Bounded external agent runner configuration (explicit argv, no shell).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentRunnerSpec {
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_runner_timeout")]
    pub timeout_seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
}

impl AgentRunnerSpec {
    pub fn new(argv: Vec<String>) -> Self {
        Self {
            argv,
            cwd: None,
            env: BTreeMap::new(),
            timeout_seconds: DEFAULT_RUNNER_TIMEOUT_SECONDS,
            stdin: None,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.argv.is_empty() && !self.argv[0].trim().is_empty(),
            "runner argv must be a non-empty argv list with a non-empty executable"
        );
        ensure!(self.argv.len() <= 128, "runner argv has too many entries");
        for arg in &self.argv {
            ensure!(!arg.contains('\0'), "runner argv must not contain NUL");
        }
        if let Some(cwd) = &self.cwd {
            ensure!(!cwd.trim().is_empty(), "runner cwd must not be empty");
            let path = Path::new(cwd);
            ensure!(
                !path.is_absolute(),
                "runner cwd must be relative to the candidate worktree: {cwd}"
            );
            validate_relative_path(path).with_context(|| format!("invalid runner cwd: {cwd}"))?;
        }
        ensure!(
            self.timeout_seconds.is_finite()
                && self.timeout_seconds > 0.0
                && self.timeout_seconds <= MAX_RUNNER_TIMEOUT_SECONDS,
            "runner timeout_seconds must be greater than 0 and at most {MAX_RUNNER_TIMEOUT_SECONDS} seconds"
        );
        for (key, value) in &self.env {
            ensure!(
                !key.is_empty() && !key.contains('=') && !key.contains('\0'),
                "runner env variable names must be non-empty and not contain '=' or NUL"
            );
            ensure!(
                !value.contains('\0'),
                "runner env value for {key} must not contain NUL"
            );
        }
        Ok(())
    }
}

/// Recorded result of one bounded agent runner invocation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RunnerInvocation {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub status: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub duration_seconds: f64,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
    pub output_truncated: bool,
    pub timed_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enforcement_notices: Vec<String>,
}

/// Run an explicit-argv external command (never through a shell) inside the candidate worktree
/// with bounded output capture, a finite timeout and captured stream hashes.
pub fn invoke_agent_runner(spec: &AgentRunnerSpec, worktree: &Path) -> Result<RunnerInvocation> {
    spec.validate()?;
    ensure!(
        worktree.is_dir(),
        "candidate worktree does not exist: {}",
        worktree.display()
    );
    let cwd = match &spec.cwd {
        Some(relative) => worktree.join(relative),
        None => worktree.to_path_buf(),
    };
    let mut options = RunOptions::new(&cwd);
    options.timeout = std::time::Duration::from_secs_f64(spec.timeout_seconds);
    options.compare = Compare::Output;
    if let Some(stdin) = &spec.stdin {
        options.stdin = Some(stdin.as_bytes().to_vec());
    }
    for (key, value) in &spec.env {
        options.env.insert(key.clone(), value.clone());
    }
    let result = verification::run_command(&spec.argv, &options);
    let status = result.status.as_str().to_owned();
    let passed = result.status.passed();
    let timed_out = result.status == verification::RunStatus::TimedOut;
    Ok(RunnerInvocation {
        argv: spec.argv.clone(),
        cwd,
        status,
        passed,
        exit_code: result.exit_code,
        duration_seconds: result.duration_seconds,
        stdout_sha256: result.stdout.sha256.clone(),
        stderr_sha256: result.stderr.sha256.clone(),
        stdout_bytes: result.stdout.observed_bytes as usize,
        stderr_bytes: result.stderr.observed_bytes as usize,
        output_truncated: result.output_truncated,
        timed_out,
        error: result.error,
        enforcement_notices: result.enforcement_notices,
    })
}

// ---------------------------------------------------------------------------
// Review config, state, cleanup, events
// ---------------------------------------------------------------------------

/// Review configuration persisted atomically as `review.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReviewConfig {
    pub schema_version: u32,
    pub review_id: String,
    pub root: PathBuf,
    pub manifest_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_root: Option<PathBuf>,
    #[serde(default = "default_retain_percent")]
    pub retain_percent: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckDefinition>,
    #[serde(default = "default_check_repeats")]
    pub check_repeats: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<AgentRunnerSpec>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl ReviewConfig {
    pub fn new(root: impl Into<PathBuf>, manifest_sha256: impl Into<String>) -> Self {
        let root = root.into();
        let now = unix_now();
        let review_id = generate_review_id(&root, now);
        Self {
            schema_version: REVIEW_SCHEMA_VERSION,
            review_id,
            root,
            manifest_sha256: manifest_sha256.into(),
            plan_path: None,
            manifest_path: None,
            source_root: None,
            retain_percent: DEFAULT_RETAIN_PERCENT,
            checks: Vec::new(),
            check_repeats: 1,
            runner: None,
            created_at: now,
            extra: BTreeMap::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == REVIEW_SCHEMA_VERSION,
            "review schema_version must be {REVIEW_SCHEMA_VERSION}"
        );
        ensure!(
            !self.review_id.is_empty()
                && self.review_id.len() <= 100
                && self
                    .review_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'),
            "review_id must be 1 to 100 letters, digits, '_' or '-'"
        );
        ensure!(!self.root.as_os_str().is_empty(), "review root must not be empty");
        validate_sha256_digest(&self.manifest_sha256, "manifest_sha256")?;
        ensure!(
            self.retain_percent.is_finite() && (0.0..=100.0).contains(&self.retain_percent),
            "retain_percent must be a finite number between 0 and 100"
        );
        ensure!(
            self.retain_percent > 0.0,
            "A rewrite source target must be greater than 0 percent"
        );
        ensure!(
            (1..=job_runtime::MAX_CHECK_REPEATS).contains(&self.check_repeats),
            "check_repeats must be between 1 and {}",
            job_runtime::MAX_CHECK_REPEATS
        );
        if !self.checks.is_empty() {
            verification::validate_checks(&self.checks)
                .map_err(|error| anyhow!("invalid checks: {error}"))?;
        }
        if let Some(runner) = &self.runner {
            runner.validate()?;
        }
        for (label, path) in [
            ("plan_path", &self.plan_path),
            ("manifest_path", &self.manifest_path),
            ("source_root", &self.source_root),
        ] {
            if let Some(path) = path {
                ensure!(
                    !path.as_os_str().is_empty(),
                    "review {label} must not be empty"
                );
            }
        }
        Ok(())
    }
}

fn generate_review_id(root: &Path, now: u64) -> String {
    let seed = format!(
        "review:{}:{}:{}",
        root.to_string_lossy(),
        now,
        std::process::id()
    );
    sha256_hex(seed.as_bytes()).chars().take(32).collect()
}

/// Cleanup bookkeeping (separate from the immutable terminal job record).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CleanupState {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<u64>,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub retained: Vec<String>,
}

impl Default for CleanupState {
    fn default() -> Self {
        Self {
            state: "not_started".to_owned(),
            released_at: None,
            removed: Vec::new(),
            retained: Vec::new(),
        }
    }
}

/// Materialized snapshot of the review's current job, persisted atomically as `state.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReviewState {
    pub schema_version: u32,
    pub review_id: String,
    pub status: JobStatus,
    pub stage: Stage,
    #[serde(default)]
    pub completed_stages: Vec<Stage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default)]
    pub job_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_dir: Option<PathBuf>,
    #[serde(default)]
    pub step_count: u64,
    #[serde(default)]
    pub check_counts: CheckCounts,
    #[serde(default = "default_check_repeats")]
    pub check_repeats: u32,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_passed: Option<bool>,
    #[serde(default)]
    pub held: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_before_hold: Option<JobStatus>,
    #[serde(default)]
    pub cleanup: CleanupState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl ReviewState {
    pub fn initial(config: &ReviewConfig) -> Self {
        let now = unix_now();
        Self {
            schema_version: REVIEW_SCHEMA_VERSION,
            review_id: config.review_id.clone(),
            status: JobStatus::Queued,
            stage: Stage::Queued,
            completed_stages: Vec::new(),
            selection: None,
            job_id: None,
            job_ids: Vec::new(),
            job_dir: None,
            step_count: 0,
            check_counts: CheckCounts {
                total: config.checks.len(),
                passed: 0,
                failed: 0,
                not_run: config.checks.len(),
            },
            check_repeats: config.check_repeats,
            artifacts: Vec::new(),
            verification_passed: None,
            held: false,
            hold_reason: None,
            status_before_hold: None,
            cleanup: CleanupState::default(),
            last_error: None,
            created_at: now,
            updated_at: now,
            extra: BTreeMap::new(),
        }
    }
}

/// One append-only JSONL review event.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReviewEvent {
    pub seq: u64,
    pub time: u64,
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<Stage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

struct EventLog {
    path: PathBuf,
}

impl EventLog {
    fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn read(&self) -> Result<Vec<ReviewEvent>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&self.path)
            .with_context(|| format!("read event log {}", self.path.display()))?;
        let total_lines = text.lines().count();
        let mut events = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<ReviewEvent>(line) {
                Ok(event) => events.push(event),
                Err(error) => {
                    if index + 1 == total_lines && !text.ends_with('\n') {
                        break;
                    }
                    bail!(
                        "event log {} line {} is not valid JSON: {error}",
                        self.path.display(),
                        index + 1
                    );
                }
            }
        }
        Ok(events)
    }

    fn append(&self, mut event: ReviewEvent) -> Result<ReviewEvent> {
        let existing = self.read()?;
        event.seq = existing.iter().map(|item| item.seq).max().unwrap_or(0) + 1;
        event.time = unix_now();
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create event log directory {}", parent.display()))?;
        }
        let line = serde_json::to_string(&event).context("serialize review event")?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("open event log {}", self.path.display()))?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
        file.sync_data()?;
        Ok(event)
    }
}

pub fn review_config_path(dir: &Path) -> PathBuf {
    dir.join(REVIEW_CONFIG_FILE)
}

pub fn review_state_path(dir: &Path) -> PathBuf {
    dir.join(REVIEW_STATE_FILE)
}

pub fn review_events_path(dir: &Path) -> PathBuf {
    dir.join(REVIEW_EVENTS_FILE)
}

fn ensure_real_directory(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(
            !meta.file_type().is_symlink(),
            "review directory must not be a symbolic link: {}",
            path.display()
        );
        ensure!(
            meta.is_dir(),
            "review directory exists and is not a directory: {}",
            path.display()
        );
        return Ok(());
    }
    fs::create_dir_all(path).with_context(|| format!("create review directory {}", path.display()))
}

fn validate_job_id(job_id: &str) -> Result<()> {
    ensure!(
        !job_id.is_empty()
            && job_id.len() <= 100
            && job_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'),
        "job id must be non-empty letters, digits, '_' or '-'"
    );
    Ok(())
}

/// Actions currently allowed by a status/cleanup pair (advisory, rechecked on each call).
pub fn allowed_actions(status: JobStatus, cleanup: &CleanupState) -> Vec<&'static str> {
    if status.is_terminal() {
        if cleanup.state == "released" {
            Vec::new()
        } else {
            vec!["cleanup"]
        }
    } else if status == JobStatus::Held {
        vec!["resume", "cancel"]
    } else {
        vec!["step", "hold", "cancel"]
    }
}

// ---------------------------------------------------------------------------
// ReviewService
// ---------------------------------------------------------------------------

/// Owner-facing review service over one review directory.
#[derive(Clone, Debug)]
pub struct ReviewService {
    dir: PathBuf,
}

impl ReviewService {
    pub fn init(dir: impl Into<PathBuf>, config: ReviewConfig) -> Result<Self> {
        let dir = dir.into();
        ensure!(
            !dir.as_os_str().is_empty(),
            "review directory must not be empty"
        );
        config.validate()?;
        ensure!(
            !review_config_path(&dir).exists() && !review_state_path(&dir).exists(),
            "review is already initialized: {}",
            dir.display()
        );
        ensure_real_directory(&dir)?;
        let service = Self { dir };
        atomic_write_json(&review_config_path(&service.dir), &config)?;
        let state = ReviewState::initial(&config);
        atomic_write_json(&review_state_path(&service.dir), &state)?;
        fs::create_dir_all(service.jobs_dir())
            .with_context(|| format!("create jobs directory {}", service.jobs_dir().display()))?;
        service.append_event(
            "review_created",
            "review initialized",
            serde_json::json!({
                "review_id": config.review_id,
                "manifest_sha256": config.manifest_sha256,
                "checks": config.checks.len(),
                "runner_configured": config.runner.is_some(),
            }),
        )?;
        Ok(service)
    }

    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        ensure!(
            !dir.as_os_str().is_empty(),
            "review directory must not be empty"
        );
        ensure!(
            review_config_path(dir).exists(),
            "not an initialized review directory (run review-init first): {}",
            dir.display()
        );
        let config: ReviewConfig = read_json(&review_config_path(dir))?;
        config.validate()?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.dir.join(REVIEW_JOBS_DIR)
    }

    pub fn config(&self) -> Result<ReviewConfig> {
        read_json(&review_config_path(&self.dir))
    }

    pub fn state(&self) -> Result<ReviewState> {
        read_json(&review_state_path(&self.dir))
    }

    fn write_state(&self, state: &ReviewState) -> Result<()> {
        atomic_write_json(&review_state_path(&self.dir), state)
    }

    fn event_log(&self) -> EventLog {
        EventLog::new(review_events_path(&self.dir))
    }

    pub fn events(&self) -> Result<Vec<ReviewEvent>> {
        self.event_log().read()
    }

    /// Append one review-level event (no state change).
    pub fn record_event(&self, kind: &str, message: &str, data: Value) -> Result<ReviewEvent> {
        ensure!(!kind.trim().is_empty(), "event kind must not be empty");
        ensure!(!message.trim().is_empty(), "event message must not be empty");
        let state = self.state().ok();
        self.event_log().append(ReviewEvent {
            seq: 0,
            time: 0,
            kind: kind.to_owned(),
            message: message.to_owned(),
            status: state.as_ref().map(|item| item.status),
            stage: state.as_ref().map(|item| item.stage),
            job_id: state.and_then(|item| item.job_id),
            data,
        })
    }

    fn append_event(&self, kind: &str, message: &str, data: Value) -> Result<ReviewEvent> {
        self.record_event(kind, message, data)
    }

    fn refuse_event(
        &self,
        status: JobStatus,
        stage: Stage,
        code: &str,
        message: impl Into<String>,
    ) -> anyhow::Error {
        let message = message.into();
        let refusal = Refusal::new(code, message.clone()).at(status, stage);
        let _ = self.event_log().append(ReviewEvent {
            seq: 0,
            time: 0,
            kind: "refusal".to_owned(),
            message: message.clone(),
            status: Some(status),
            stage: Some(stage),
            job_id: None,
            data: serde_json::json!({"code": code}),
        });
        RefusalError { refusal }.into()
    }

    /// Validate a selection against the review's fixed manifest and start (or return) its job.
    pub fn submit(&self, selection: &Selection) -> Result<JobController> {
        let config = self.config()?;
        let mut state = self.state()?;
        if let Err(error) = selection.validate() {
            return Err(self.refuse_event(
                state.status,
                state.stage,
                "selection_invalid",
                format!("{error:#}"),
            ));
        }
        if selection.manifest_sha256 != config.manifest_sha256 {
            return Err(self.refuse_event(
                state.status,
                state.stage,
                "selection_manifest_mismatch",
                "Selection manifest hash does not match the owner's fixed review",
            ));
        }
        let normalized = selection.normalized();
        let job_id = normalized.job_id();
        let job_dir = self.jobs_dir().join(&job_id);
        let existing = job_dir.join(job_runtime::CONFIG_FILE).exists();
        if existing {
            let controller = JobController::open_with_review(&job_dir, &self.dir)?;
            let changed = state.job_id.as_deref() != Some(job_id.as_str());
            if changed {
                state.job_id = Some(job_id.clone());
                state.job_dir = Some(job_dir.clone());
                state.selection = Some(normalized.clone());
                if !state.job_ids.contains(&job_id) {
                    state.job_ids.push(job_id.clone());
                }
                state.updated_at = unix_now();
                self.write_state(&state)?;
            }
            controller.sync_review()?;
            self.append_event(
                "selection_resubmitted",
                &format!("existing job {job_id} for this selection"),
                serde_json::json!({"job_id": job_id, "manifest_sha256": normalized.manifest_sha256}),
            )?;
            return Ok(controller);
        }
        fs::create_dir_all(self.jobs_dir())
            .with_context(|| format!("create jobs directory {}", self.jobs_dir().display()))?;
        let mut job_config = JobConfig::new(
            job_id.clone(),
            &config.root,
            &job_dir,
            branch_for_job(&job_id)?,
            String::new(),
        );
        job_config.strategy = if config.runner.is_some() {
            "controller".to_owned()
        } else {
            "fixed".to_owned()
        };
        job_config.selection = serde_json::to_value(&normalized)?;
        job_config.checks = config.checks.clone();
        job_config.check_repeats = config.check_repeats;
        job_config
            .extra
            .insert("review_id".to_owned(), serde_json::json!(config.review_id));
        job_config
            .extra
            .insert("live".to_owned(), serde_json::json!(true));
        job_config.extra.insert(
            "selection_sha256".to_owned(),
            serde_json::json!(normalized.fingerprint()),
        );
        if let Some(runner) = &config.runner {
            job_config
                .extra
                .insert("runner".to_owned(), serde_json::to_value(runner)?);
        }
        job_config.validate()?;
        let store = JobStore::new(&job_dir);
        store.init(&job_config)?;
        let workspaces = JobWorkspaces::from_config(&job_config)?;
        workspaces.create_directories()?;
        fs::create_dir_all(store.artifacts_dir())
            .with_context(|| format!("create artifacts directory {}", store.artifacts_dir().display()))?;
        let job_state = store.read_state()?;
        let mut controller = JobController {
            store: store.clone(),
            config: job_config,
            job_state,
            review_dir: Some(self.dir.clone()),
        };
        controller.set_live(JobStatus::Queued, Stage::Queued);
        controller
            .job_state
            .extra
            .insert("live_completed_stages".to_owned(), serde_json::json!([]));
        controller
            .job_state
            .extra
            .insert("live_artifacts".to_owned(), serde_json::json!([]));
        controller.sync_review()?;
        let journal = store.journal();
        let session = journal.begin_session("submit")?;
        let mut operation = OperationRecord::new(
            "submit_selection",
            "owner",
            serde_json::json!({
                "job_id": job_id,
                "manifest_sha256": normalized.manifest_sha256,
                "retain_percent": normalized.retain_percent,
                "locked": &normalized.locked,
                "excluded": &normalized.excluded,
            }),
        );
        operation.session = session;
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "job_id": job_id,
            "status": "queued",
            "checks": config.checks.len(),
            "runner_configured": config.runner.is_some(),
        }));
        journal.append_operation(operation)?;

        state.job_id = Some(job_id.clone());
        state.job_dir = Some(job_dir);
        state.selection = Some(normalized.clone());
        if !state.job_ids.contains(&job_id) {
            state.job_ids.push(job_id.clone());
        }
        state.status = JobStatus::Queued;
        state.stage = Stage::Queued;
        state.completed_stages = Vec::new();
        state.step_count = 0;
        state.check_counts = CheckCounts {
            total: config.checks.len(),
            passed: 0,
            failed: 0,
            not_run: config.checks.len(),
        };
        state.check_repeats = config.check_repeats;
        state.artifacts = Vec::new();
        state.verification_passed = None;
        state.held = false;
        state.hold_reason = None;
        state.status_before_hold = None;
        state.cleanup = CleanupState::default();
        state.last_error = None;
        state.updated_at = unix_now();
        state
            .extra
            .insert("runner_configured".to_owned(), serde_json::json!(config.runner.is_some()));
        self.write_state(&state)?;
        self.append_event(
            "job_submitted",
            &format!("selection accepted; job {job_id} queued"),
            serde_json::json!({
                "job_id": job_id,
                "selection": &normalized,
                "checks": config.checks.len(),
                "runner_configured": config.runner.is_some(),
            }),
        )?;
        Ok(controller)
    }

    pub fn job(&self, job_id: &str) -> Result<JobController> {
        validate_job_id(job_id)?;
        let job_dir = self.jobs_dir().join(job_id);
        ensure!(
            job_dir.join(job_runtime::CONFIG_FILE).exists(),
            "job {job_id} not found in review {}",
            self.dir.display()
        );
        JobController::open_with_review(&job_dir, &self.dir)
    }

    pub fn current_job(&self) -> Result<JobController> {
        let state = self.state()?;
        let job_id = state
            .job_id
            .context("no selection has been submitted to this review (run review-submit first)")?;
        self.job(&job_id)
    }

    /// Current review status snapshot: status/stage, stages, check counts, artifacts, state and
    /// the underlying job summary when a job exists.
    pub fn status_snapshot(&self) -> Result<Value> {
        let config = self.config()?;
        let state = self.state()?;
        let events = self.events()?;
        let job = match &state.job_id {
            Some(job_id) => self.job(job_id).ok().map(|controller| controller.job_summary()),
            None => None,
        };
        let mut snapshot = serde_json::json!({
            "schema_version": 1,
            "operation": "review_status",
            "review_dir": path_string(&self.dir),
            "review_id": config.review_id,
            "status": state.status,
            "stage": state.stage,
            "terminal": state.status.is_terminal(),
            "held": state.held,
            "hold_reason": state.hold_reason,
            "status_before_hold": state.status_before_hold,
            "selection": state.selection,
            "job_id": state.job_id,
            "job_ids": state.job_ids,
            "job_dir": state.job_dir,
            "stages": {
                "current": state.stage,
                "completed": state.completed_stages,
            },
            "completed_stages": state.completed_stages,
            "checks": {
                "total": state.check_counts.total,
                "passed": state.check_counts.passed,
                "failed": state.check_counts.failed,
                "not_run": state.check_counts.not_run,
                "repeats": state.check_repeats,
            },
            "check_counts": state.check_counts,
            "artifacts": state.artifacts,
            "verification_passed": state.verification_passed,
            "cleanup": state.cleanup,
            "last_error": state.last_error,
            "actions": allowed_actions(state.status, &state.cleanup),
            "event_count": events.len(),
            "state": state,
            "config": config,
            "job": job,
            "paths": {
                "review_config": path_string(&review_config_path(&self.dir)),
                "review_state": path_string(&review_state_path(&self.dir)),
                "events": path_string(&review_events_path(&self.dir)),
                "jobs": path_string(&self.jobs_dir()),
            },
        });
        if let Some(job_value) = job {
            snapshot["job"] = job_value;
        }
        Ok(snapshot)
    }

    pub fn step_current(&self) -> Result<ReviewStepReport> {
        self.current_job()?.step()
    }

    pub fn run_current(&self, max_steps: usize) -> Result<Vec<ReviewStepReport>> {
        self.current_job()?.run_until_blocked(max_steps)
    }

    pub fn hold_current(&self, reason: Option<&str>) -> Result<Value> {
        let mut controller = self.current_job()?;
        controller.hold(reason)?;
        controller.snapshot()
    }

    pub fn resume_current(&self) -> Result<Value> {
        let mut controller = self.current_job()?;
        controller.resume()?;
        controller.snapshot()
    }

    pub fn cancel_current(&self, reason: Option<&str>) -> Result<Value> {
        let mut controller = self.current_job()?;
        controller.cancel(reason)?;
        controller.snapshot()
    }

    pub fn cleanup_current(&self) -> Result<Value> {
        let mut controller = self.current_job()?;
        controller.cleanup()?;
        controller.snapshot()
    }
}

// ---------------------------------------------------------------------------
// JobController
// ---------------------------------------------------------------------------

/// One action of a deterministic review job step.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Prepare,
    BeginFreeze,
    FinishFreeze,
    AgentRewrite,
    BeginVerify,
    RunChecks,
    FinishVerify,
    Deliver,
    AwaitCandidate,
    AwaitVerification,
    Held,
    Done,
}

/// Result of one `JobController::step` call.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReviewStepReport {
    pub action: ReviewAction,
    pub status_before: JobStatus,
    pub status_after: JobStatus,
    pub stage_before: Stage,
    pub stage_after: Stage,
    pub advanced: bool,
    pub message: String,
    pub step_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<Refusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Controller for one live review job, backed by a `JobStore` (`config.json`, `state.json`,
/// `operations.jsonl`, `artifacts/`, `worktree/`, `original-worktree/`).
#[derive(Clone, Debug)]
pub struct JobController {
    store: JobStore,
    config: JobConfig,
    job_state: JobState,
    review_dir: Option<PathBuf>,
}

impl JobController {
    pub fn open(job_dir: impl AsRef<Path>) -> Result<Self> {
        Self::load(job_dir.as_ref(), None)
    }

    pub fn open_with_review(job_dir: impl AsRef<Path>, review_dir: impl AsRef<Path>) -> Result<Self> {
        Self::load(job_dir.as_ref(), Some(review_dir.as_ref().to_path_buf()))
    }

    fn load(job_dir: &Path, review_dir: Option<PathBuf>) -> Result<Self> {
        let store = JobStore::new(job_dir);
        let config = store.read_config()?;
        config.validate()?;
        let job_state = store.read_state()?;
        Ok(Self {
            store,
            config,
            job_state,
            review_dir,
        })
    }

    pub fn config(&self) -> &JobConfig {
        &self.config
    }

    pub fn state(&self) -> &JobState {
        &self.job_state
    }

    pub fn store(&self) -> &JobStore {
        &self.store
    }

    pub fn job_dir(&self) -> &Path {
        self.store.dir()
    }

    fn events_path(&self) -> PathBuf {
        match &self.review_dir {
            Some(dir) => review_events_path(dir),
            None => self.store.dir().join(REVIEW_EVENTS_FILE),
        }
    }

    pub fn events(&self) -> Result<Vec<ReviewEvent>> {
        EventLog::new(self.events_path()).read()
    }

    fn append_event(&self, kind: &str, message: &str, data: Value) -> Result<ReviewEvent> {
        EventLog::new(self.events_path()).append(ReviewEvent {
            seq: 0,
            time: 0,
            kind: kind.to_owned(),
            message: message.to_owned(),
            status: Some(self.live_status()),
            stage: Some(self.live_stage()),
            job_id: Some(self.config.job_id.clone()),
            data,
        })
    }

    /// Record owner/controller progress as one append-only event (no status change).
    pub fn record_progress(&mut self, kind: &str, message: &str, data: Value) -> Result<ReviewEvent> {
        ensure!(!kind.trim().is_empty(), "event kind must not be empty");
        ensure!(!message.trim().is_empty(), "event message must not be empty");
        self.append_event(kind, message, data)
    }

    fn live_status(&self) -> JobStatus {
        self.job_state
            .extra
            .get("live_status")
            .and_then(Value::as_str)
            .and_then(JobStatus::parse)
            .unwrap_or_else(|| status_from_phase(self.job_state.phase))
    }

    fn live_stage(&self) -> Stage {
        self.job_state
            .extra
            .get("live_stage")
            .and_then(Value::as_str)
            .and_then(Stage::parse)
            .unwrap_or_else(|| stage_from_phase(self.job_state.phase))
    }

    fn set_live(&mut self, status: JobStatus, stage: Stage) {
        self.job_state
            .extra
            .insert("live_status".to_owned(), serde_json::json!(status.as_str()));
        self.job_state
            .extra
            .insert("live_stage".to_owned(), serde_json::json!(stage.as_str()));
    }

    fn completed_stages(&self) -> Vec<Stage> {
        self.job_state
            .extra
            .get("live_completed_stages")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(Stage::parse)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn push_completed_stage(&mut self, stage: Stage) {
        let mut stages = self.completed_stages();
        if !stages.contains(&stage) {
            stages.push(stage);
        }
        self.job_state.extra.insert(
            "live_completed_stages".to_owned(),
            serde_json::json!(stages.iter().map(|item| item.as_str()).collect::<Vec<_>>()),
        );
    }

    fn live_artifacts(&self) -> Vec<ArtifactRef> {
        self.job_state
            .extra
            .get("live_artifacts")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| serde_json::from_value::<ArtifactRef>(item.clone()).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn push_artifact(&mut self, reference: &ArtifactRef) -> Result<()> {
        let mut artifacts = self.live_artifacts();
        if !artifacts.iter().any(|item| item.id == reference.id) {
            artifacts.push(reference.clone());
        }
        self.job_state
            .extra
            .insert("live_artifacts".to_owned(), serde_json::to_value(&artifacts)?);
        Ok(())
    }

    fn current_check_counts(&self) -> CheckCounts {
        if let Some(counts) = self
            .job_state
            .extra
            .get("check_counts")
            .and_then(|value| serde_json::from_value::<CheckCounts>(value.clone()).ok())
        {
            return counts;
        }
        let configured = self.config.checks.len();
        if let Some(summary) = &self.job_state.verification_summary {
            let passed = summary["passed_count"].as_u64().unwrap_or(0) as usize;
            let failed = summary["failed_count"].as_u64().unwrap_or(0) as usize;
            let total = summary["total"]
                .as_u64()
                .map(|value| value as usize)
                .unwrap_or(configured);
            CheckCounts {
                total,
                passed,
                failed,
                not_run: total.saturating_sub(passed + failed),
            }
        } else {
            CheckCounts {
                total: configured,
                passed: 0,
                failed: 0,
                not_run: configured,
            }
        }
    }

    fn cleanup_path(&self) -> PathBuf {
        self.store.dir().join(REVIEW_CLEANUP_FILE)
    }

    fn read_cleanup(&self) -> CleanupState {
        if let Some(path) = self.cleanup_path().exists().then(|| self.cleanup_path()) {
            if let Ok(cleanup) = read_json::<CleanupState>(&path) {
                return cleanup;
            }
        }
        CleanupState::default()
    }

    fn refuse(&self, code: &str, message: impl Into<String>) -> anyhow::Error {
        let message = message.into();
        let status = self.live_status();
        let stage = self.live_stage();
        let refusal = Refusal::new(code, message.clone()).at(status, stage);
        let _ = EventLog::new(self.events_path()).append(ReviewEvent {
            seq: 0,
            time: 0,
            kind: "refusal".to_owned(),
            message: message.clone(),
            status: Some(status),
            stage: Some(stage),
            job_id: Some(self.config.job_id.clone()),
            data: serde_json::json!({"code": code}),
        });
        RefusalError { refusal }.into()
    }

    /// Recompute the review directory's `state.json` snapshot from this job's persisted state.
    fn sync_review(&self) -> Result<()> {
        let Some(review_dir) = &self.review_dir else {
            return Ok(());
        };
        let path = review_state_path(review_dir);
        if !path.exists() {
            return Ok(());
        }
        let mut state: ReviewState = read_json(&path)?;
        if state
            .job_id
            .as_deref()
            .is_some_and(|job_id| job_id != self.config.job_id)
        {
            return Ok(());
        }
        let status = self.live_status();
        state.status = status;
        state.stage = self.live_stage();
        state.completed_stages = self.completed_stages();
        state.selection = serde_json::from_value::<Selection>(self.config.selection.clone()).ok();
        state.job_id = Some(self.config.job_id.clone());
        state.job_dir = Some(self.config.job_dir.clone());
        if !state.job_ids.contains(&self.config.job_id) {
            state.job_ids.push(self.config.job_id.clone());
        }
        state.step_count = self.job_state.step_count;
        state.check_repeats = self.config.check_repeats;
        state.check_counts = self.current_check_counts();
        state.artifacts = self.live_artifacts();
        state.verification_passed = self
            .job_state
            .verification_summary
            .as_ref()
            .map(|summary| summary["passed"].as_bool().unwrap_or(false));
        state.held = status == JobStatus::Held;
        state.hold_reason = self
            .job_state
            .extra
            .get("hold_reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        state.status_before_hold = self
            .job_state
            .extra
            .get("status_before_hold")
            .and_then(Value::as_str)
            .and_then(JobStatus::parse);
        state.last_error = self.job_state.last_error.clone();
        state.extra.insert(
            "runner_configured".to_owned(),
            serde_json::json!(self.config.extra.contains_key("runner")),
        );
        state.updated_at = unix_now();
        atomic_write_json(&path, &state)
    }

    fn persist(&mut self) -> Result<()> {
        self.job_state.updated_at = Some(unix_now());
        self.store.write_state(&self.job_state)?;
        self.sync_review()
    }

    /// Advance one step of the deterministic execution loop. Steps that need a candidate, a
    /// held resume or a manual verification return `advanced = false` with a structured blocker
    /// and leave persisted state unchanged.
    pub fn step(&mut self) -> Result<ReviewStepReport> {
        let status_before = self.live_status();
        let stage_before = self.live_stage();
        if status_before.is_terminal() {
            let message = format!("job is terminal ({})", status_before.as_str());
            let blocker = Refusal::new("terminal_state", message.clone()).at(status_before, stage_before);
            return Ok(self.report(
                ReviewAction::Done,
                false,
                message,
                Some(blocker),
                None,
                status_before,
                stage_before,
            ));
        }
        if status_before == JobStatus::Held {
            let message = "job is held; resume it to continue".to_owned();
            let blocker = Refusal::new("held", message.clone()).at(status_before, stage_before);
            return Ok(self.report(
                ReviewAction::Held,
                false,
                message,
                Some(blocker),
                None,
                status_before,
                stage_before,
            ));
        }
        match status_before {
            JobStatus::Queued => {
                let workspaces = JobWorkspaces::from_config(&self.config)?;
                workspaces.create_directories()?;
                self.set_live(JobStatus::Preparing, Stage::Preparing);
                self.finish_advanced(
                    ReviewAction::Prepare,
                    "preparing job workspaces",
                    "stage_transition",
                    serde_json::json!({"from": "queued", "to": "preparing"}),
                    None,
                    status_before,
                    stage_before,
                )
            }
            JobStatus::Preparing => {
                self.job_state.phase = JobPhase::Freezing;
                self.job_state.stage = JobStage::Freeze;
                self.set_live(JobStatus::Freezing, Stage::Freezing);
                self.push_completed_stage(Stage::Preparing);
                self.finish_advanced(
                    ReviewAction::BeginFreeze,
                    "freeze started",
                    "stage_transition",
                    serde_json::json!({"from": "preparing", "to": "freezing"}),
                    None,
                    status_before,
                    stage_before,
                )
            }
            JobStatus::Freezing => {
                self.job_state.phase = JobPhase::Rewriting;
                self.job_state.stage = JobStage::Rewrite;
                if !self.job_state.completed_stages.contains(&JobStage::Freeze) {
                    self.job_state.completed_stages.push(JobStage::Freeze);
                }
                self.set_live(JobStatus::Rewriting, Stage::Rewriting);
                self.push_completed_stage(Stage::Freezing);
                self.finish_advanced(
                    ReviewAction::FinishFreeze,
                    "freeze completed; awaiting candidate",
                    "stage_transition",
                    serde_json::json!({"from": "freezing", "to": "rewriting"}),
                    None,
                    status_before,
                    stage_before,
                )
            }
            JobStatus::Rewriting => {
                if self.job_state.candidate.is_none() && self.job_state.candidate_commit.is_none()
                {
                    let runner = self
                        .config
                        .extra
                        .get("runner")
                        .and_then(|value| serde_json::from_value::<AgentRunnerSpec>(value.clone()).ok());
                    if let Some(spec) = runner {
                        let workspaces = JobWorkspaces::from_config(&self.config)?;
                        let worktree = workspaces.candidate_worktree();
                        let invocation = invoke_agent_runner(&spec, &worktree)?;
                        let invocation_value = serde_json::to_value(&invocation)?;
                        let attempts = self
                            .job_state
                            .extra
                            .get("agent_attempts")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            + 1;
                        self.job_state
                            .extra
                            .insert("agent_attempts".to_owned(), serde_json::json!(attempts));
                        self.job_state
                            .extra
                            .insert("agent".to_owned(), invocation_value.clone());
                        let artifact = self.store.put_artifact("agent_run", &invocation_value)?;
                        self.push_artifact(&artifact)?;
                        let mut operation = OperationRecord::new(
                            "agent_runner",
                            "live_runtime",
                            serde_json::json!({
                                "attempt": attempts,
                                "argv": &spec.argv,
                                "cwd": spec.cwd,
                                "timeout_seconds": spec.timeout_seconds,
                            }),
                        );
                        operation.status = if invocation.passed {
                            OperationStatus::Ok
                        } else {
                            OperationStatus::Error
                        };
                        operation.artifacts.push(artifact.clone());
                        operation.result = Some(invocation_value);
                        if !invocation.passed {
                            operation.error = Some(format!(
                                "agent runner ended with status {} (exit code {:?})",
                                invocation.status, invocation.exit_code
                            ));
                        }
                        let appended = self.store.journal().append_operation(operation)?;
                        if invocation.passed {
                            let candidate = format!("agent-{attempts}");
                            self.job_state.candidate = Some(candidate);
                            self.job_state.candidate_commit =
                                Some(invocation.stdout_sha256.clone());
                            self.job_state.verification_passed = false;
                            self.job_state.verification_summary = None;
                            let exit_text = invocation
                                .exit_code
                                .map(|code| code.to_string())
                                .unwrap_or_else(|| "none".to_owned());
                            let message = format!(
                                "agent runner completed (exit code {exit_text}); candidate recorded"
                            );
                            return self.finish_advanced(
                                ReviewAction::AgentRewrite,
                                &message,
                                "agent_invocation",
                                serde_json::json!({
                                    "attempt": attempts,
                                    "status": invocation.status,
                                    "exit_code": invocation.exit_code,
                                    "stdout_sha256": invocation.stdout_sha256,
                                    "stderr_sha256": invocation.stderr_sha256,
                                    "journal_operation_id": appended.id,
                                    "artifact": &artifact,
                                }),
                                None,
                                status_before,
                                stage_before,
                            );
                        }
                        let detail = invocation
                            .error
                            .clone()
                            .unwrap_or_else(|| format!("status {}", invocation.status));
                        self.job_state.phase = JobPhase::Failed;
                        self.job_state.last_error =
                            Some(format!("agent runner failed: {detail}"));
                        self.set_live(JobStatus::Failed, Stage::Failed);
                        return self.finish_advanced(
                            ReviewAction::AgentRewrite,
                            "agent runner failed; job failed",
                            "job_failed",
                            serde_json::json!({
                                "reason": "agent_runner_failed",
                                "status": invocation.status,
                                "exit_code": invocation.exit_code,
                                "error": detail,
                                "journal_operation_id": appended.id,
                                "artifact": &artifact,
                            }),
                            None,
                            status_before,
                            stage_before,
                        );
                    }
                    let message =
                        "awaiting a candidate from an authoring step (no agent runner configured)"
                            .to_owned();
                    let blocker =
                        Refusal::new("awaiting_candidate", message.clone()).at(status_before, stage_before);
                    return Ok(self.report(
                        ReviewAction::AwaitCandidate,
                        false,
                        message,
                        Some(blocker),
                        None,
                        status_before,
                        stage_before,
                    ));
                }
                self.job_state.phase = JobPhase::Verifying;
                self.job_state.stage = JobStage::Verify;
                if !self.job_state.completed_stages.contains(&JobStage::Rewrite) {
                    self.job_state.completed_stages.push(JobStage::Rewrite);
                }
                self.set_live(JobStatus::Verifying, Stage::Verifying);
                self.push_completed_stage(Stage::Rewriting);
                self.finish_advanced(
                    ReviewAction::BeginVerify,
                    "candidate ready; verification pending",
                    "stage_transition",
                    serde_json::json!({"from": "rewriting", "to": "verifying"}),
                    None,
                    status_before,
                    stage_before,
                )
            }
            JobStatus::Verifying => self.step_verifying(status_before, stage_before),
            JobStatus::Held | JobStatus::Delivered | JobStatus::Failed | JobStatus::Cancelled => {
                let message = "no step available".to_owned();
                Ok(self.report(
                    ReviewAction::Done,
                    false,
                    message,
                    None,
                    None,
                    status_before,
                    stage_before,
                ))
            }
        }
    }

    fn step_verifying(
        &mut self,
        status_before: JobStatus,
        stage_before: Stage,
    ) -> Result<ReviewStepReport> {
        if self.job_state.verification_summary.is_none() {
            if !self.config.checks.is_empty() {
                let workspaces = JobWorkspaces::from_config(&self.config)?;
                let cwd = workspaces.candidate_worktree();
                let context = serde_json::json!({
                    "job_id": self.config.job_id,
                    "candidate": self.job_state.candidate,
                    "source": "live_runtime",
                    "checks_configured": self.config.checks.len(),
                });
                let outcome = job_runtime::run_candidate_checks(
                    &self.store,
                    &self.config.checks,
                    self.config.check_repeats,
                    &cwd,
                    context,
                )?;
                self.job_state.verification_passed = outcome.passed;
                self.job_state.verification_summary = Some(outcome.summary.clone());
                self.push_artifact(&outcome.artifact)?;
                self.job_state.extra.insert(
                    "verification_artifact".to_owned(),
                    serde_json::to_value(&outcome.artifact)?,
                );
                self.job_state
                    .extra
                    .insert("check_counts".to_owned(), serde_json::to_value(&outcome.counts)?);
                if outcome.passed {
                    let message = format!(
                        "candidate checks passed ({}/{}); ready to finish verification",
                        outcome.counts.passed, outcome.counts.total
                    );
                    return self.finish_advanced(
                        ReviewAction::RunChecks,
                        &message,
                        "check_run",
                        serde_json::json!({
                            "passed": true,
                            "counts": &outcome.counts,
                            "artifact": &outcome.artifact,
                            "journal_operation_id": outcome.journal_id,
                        }),
                        None,
                        status_before,
                        stage_before,
                    );
                }
                let failed_checks: Vec<String> = outcome.full_summary["checks"]
                    .as_array()
                    .map(|rows| {
                        rows.iter()
                            .filter(|row| row["passed"] == false)
                            .map(|row| {
                                row["name"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| "unnamed".to_owned())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let message = format!(
                    "candidate checks failed ({}/{}): {}",
                    outcome.counts.failed,
                    outcome.counts.total,
                    if failed_checks.is_empty() {
                        "check failed".to_owned()
                    } else {
                        failed_checks.join(", ")
                    }
                );
                self.job_state.phase = JobPhase::Failed;
                self.job_state.last_error = Some(message.clone());
                self.set_live(JobStatus::Failed, Stage::Failed);
                return self.finish_advanced(
                    ReviewAction::RunChecks,
                    &format!("{message}; job failed"),
                    "job_failed",
                    serde_json::json!({
                        "reason": "checks_failed",
                        "passed": false,
                        "counts": &outcome.counts,
                        "failed_checks": failed_checks,
                        "artifact": &outcome.artifact,
                        "journal_operation_id": outcome.journal_id,
                    }),
                    None,
                    status_before,
                    stage_before,
                );
            }
            let summary = serde_json::json!({
                "schema_version": 1,
                "kind": "candidate_checks",
                "passed": true,
                "configured": false,
                "total": 0,
                "passed_count": 0,
                "failed_count": 0,
                "repeats": self.config.check_repeats,
                "checks": [],
                "note": "no checks configured; verification passed with no checks",
            });
            self.job_state.verification_passed = true;
            self.job_state.verification_summary = Some(summary);
            let counts = CheckCounts::default();
            self.job_state
                .extra
                .insert("check_counts".to_owned(), serde_json::to_value(&counts)?);
            return self.finish_advanced(
                ReviewAction::RunChecks,
                "no checks configured; verification passed",
                "check_run",
                serde_json::json!({"passed": true, "configured": false, "counts": &counts}),
                None,
                status_before,
                stage_before,
            );
        }
        if !self.job_state.verification_passed {
            let message = "awaiting verification result".to_owned();
            let blocker =
                Refusal::new("awaiting_verification", message.clone()).at(status_before, stage_before);
            return Ok(self.report(
                ReviewAction::AwaitVerification,
                false,
                message,
                Some(blocker),
                None,
                status_before,
                stage_before,
            ));
        }
        if stage_before != Stage::Delivering {
            self.job_state.phase = JobPhase::Delivering;
            self.job_state.stage = JobStage::Deliver;
            if !self.job_state.completed_stages.contains(&JobStage::Verify) {
                self.job_state.completed_stages.push(JobStage::Verify);
            }
            self.set_live(JobStatus::Verifying, Stage::Delivering);
            self.push_completed_stage(Stage::Verifying);
            return self.finish_advanced(
                ReviewAction::FinishVerify,
                "verification passed; ready to deliver",
                "stage_transition",
                serde_json::json!({"from": "verifying", "to": "delivering"}),
                None,
                status_before,
                stage_before,
            );
        }
        self.job_state.delivered = true;
        if self.job_state.selected.is_none() {
            self.job_state.selected = self.job_state.candidate.clone();
        }
        if !self.job_state.completed_stages.contains(&JobStage::Deliver) {
            self.job_state.completed_stages.push(JobStage::Deliver);
        }
        self.job_state.stage = JobStage::Done;
        self.job_state.phase = JobPhase::Succeeded;
        self.set_live(JobStatus::Delivered, Stage::Delivered);
        self.push_completed_stage(Stage::Delivering);
        self.push_completed_stage(Stage::Delivered);
        let mut operation = OperationRecord::new(
            "deliver_candidate",
            "live_runtime",
            serde_json::json!({
                "job_id": self.config.job_id,
                "candidate": self.job_state.candidate,
                "selected": self.job_state.selected,
            }),
        );
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "delivered": true,
            "selected": self.job_state.selected,
            "candidate": self.job_state.candidate,
        }));
        let appended = self.store.journal().append_operation(operation)?;
        self.finish_advanced(
            ReviewAction::Deliver,
            "job delivered",
            "delivered",
            serde_json::json!({
                "selected": self.job_state.selected,
                "candidate": self.job_state.candidate,
                "journal_operation_id": appended.id,
            }),
            None,
            status_before,
            stage_before,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_advanced(
        &mut self,
        action: ReviewAction,
        message: &str,
        event_kind: &str,
        event_data: Value,
        extra_data: Option<Value>,
        status_before: JobStatus,
        stage_before: Stage,
    ) -> Result<ReviewStepReport> {
        self.job_state.step_count += 1;
        self.persist()?;
        let event = self.append_event(event_kind, message, event_data)?;
        let status_after = self.live_status();
        let stage_after = self.live_stage();
        let mut data = extra_data.unwrap_or(Value::Null);
        if let Some(object) = data.as_object_mut() {
            object.insert("event_seq".to_owned(), serde_json::json!(event.seq));
        }
        Ok(ReviewStepReport {
            action,
            status_before,
            status_after,
            stage_before,
            stage_after,
            advanced: true,
            message: message.to_owned(),
            step_count: self.job_state.step_count,
            blocker: None,
            data: (!data.is_null()).then_some(data),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn report(
        &self,
        action: ReviewAction,
        advanced: bool,
        message: String,
        blocker: Option<Refusal>,
        data: Option<Value>,
        status_before: JobStatus,
        stage_before: Stage,
    ) -> ReviewStepReport {
        ReviewStepReport {
            action,
            status_before,
            status_after: self.live_status(),
            stage_before,
            stage_after: self.live_stage(),
            advanced,
            message,
            step_count: self.job_state.step_count,
            blocker,
            data,
        }
    }

    /// Run deterministic steps until the first non-advancing step, a terminal status, or
    /// `max_steps` steps have run.
    pub fn run_until_blocked(&mut self, max_steps: usize) -> Result<Vec<ReviewStepReport>> {
        ensure!(max_steps >= 1, "max_steps must be at least 1");
        let mut reports = Vec::new();
        for _ in 0..max_steps {
            let report = self.step()?;
            let advanced = report.advanced;
            let terminal = report.status_after.is_terminal();
            reports.push(report);
            if !advanced || terminal {
                break;
            }
        }
        Ok(reports)
    }

    pub fn is_terminal(&self) -> bool {
        self.live_status().is_terminal()
    }

    /// Hold an active job (resumable). Refused for terminal or already-held jobs.
    pub fn hold(&mut self, reason: Option<&str>) -> Result<()> {
        let status = self.live_status();
        if status.is_terminal() {
            return Err(self.refuse(
                "terminal_state",
                format!("cannot hold: job is terminal ({})", status.as_str()),
            ));
        }
        if status == JobStatus::Held {
            return Err(self.refuse("already_held", "job is already held"));
        }
        let reason = reason
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("owner")
            .to_owned();
        let stage = self.live_stage();
        let phase_before = self.job_state.phase;
        self.job_state.extra.insert(
            "phase_before_hold".to_owned(),
            serde_json::to_value(phase_before)?,
        );
        self.job_state.extra.insert(
            "status_before_hold".to_owned(),
            serde_json::json!(status.as_str()),
        );
        self.job_state
            .extra
            .insert("hold_reason".to_owned(), serde_json::json!(reason));
        self.job_state.phase = JobPhase::Paused;
        self.set_live(JobStatus::Held, stage);
        self.persist()?;
        let event = self.append_event(
            "held",
            &format!("job held: {reason}"),
            serde_json::json!({"reason": reason, "status_before": status.as_str()}),
        )?;
        let mut operation =
            OperationRecord::new("hold_job", "owner", serde_json::json!({"reason": reason}));
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "held": true,
            "status": "held",
            "event_seq": event.seq,
        }));
        self.store.journal().append_operation(operation)?;
        Ok(())
    }

    /// Resume a held job. Refused for terminal or non-held jobs.
    pub fn resume(&mut self) -> Result<()> {
        let status = self.live_status();
        if status.is_terminal() {
            return Err(self.refuse(
                "terminal_state",
                format!("cannot resume: job is terminal ({})", status.as_str()),
            ));
        }
        if status != JobStatus::Held {
            return Err(self.refuse(
                "not_held",
                format!("cannot resume: job is not held (status {})", status.as_str()),
            ));
        }
        let previous_status = self
            .job_state
            .extra
            .get("status_before_hold")
            .and_then(Value::as_str)
            .and_then(JobStatus::parse)
            .unwrap_or(JobStatus::Rewriting);
        let previous_phase = self
            .job_state
            .extra
            .get("phase_before_hold")
            .cloned()
            .and_then(|value| serde_json::from_value::<JobPhase>(value).ok())
            .unwrap_or(JobPhase::Rewriting);
        self.job_state.extra.remove("phase_before_hold");
        self.job_state.extra.remove("status_before_hold");
        self.job_state.extra.remove("hold_reason");
        self.job_state.phase = previous_phase;
        let stage = self.live_stage();
        self.set_live(previous_status, stage);
        self.persist()?;
        let event = self.append_event(
            "resumed",
            "job resumed",
            serde_json::json!({"status": previous_status.as_str()}),
        )?;
        let mut operation = OperationRecord::new("resume_job", "owner", serde_json::json!({}));
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "resumed": true,
            "status": previous_status.as_str(),
            "event_seq": event.seq,
        }));
        self.store.journal().append_operation(operation)?;
        Ok(())
    }

    /// Cancel an active or held job. Refused for terminal jobs.
    pub fn cancel(&mut self, reason: Option<&str>) -> Result<()> {
        let status = self.live_status();
        if status.is_terminal() {
            return Err(self.refuse(
                "terminal_state",
                format!("cannot cancel: job is terminal ({})", status.as_str()),
            ));
        }
        let reason = reason
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("owner")
            .to_owned();
        self.job_state.phase = JobPhase::Cancelled;
        self.job_state.extra.remove("phase_before_hold");
        self.job_state.extra.remove("status_before_hold");
        self.job_state.extra.remove("hold_reason");
        self.job_state
            .extra
            .insert("cancel_reason".to_owned(), serde_json::json!(reason));
        self.set_live(JobStatus::Cancelled, Stage::Cancelled);
        self.persist()?;
        let event = self.append_event(
            "cancelled",
            &format!("job cancelled: {reason}"),
            serde_json::json!({"reason": reason, "status_before": status.as_str()}),
        )?;
        let mut operation =
            OperationRecord::new("cancel_job", "owner", serde_json::json!({"reason": reason}));
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "cancelled": true,
            "reason": reason,
            "event_seq": event.seq,
        }));
        self.store.journal().append_operation(operation)?;
        Ok(())
    }

    /// Release ephemeral job scratch directories after a terminal status. Evidence artifacts,
    /// worktrees, journal and the terminal job state are retained untouched; cleanup bookkeeping
    /// is written to `cleanup.json` and the review snapshot.
    pub fn cleanup(&mut self) -> Result<()> {
        let status = self.live_status();
        if !status.is_terminal() {
            return Err(self.refuse(
                "cleanup_requires_terminal",
                format!(
                    "cancel or finish the job before cleanup (status {})",
                    status.as_str()
                ),
            ));
        }
        let existing = self.read_cleanup();
        if existing.state == "released" {
            return Err(self.refuse("already_cleaned", "job resources were already released"));
        }
        let mut removed = Vec::new();
        let scratch = self.store.dir().join("scratch");
        if scratch.exists() {
            let meta = fs::symlink_metadata(&scratch)
                .with_context(|| format!("inspect scratch {}", scratch.display()))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(self.refuse(
                    "cleanup_failed",
                    format!("scratch path is not a real directory: {}", scratch.display()),
                ));
            }
            fs::remove_dir_all(&scratch)
                .with_context(|| format!("remove scratch {}", scratch.display()))?;
            removed.push("scratch".to_owned());
        }
        let cleanup = CleanupState {
            state: "released".to_owned(),
            released_at: Some(unix_now()),
            removed: removed.clone(),
            retained: vec![
                "artifacts".to_owned(),
                "operations.jsonl".to_owned(),
                "state.json".to_owned(),
                "worktree".to_owned(),
                "original-worktree".to_owned(),
            ],
        };
        atomic_write_json(&self.cleanup_path(), &cleanup)?;
        if let Some(review_dir) = &self.review_dir {
            let path = review_state_path(review_dir);
            if path.exists() {
                let mut state: ReviewState = read_json(&path)?;
                if state.job_id.as_deref().is_none_or(|job_id| job_id == self.config.job_id) {
                    state.cleanup = cleanup.clone();
                    state.updated_at = unix_now();
                    atomic_write_json(&path, &state)?;
                }
            }
        }
        let event = self.append_event(
            "cleanup",
            "job resources released; evidence retained",
            serde_json::json!({"cleanup": &cleanup}),
        )?;
        let mut operation = OperationRecord::new("cleanup_job", "owner", serde_json::json!({}));
        operation.status = OperationStatus::Ok;
        operation.result = Some(serde_json::json!({
            "cleanup": &cleanup,
            "event_seq": event.seq,
        }));
        self.store.journal().append_operation(operation)?;
        Ok(())
    }

    fn job_summary(&self) -> Value {
        serde_json::json!({
            "job_id": self.config.job_id,
            "job_dir": path_string(self.store.dir()),
            "phase": self.job_state.phase,
            "stage": self.job_state.stage,
            "step_count": self.job_state.step_count,
            "candidate": self.job_state.candidate,
            "candidate_commit": self.job_state.candidate_commit,
            "selected": self.job_state.selected,
            "delivered": self.job_state.delivered,
            "verification_passed": self.job_state.verification_passed,
            "verification_summary": self.job_state.verification_summary,
            "last_error": self.job_state.last_error,
            "completed_stages": self.job_state.completed_stages,
        })
    }

    /// Full snapshot of this job: status/stage, check counts, artifacts, actions, job state and
    /// paths. Read-only.
    pub fn snapshot(&self) -> Result<Value> {
        let status = self.live_status();
        let stage = self.live_stage();
        let cleanup = self.read_cleanup();
        let counts = self.current_check_counts();
        Ok(serde_json::json!({
            "schema_version": 1,
            "job_id": self.config.job_id,
            "review_id": self.config.extra.get("review_id").cloned().unwrap_or(Value::Null),
            "job_dir": path_string(self.store.dir()),
            "status": status,
            "stage": stage,
            "terminal": status.is_terminal(),
            "held": status == JobStatus::Held,
            "hold_reason": self.job_state.extra.get("hold_reason").cloned().unwrap_or(Value::Null),
            "selection": self.config.selection,
            "stages": {
                "current": stage,
                "completed": self.completed_stages(),
            },
            "checks": {
                "total": counts.total,
                "passed": counts.passed,
                "failed": counts.failed,
                "not_run": counts.not_run,
                "repeats": self.config.check_repeats,
            },
            "check_counts": counts,
            "artifacts": self.live_artifacts(),
            "verification_passed": self
                .job_state
                .verification_summary
                .as_ref()
                .map(|summary| summary["passed"].as_bool().unwrap_or(false)),
            "cleanup": cleanup,
            "actions": allowed_actions(status, &cleanup),
            "job": self.job_summary(),
            "state": self.job_state,
            "config": self.config,
            "paths": {
                "config": path_string(&self.store.config_path()),
                "state": path_string(&self.store.state_path()),
                "journal": path_string(&self.store.journal_path()),
                "artifacts": path_string(&self.store.artifacts_dir()),
                "event_log": path_string(&self.events_path()),
                "worktree": path_string(&self.store.dir().join(job_runtime::WORKTREE_DIR)),
                "original_worktree": path_string(&self.store.dir().join(job_runtime::ORIGINAL_WORKTREE_DIR)),
                "cleanup": path_string(&self.cleanup_path()),
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "subnano-live-runtime-{label}-{}-{nanos}-{counter}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn manifest_digest() -> String {
        "a".repeat(64)
    }

    fn shell_argv(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), script.to_owned()]
        } else {
            vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]
        }
    }

    fn make_check(name: &str, script: &str, compare: &str) -> CheckDefinition {
        let value = json!([{
            "name": name,
            "argv": shell_argv(script),
            "compare": compare,
            "sandbox": "none",
            "timeout": 15,
        }]);
        verification::parse_checks(&value)
            .expect("valid check")
            .into_iter()
            .next()
            .expect("one check")
    }

    fn echo_check(name: &str) -> CheckDefinition {
        make_check(name, "echo live-check-ok", "output")
    }

    fn selection_for(digest: &str) -> Selection {
        Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": digest,
            "retain_percent": 50.0,
            "locked": ["core"],
            "excluded": ["report"],
        }))
        .expect("valid selection")
    }

    fn config_for(dir: &Path, checks: Vec<CheckDefinition>) -> ReviewConfig {
        let mut config = ReviewConfig::new(dir, manifest_digest());
        config.checks = checks;
        config
    }

    fn echo_runner() -> AgentRunnerSpec {
        AgentRunnerSpec::new(shell_argv("echo agent-ok"))
    }

    fn refusal_code(error: &anyhow::Error) -> &str {
        error
            .downcast_ref::<RefusalError>()
            .map(RefusalError::code)
            .unwrap_or_else(|| panic!("expected structured refusal, got: {error:#}"))
    }

    #[test]
    fn selection_validation_matches_contract() {
        let parsed = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 37.5,
            "locked": ["zeta", "alpha", "alpha"],
            "excluded": ["b", "a"],
            "carried": ["shared", "app"],
        }))
        .expect("valid selection");
        assert_eq!(parsed.schema_version, 3);
        assert_eq!(parsed.retain_percent, 37.5);
        assert_eq!(parsed.locked, vec!["alpha".to_owned(), "zeta".to_owned()]);
        assert_eq!(parsed.excluded, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(parsed.carried, vec!["app".to_owned(), "shared".to_owned()]);
        assert_eq!(parsed.job_id().len(), 32);
        assert!(parsed.job_id().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(parsed.fingerprint().len(), 64);

        let legacy = Selection::from_value(&json!({
            "schema_version": 2,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
        }))
        .expect_err("legacy schema rejected");
        assert!(legacy.to_string().contains("Legacy selections require a fresh review"));

        let fields = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
            "bogus": true,
        }))
        .expect_err("unknown field rejected");
        let message = fields.to_string();
        assert!(message.contains("Invalid selection fields for schema_version"));
        assert!(message.contains("unknown bogus"));

        let missing = Selection::from_value(&json!({"schema_version": 3}))
            .expect_err("missing fields rejected");
        let missing_text = missing.to_string();
        assert!(missing_text.contains("missing excluded"));
        assert!(missing_text.contains("locked"));
        assert!(missing_text.contains("manifest_sha256"));
        assert!(missing_text.contains("retain_percent"));

        let not_list = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 50.0,
            "locked": "core",
            "excluded": [],
        }))
        .expect_err("non-list locked rejected");
        assert!(not_list.to_string().contains("Selection locked/excluded must be lists"));

        let duplicate_carried = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
            "carried": ["core", "core"],
        }))
        .expect_err("duplicate carried rejected");
        assert!(duplicate_carried
            .to_string()
            .contains("Selection carried must be a list of distinct capability ids"));

        let bad_digest = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": "ABC",
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
        }))
        .expect_err("bad digest rejected");
        assert!(bad_digest
            .to_string()
            .contains("Selection manifest_sha256 must be a lowercase 64-character SHA-256 digest"));

        let zero = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 0,
            "locked": [],
            "excluded": [],
        }))
        .expect_err("zero retain_percent rejected");
        assert!(zero.to_string().contains("greater than 0 percent"));

        let over = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 101,
            "locked": [],
            "excluded": [],
        }))
        .expect_err("over 100 rejected");
        assert!(over.to_string().contains("between 0 and 100"));

        let not_object = Selection::from_value(&json!([])).expect_err("array rejected");
        assert!(not_object.to_string().contains("Selection must be an object"));

        assert!(Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 100,
            "locked": [],
            "excluded": [],
        }))
        .is_ok());
    }

    #[test]
    fn manifest_sha256_is_canonical() {
        let first = json!({"name": "demo", "checks": [{"argv": ["a"], "name": "c"}], "z": 1});
        let second = json!({"z": 1, "checks": [{"name": "c", "argv": ["a"]}], "name": "demo"});
        let digest_a = manifest_sha256(&first);
        let digest_b = manifest_sha256(&second);
        assert_eq!(digest_a, digest_b);
        assert_eq!(digest_a.len(), 64);
        assert!(digest_a.bytes().all(|b| b.is_ascii_hexdigit()));
        let changed = manifest_sha256(&json!({"name": "other", "checks": [], "z": 1}));
        assert_ne!(digest_a, changed);
    }

    #[test]
    fn review_init_open_and_status_snapshot() {
        let temp = TempDir::new("init");
        let review_dir = temp.path.join("review");
        let config = config_for(&review_dir, vec![echo_check("echo-check")]);
        let service = ReviewService::init(&review_dir, config.clone()).expect("init review");
        assert!(review_config_path(&review_dir).is_file());
        assert!(review_state_path(&review_dir).is_file());
        assert!(review_events_path(&review_dir).is_file());
        assert!(service.jobs_dir().is_dir());

        let reopened = ReviewService::open(&review_dir).expect("open review");
        assert_eq!(reopened.config().expect("config"), config);
        let state = reopened.state().expect("state");
        assert_eq!(state.status, JobStatus::Queued);
        assert_eq!(state.stage, Stage::Queued);
        assert!(state.job_id.is_none());
        assert_eq!(state.check_repeats, 1);

        let snapshot = reopened.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["operation"], json!("review_status"));
        assert_eq!(snapshot["status"], json!("queued"));
        assert_eq!(snapshot["stage"], json!("queued"));
        assert_eq!(snapshot["terminal"], json!(false));
        assert_eq!(snapshot["checks"]["total"], json!(1));
        assert_eq!(snapshot["checks"]["not_run"], json!(1));
        assert_eq!(snapshot["checks"]["passed"], json!(0));
        assert_eq!(snapshot["event_count"], json!(1));
        assert_eq!(snapshot["actions"], json!(["step", "hold", "cancel"]));
        assert_eq!(snapshot["stages"]["current"], json!("queued"));
        assert!(snapshot["artifacts"].as_array().unwrap().is_empty());

        let events = reopened.events().expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[0].kind, "review_created");

        let again = ReviewService::init(&review_dir, config).expect_err("re-init refused");
        assert!(again.to_string().contains("already initialized"));

        let plain = temp.path.join("plain");
        fs::create_dir_all(&plain).expect("plain dir");
        let missing = ReviewService::open(&plain).expect_err("plain dir refused");
        assert!(missing.to_string().contains("not an initialized review directory"));
    }

    #[test]
    fn submit_selection_validates_manifest_and_is_idempotent() {
        let temp = TempDir::new("submit");
        let review_dir = temp.path.join("review");
        let config = config_for(&review_dir, vec![echo_check("echo-check")]);
        let service = ReviewService::init(&review_dir, config).expect("init");

        let wrong = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": "b".repeat(64),
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
        }))
        .expect("selection shape");
        let error = service.submit(&wrong).expect_err("manifest mismatch refused");
        assert_eq!(refusal_code(&error), "selection_manifest_mismatch");
        assert!(error.to_string().contains("Selection manifest hash does not match"));
        assert!(service.state().expect("state").job_id.is_none());
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["status"], json!("queued"));
        assert_eq!(snapshot["job_id"], Value::Null);
        assert_eq!(snapshot["event_count"], json!(2));
        assert_eq!(service.events().expect("events")[1].kind, "refusal");

        let selection = selection_for(&manifest_digest());
        let controller = service.submit(&selection).expect("submit");
        let job_id = controller.config().job_id.clone();
        assert_eq!(job_id.len(), 32);
        assert!(controller.job_dir().is_dir());
        assert!(controller.job_dir().join("config.json").is_file());
        assert!(controller.job_dir().join("state.json").is_file());
        assert!(controller.job_dir().join("operations.jsonl").is_file());
        assert!(controller.job_dir().join("worktree").is_dir());
        assert!(controller.job_dir().join("original-worktree").is_dir());
        assert_eq!(controller.config().checks.len(), 1);

        let state = service.state().expect("review state");
        assert_eq!(state.status, JobStatus::Queued);
        assert_eq!(state.job_id.as_deref(), Some(job_id.as_str()));
        assert_eq!(state.job_ids, vec![job_id.clone()]);
        assert_eq!(state.selection.as_ref(), Some(&selection));
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["job_id"], json!(job_id));
        assert_eq!(snapshot["status"], json!("queued"));
        assert_eq!(snapshot["checks"]["total"], json!(1));
        assert_eq!(snapshot["checks"]["not_run"], json!(1));
        assert_eq!(snapshot["job"]["phase"], json!("queued"));
        assert_eq!(snapshot["job"]["stage"], json!("freeze"));

        // Equivalent selection (different list order) returns the same job and does not add one.
        let same = Selection::from_value(&json!({
            "schema_version": 3,
            "manifest_sha256": manifest_digest(),
            "retain_percent": 50.0,
            "locked": ["core"],
            "excluded": ["report"],
        }))
        .expect("same selection");
        let again = service.submit(&same).expect("resubmit");
        assert_eq!(again.config().job_id, job_id);
        let state = service.state().expect("review state after resubmit");
        assert_eq!(state.job_ids.len(), 1);
        let kinds: Vec<String> = service
            .events()
            .expect("events")
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert!(kinds.contains(&"selection_resubmitted".to_owned()));

        // A different selection creates a second job and becomes the current one.
        let mut other = selection.clone();
        other.retain_percent = 25.0;
        let second = service.submit(&other).expect("second submit");
        assert_ne!(second.config().job_id, job_id);
        let state = service.state().expect("review state after second");
        assert_eq!(state.job_ids.len(), 2);
        assert_eq!(state.job_id.as_deref(), Some(second.config().job_id.as_str()));
        assert_eq!(state.status, JobStatus::Queued);
    }

    #[test]
    fn job_with_checks_and_runner_freezes_rewrites_verifies_delivers() {
        let temp = TempDir::new("deliver");
        let review_dir = temp.path.join("review");
        let mut config = config_for(
            &review_dir,
            vec![
                echo_check("echo-check"),
                make_check("exit-check", "echo second", "exit"),
            ],
        );
        config.runner = Some(echo_runner());
        let service = ReviewService::init(&review_dir, config).expect("init");
        let selection = selection_for(&manifest_digest());
        let mut controller = service.submit(&selection).expect("submit");
        let job_id = controller.config().job_id.clone();

        let reports = controller.run_until_blocked(20).expect("run");
        let actions: Vec<ReviewAction> = reports.iter().map(|report| report.action).collect();
        assert_eq!(
            actions,
            vec![
                ReviewAction::Prepare,
                ReviewAction::BeginFreeze,
                ReviewAction::FinishFreeze,
                ReviewAction::AgentRewrite,
                ReviewAction::BeginVerify,
                ReviewAction::RunChecks,
                ReviewAction::FinishVerify,
                ReviewAction::Deliver,
            ]
        );
        assert!(reports.iter().all(|report| report.advanced));
        let statuses: Vec<JobStatus> = reports.iter().map(|report| report.status_after).collect();
        assert_eq!(
            statuses,
            vec![
                JobStatus::Preparing,
                JobStatus::Freezing,
                JobStatus::Rewriting,
                JobStatus::Rewriting,
                JobStatus::Verifying,
                JobStatus::Verifying,
                JobStatus::Verifying,
                JobStatus::Delivered,
            ]
        );
        assert_eq!(reports[6].stage_after, Stage::Delivering);
        assert_eq!(reports[7].stage_after, Stage::Delivered);
        assert_eq!(reports[7].step_count, 8);

        let job_state = controller.state().clone();
        assert_eq!(job_state.phase, JobPhase::Succeeded);
        assert_eq!(job_state.stage, JobStage::Done);
        assert!(job_state.delivered);
        assert_eq!(job_state.candidate.as_deref(), Some("agent-1"));
        assert_eq!(job_state.selected.as_deref(), Some("agent-1"));
        assert_eq!(job_state.candidate_commit.as_ref().map(String::len), Some(64));
        assert!(job_state.verification_passed);
        let summary = job_state.verification_summary.as_ref().expect("summary");
        assert_eq!(summary["passed"], json!(true));
        assert_eq!(summary["total"], json!(2));
        assert_eq!(summary["passed_count"], json!(2));
        assert_eq!(summary["failed_count"], json!(0));
        assert_eq!(summary["checks"][0]["name"], json!("echo-check"));
        assert!(summary["checks"][0].get("stdout").is_none());
        let agent = &job_state.extra["agent"];
        assert_eq!(agent["passed"], json!(true));
        assert_eq!(agent["exit_code"], json!(0));
        assert_eq!(agent["status"], json!("passed"));
        assert_eq!(agent["stdout_sha256"].as_str().map(str::len), Some(64));
        assert_eq!(job_state.extra["check_counts"]["passed"], json!(2));

        // Artifacts are immutable, SHA-256 verified, and the verification artifact keeps full output.
        let artifacts = controller.snapshot().expect("snapshot")["artifacts"]
            .as_array()
            .cloned()
            .expect("artifacts");
        assert_eq!(artifacts.len(), 2);
        let kinds: Vec<&str> = artifacts
            .iter()
            .filter_map(|item| item["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"agent_run"));
        assert!(kinds.contains(&"verification"));
        let verification_ref = artifacts
            .iter()
            .find(|item| item["kind"] == "verification")
            .map(|item| serde_json::from_value::<ArtifactRef>(item.clone()).expect("ref"))
            .expect("verification artifact");
        let full: Value = controller
            .store()
            .read_artifact(&verification_ref)
            .expect("read artifact");
        assert_eq!(full["passed"], json!(true));
        assert!(full["checks"][0]["stdout"]
            .as_str()
            .expect("stdout text")
            .contains("live-check-ok"));

        // Journal records agent and check invocations with artifact references.
        let operations = controller.store().journal().operations().expect("operations");
        let tools: Vec<&str> = operations.iter().map(|op| op.tool.as_str()).collect();
        assert!(tools.contains(&"submit_selection"));
        assert!(tools.contains(&"agent_runner"));
        assert!(tools.contains(&"run_checks"));
        assert!(tools.contains(&"deliver_candidate"));
        let run_checks = operations
            .iter()
            .find(|op| op.tool == "run_checks")
            .expect("run_checks op");
        assert_eq!(run_checks.status, OperationStatus::Ok);
        assert_eq!(run_checks.artifacts.len(), 1);
        assert_eq!(run_checks.artifacts[0].id, verification_ref.id);
        assert_eq!(run_checks.params["repeats"], json!(1));
        let agent_op = operations
            .iter()
            .find(|op| op.tool == "agent_runner")
            .expect("agent op");
        assert_eq!(agent_op.status, OperationStatus::Ok);
        assert_eq!(agent_op.artifacts[0].kind, "agent_run");

        // Review snapshot reflects stages, check counts, artifacts, and actions.
        let snapshot = service.status_snapshot().expect("review snapshot");
        assert_eq!(snapshot["status"], json!("delivered"));
        assert_eq!(snapshot["stage"], json!("delivered"));
        assert_eq!(snapshot["terminal"], json!(true));
        assert_eq!(snapshot["verification_passed"], json!(true));
        assert_eq!(snapshot["checks"]["total"], json!(2));
        assert_eq!(snapshot["checks"]["passed"], json!(2));
        assert_eq!(snapshot["checks"]["failed"], json!(0));
        assert_eq!(snapshot["checks"]["not_run"], json!(0));
        assert_eq!(snapshot["artifacts"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["actions"], json!(["cleanup"]));
        let completed = snapshot["stages"]["completed"].as_array().expect("completed");
        for stage in [
            "preparing",
            "freezing",
            "rewriting",
            "verifying",
            "delivering",
            "delivered",
        ] {
            assert!(
                completed.iter().any(|item| item == stage),
                "missing completed stage {stage}: {completed:?}"
            );
        }
        let event_kinds: Vec<String> = service
            .events()
            .expect("events")
            .into_iter()
            .map(|event| event.kind)
            .collect();
        for kind in ["review_created", "job_submitted", "agent_invocation", "check_run", "delivered"] {
            assert!(event_kinds.iter().any(|item| item == kind), "missing event {kind}: {event_kinds:?}");
        }
        let events = service.events().expect("events");
        let seqs: Vec<u64> = events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, (1..=events.len() as u64).collect::<Vec<_>>());

        // Reopening the job through the review yields the same delivered status.
        let reopened = service.job(&job_id).expect("reopen job");
        assert!(reopened.is_terminal());
        assert_eq!(reopened.live_status(), JobStatus::Delivered);
        let snapshot = reopened.snapshot().expect("job snapshot");
        assert_eq!(snapshot["job_id"], json!(job_id));
        assert_eq!(snapshot["status"], json!("delivered"));
        assert_eq!(snapshot["terminal"], json!(true));
        assert_eq!(snapshot["checks"]["passed"], json!(2));

        // Terminal steps do not advance or rewrite state.
        let state_bytes = fs::read(controller.store().state_path()).expect("state bytes");
        let after = controller.step().expect("terminal step");
        assert_eq!(after.action, ReviewAction::Done);
        assert!(!after.advanced);
        assert_eq!(after.blocker.as_ref().map(|b| b.code.as_str()), Some("terminal_state"));
        assert_eq!(fs::read(controller.store().state_path()).expect("state bytes"), state_bytes);
    }

    #[test]
    fn failing_check_fails_job_and_freezes_terminal_state() {
        let temp = TempDir::new("fail-check");
        let review_dir = temp.path.join("review");
        let mut config = config_for(
            &review_dir,
            vec![
                echo_check("passing-check"),
                make_check("failing-check", "exit 3", "exit"),
            ],
        );
        config.runner = Some(echo_runner());
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");
        let reports = controller.run_until_blocked(20).expect("run");
        assert_eq!(reports.last().expect("last").action, ReviewAction::RunChecks);
        assert_eq!(reports.last().expect("last").status_after, JobStatus::Failed);

        let job_state = controller.state().clone();
        assert_eq!(job_state.phase, JobPhase::Failed);
        assert!(!job_state.verification_passed);
        assert!(!job_state.delivered);
        let summary = job_state.verification_summary.as_ref().expect("summary");
        assert_eq!(summary["passed"], json!(false));
        assert_eq!(summary["total"], json!(2));
        assert_eq!(summary["passed_count"], json!(1));
        assert_eq!(summary["failed_count"], json!(1));
        assert!(
            job_state
                .last_error
                .as_deref()
                .expect("last error")
                .contains("candidate checks failed (1/2): failing-check")
        );
        assert_eq!(job_state.extra["check_counts"]["failed"], json!(1));

        let operations = controller.store().journal().operations().expect("operations");
        let run_checks = operations
            .iter()
            .find(|op| op.tool == "run_checks")
            .expect("run_checks");
        assert_eq!(run_checks.status, OperationStatus::Blocked);
        assert_eq!(run_checks.result.as_ref().unwrap()["passed"], json!(false));

        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["status"], json!("failed"));
        assert_eq!(snapshot["stage"], json!("failed"));
        assert_eq!(snapshot["terminal"], json!(true));
        assert_eq!(snapshot["verification_passed"], json!(false));
        assert_eq!(snapshot["checks"]["failed"], json!(1));
        assert_eq!(snapshot["actions"], json!(["cleanup"]));
        assert!(snapshot["last_error"]
            .as_str()
            .expect("error")
            .contains("failing-check"));
        let failed_event = service
            .events()
            .expect("events")
            .into_iter()
            .find(|event| event.kind == "job_failed")
            .expect("job_failed event");
        assert_eq!(failed_event.data["reason"], json!("checks_failed"));

        // Terminal state is immutable under step and refused control calls.
        let state_path = controller.store().state_path();
        let state_bytes = fs::read(&state_path).expect("state bytes");
        let step = controller.step().expect("terminal step");
        assert!(!step.advanced);
        assert_eq!(step.blocker.as_ref().map(|b| b.code.as_str()), Some("terminal_state"));

        let error = controller.cancel(Some("late")).expect_err("cancel refused");
        assert_eq!(refusal_code(&error), "terminal_state");
        let error = controller.hold(None).expect_err("hold refused");
        assert_eq!(refusal_code(&error), "terminal_state");
        let error = controller.resume().expect_err("resume refused");
        assert_eq!(refusal_code(&error), "terminal_state");
        assert_eq!(fs::read(&state_path).expect("state bytes"), state_bytes);
        assert_eq!(controller.live_status(), JobStatus::Failed);
    }

    #[test]
    fn agent_runner_failure_and_runner_validation() {
        let temp = TempDir::new("agent-fail");
        let review_dir = temp.path.join("review");
        let mut config = config_for(&review_dir, vec![echo_check("echo-check")]);
        config.runner = Some(AgentRunnerSpec::new(shell_argv("exit 7")));
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");
        let reports = controller.run_until_blocked(20).expect("run");
        let last = reports.last().expect("last report");
        assert_eq!(last.action, ReviewAction::AgentRewrite);
        assert_eq!(last.status_after, JobStatus::Failed);
        assert_eq!(reports.len(), 4);

        let job_state = controller.state().clone();
        assert_eq!(job_state.phase, JobPhase::Failed);
        assert!(job_state.candidate.is_none());
        assert!(job_state
            .last_error
            .as_deref()
            .expect("error")
            .contains("agent runner failed"));
        let agent = &job_state.extra["agent"];
        assert_eq!(agent["passed"], json!(false));
        assert_eq!(agent["exit_code"], json!(7));
        assert_eq!(agent["status"], json!("failed"));
        assert_eq!(job_state.extra["agent_attempts"], json!(1));
        let operations = controller.store().journal().operations().expect("operations");
        let agent_op = operations
            .iter()
            .find(|op| op.tool == "agent_runner")
            .expect("agent op");
        assert_eq!(agent_op.status, OperationStatus::Error);
        assert!(agent_op.error.is_some());
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["status"], json!("failed"));
        assert_eq!(snapshot["checks"]["not_run"], json!(1));
        assert_eq!(snapshot["artifacts"].as_array().unwrap().len(), 1);

        // Spec validation is shell-free and rejects unsafe/malformed specs.
        assert!(AgentRunnerSpec::new(Vec::new()).validate().is_err());
        let mut spec = AgentRunnerSpec::new(vec!["echo".to_owned()]);
        spec.cwd = Some("../escape".to_owned());
        assert!(spec.validate().is_err());
        spec.cwd = Some("C:\\absolute".to_owned());
        assert!(spec.validate().is_err());
        let mut spec = AgentRunnerSpec::new(vec!["echo".to_owned()]);
        spec.timeout_seconds = 0.0;
        assert!(spec.validate().is_err());
        spec.timeout_seconds = MAX_RUNNER_TIMEOUT_SECONDS + 1.0;
        assert!(spec.validate().is_err());
        let mut spec = AgentRunnerSpec::new(vec!["echo".to_owned()]);
        spec.env.insert("A=B".to_owned(), "x".to_owned());
        assert!(spec.validate().is_err());
    }

    #[test]
    fn repeated_checks_record_stability() {
        let temp = TempDir::new("repeat");
        let review_dir = temp.path.join("review");
        let mut config = config_for(
            &review_dir,
            vec![make_check("stable-check", "echo stable", "output")],
        );
        config.check_repeats = 2;
        config.runner = Some(echo_runner());
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");
        controller.run_until_blocked(20).expect("run");
        assert_eq!(controller.live_status(), JobStatus::Delivered);
        let job_state = controller.state();
        let summary = job_state.verification_summary.as_ref().expect("summary");
        assert_eq!(summary["passed"], json!(true));
        assert_eq!(summary["repeats"], json!(2));
        assert_eq!(summary["checks"][0]["repeat_runs"], json!(2));
        assert_eq!(summary["checks"][0]["exit_stable"], json!(true));
        assert_eq!(summary["checks"][0]["output_stable"], json!(true));
        assert_eq!(summary["checks"][0]["stability"]["runs"], json!(2));
        assert_eq!(
            summary["checks"][0]["stability"]["repeats"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["checks"]["repeats"], json!(2));
        assert_eq!(snapshot["checks"]["passed"], json!(1));
        let operations = controller.store().journal().operations().expect("ops");
        let run_checks = operations
            .iter()
            .find(|op| op.tool == "run_checks")
            .expect("op");
        assert_eq!(run_checks.params["repeats"], json!(2));
        assert_eq!(run_checks.result.as_ref().unwrap()["repeats"], json!(2));
    }

    #[test]
    fn hold_resume_cancel_transitions() {
        let temp = TempDir::new("hold");
        let review_dir = temp.path.join("review");
        let mut config = config_for(&review_dir, vec![echo_check("echo-check")]);
        config.runner = Some(echo_runner());
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");

        for _ in 0..3 {
            let report = controller.step().expect("step");
            assert!(report.advanced);
        }
        assert_eq!(controller.live_status(), JobStatus::Rewriting);
        assert_eq!(controller.live_stage(), Stage::Rewriting);

        controller.hold(Some("owner-review")).expect("hold");
        assert_eq!(controller.live_status(), JobStatus::Held);
        assert_eq!(controller.live_stage(), Stage::Rewriting);
        assert_eq!(controller.state().phase, JobPhase::Paused);
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["status"], json!("held"));
        assert_eq!(snapshot["stage"], json!("rewriting"));
        assert_eq!(snapshot["held"], json!(true));
        assert_eq!(snapshot["hold_reason"], json!("owner-review"));
        assert_eq!(snapshot["status_before_hold"], json!("rewriting"));
        assert_eq!(snapshot["actions"], json!(["resume", "cancel"]));
        assert_eq!(snapshot["terminal"], json!(false));

        let step = controller.step().expect("held step");
        assert_eq!(step.action, ReviewAction::Held);
        assert!(!step.advanced);
        assert_eq!(step.blocker.as_ref().map(|b| b.code.as_str()), Some("held"));
        assert_eq!(controller.state().step_count, 3);

        let resumed = service.resume_current().expect("resume");
        assert_eq!(resumed["status"], json!("rewriting"));
        assert_eq!(resumed["held"], json!(false));
        assert_eq!(resumed["hold_reason"], Value::Null);
        controller = service.current_job().expect("reload controller");
        assert_eq!(controller.live_stage(), Stage::Rewriting);
        assert_eq!(controller.state().phase, JobPhase::Rewriting);
        let error = controller.resume().expect_err("resume while not held refused");
        assert_eq!(refusal_code(&error), "not_held");

        // Holding and then cancelling works; the held bookkeeping is cleared.
        controller.hold(None).expect("hold again");
        assert_eq!(controller.live_status(), JobStatus::Held);
        controller.cancel(Some("owner-stop")).expect("cancel while held");
        assert_eq!(controller.live_status(), JobStatus::Cancelled);
        assert_eq!(controller.live_stage(), Stage::Cancelled);
        assert_eq!(controller.state().phase, JobPhase::Cancelled);
        let snapshot = service.status_snapshot().expect("snapshot cancelled");
        assert_eq!(snapshot["status"], json!("cancelled"));
        assert_eq!(snapshot["terminal"], json!(true));
        assert_eq!(snapshot["held"], json!(false));
        assert_eq!(snapshot["actions"], json!(["cleanup"]));
        assert_eq!(controller.state().extra["cancel_reason"], json!("owner-stop"));

        let error = controller.cancel(None).expect_err("cancel again refused");
        assert_eq!(refusal_code(&error), "terminal_state");
        let error = controller.resume().expect_err("resume cancelled refused");
        assert_eq!(refusal_code(&error), "terminal_state");
        let error = controller.hold(None).expect_err("hold cancelled refused");
        assert_eq!(refusal_code(&error), "terminal_state");

        let events = service.events().expect("events");
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert!(kinds.contains(&"held"));
        assert!(kinds.contains(&"resumed"));
        assert!(kinds.contains(&"cancelled"));
        assert!(kinds.contains(&"refusal"));
        let operations = controller.store().journal().operations().expect("ops");
        let tools: Vec<&str> = operations.iter().map(|op| op.tool.as_str()).collect();
        assert!(tools.contains(&"hold_job"));
        assert!(tools.contains(&"resume_job"));
        assert!(tools.contains(&"cancel_job"));
    }

    #[test]
    fn cleanup_and_control_refusals() {
        let temp = TempDir::new("cleanup");
        let review_dir = temp.path.join("review");
        let config = config_for(&review_dir, vec![echo_check("echo-check")]);
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");

        let error = controller.cleanup().expect_err("cleanup before terminal refused");
        assert_eq!(refusal_code(&error), "cleanup_requires_terminal");
        let error = controller.resume().expect_err("resume not held refused");
        assert_eq!(refusal_code(&error), "not_held");
        controller.hold(Some("pause")).expect("hold");
        let error = controller.hold(None).expect_err("double hold refused");
        assert_eq!(refusal_code(&error), "already_held");
        controller.resume().expect("resume");
        controller.cancel(Some("done")).expect("cancel");

        // Create ephemeral scratch content to prove cleanup removes only scratch.
        let scratch = controller.job_dir().join("scratch");
        fs::create_dir_all(&scratch).expect("scratch dir");
        fs::write(scratch.join("junk.txt"), b"junk").expect("scratch file");
        let state_path = controller.store().state_path();
        let state_bytes = fs::read(&state_path).expect("state bytes");

        // Direct cleanup through the controller writes cleanup bookkeeping, not job state.
        controller.cleanup().expect("cleanup");
        assert!(!scratch.exists());
        assert!(controller.job_dir().join("worktree").is_dir());
        assert!(controller.job_dir().join("original-worktree").is_dir());
        assert!(controller.job_dir().join("artifacts").is_dir());
        assert!(controller.job_dir().join("cleanup.json").is_file());
        assert_eq!(fs::read(&state_path).expect("state bytes"), state_bytes);
        let snapshot = service.status_snapshot().expect("snapshot");
        assert_eq!(snapshot["cleanup"]["state"], json!("released"));
        assert_eq!(snapshot["cleanup"]["removed"], json!(["scratch"]));
        assert_eq!(snapshot["actions"], json!([]));
        assert_eq!(snapshot["status"], json!("cancelled"));
        let error = controller.cleanup().expect_err("second cleanup refused");
        assert_eq!(refusal_code(&error), "already_cleaned");
        let operations = controller.store().journal().operations().expect("ops");
        assert!(operations.iter().any(|op| op.tool == "cleanup_job"));
        let kinds: Vec<String> = service
            .events()
            .expect("events")
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert!(kinds.contains(&"cleanup".to_owned()));

        // A job without a runner blocks awaiting a candidate; cleanup works through the delegate.
        let mut others = controller.config().selection.clone();
        others["retain_percent"] = json!(25.0);
        let other_selection: Selection = serde_json::from_value(others).expect("selection");
        let mut other = service.submit(&other_selection).expect("second submit");
        for _ in 0..3 {
            let report = other.step().expect("step");
            assert!(report.advanced, "unexpected block: {}", report.message);
        }
        let blocked = other.step().expect("blocked step");
        assert_eq!(blocked.action, ReviewAction::AwaitCandidate);
        assert!(!blocked.advanced);
        assert_eq!(
            blocked.blocker.as_ref().map(|b| b.code.as_str()),
            Some("awaiting_candidate")
        );
        other.cancel(None).expect("cancel blocked job");
        assert_eq!(other.live_status(), JobStatus::Cancelled);
        let cleaned = service.cleanup_current().expect("cleanup via service");
        assert_eq!(cleaned["cleanup"]["state"], json!("released"));
    }

    #[test]
    fn event_log_is_append_only_and_records_progress() {
        let temp = TempDir::new("events");
        let review_dir = temp.path.join("review");
        let config = config_for(&review_dir, vec![echo_check("echo-check")]);
        let service = ReviewService::init(&review_dir, config).expect("init");
        let mut controller = service.submit(&selection_for(&manifest_digest())).expect("submit");
        let state_path = review_state_path(&review_dir);
        let state_bytes = fs::read(&state_path).expect("state bytes");

        let first = controller
            .record_progress("owner_note", "first note", json!({"step": 1}))
            .expect("progress 1");
        let second = service
            .record_event("owner_note", "second note", json!({"step": 2}))
            .expect("progress 2");
        assert_eq!(second.seq, first.seq + 1);
        assert_eq!(first.status, Some(JobStatus::Queued));
        assert_eq!(first.stage, Some(Stage::Queued));
        assert_eq!(
            first.job_id.as_deref(),
            Some(controller.config().job_id.as_str())
        );
        assert_eq!(fs::read(&state_path).expect("state bytes"), state_bytes);
        let missing = controller.record_progress("", "bad", Value::Null);
        assert!(missing.is_err());

        let raw = fs::read_to_string(review_events_path(&review_dir)).expect("events text");
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(raw.ends_with('\n'));
        for line in &lines {
            let value: Value = serde_json::from_str(line).expect("event line json");
            assert!(value["seq"].as_u64().is_some());
            assert!(value["kind"].as_str().is_some());
        }
        let events = service.events().expect("events");
        assert_eq!(events.len(), 4);
        assert_eq!(
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(events[2].message, "first note");
        assert_eq!(events[3].data["step"], json!(2));

        // Reopening continues the sequence without disturbing existing lines.
        let reopened = ReviewService::open(&review_dir).expect("reopen");
        let third = reopened
            .record_event("owner_note", "third note", json!({"step": 3}))
            .expect("progress 3");
        assert_eq!(third.seq, 5);
        let after = fs::read_to_string(review_events_path(&review_dir)).expect("events text");
        assert!(after.starts_with(&raw));
    }
}
