//! Native first slice of the live review/job runtime core.
//!
//! Implemented here:
//! - Job state directory layout (`config.json`, `state.json`, `operations.jsonl`, `artifacts/`,
//!   `worktree/`, `original-worktree/`) with atomic JSON read/write (temp file + rename).
//! - `JobConfig` and `JobState` with deterministic phases and stages.
//! - Append-only job journal/ledger (`JournalRecord` / `OperationRecord`): canonical JSON lines,
//!   monotonic sequence numbers, `op-<seq>` ids, request-id replay lookup, SHA-256 artifact
//!   records in `artifacts/<kind>-<n>.json`.
//! - `JobWorkspaces`: original/candidate worktree directories, branch-name and relative-path
//!   validation, and directory-only create/check helpers. No destructive Git operation is run.
//! - A deterministic job-runner step loop that advances phases/stages and persists each
//!   transition. When the job config carries validated `checks` (from `verification`), the
//!   verifying stage runs them against the candidate worktree through `verification::run_check` /
//!   `run_repeated`, records a SHA-256 `verification` artifact and a job-journal operation, and
//!   fails the job when a check fails. Without configured checks the skeleton behavior is
//!   unchanged. It never spawns a coding agent.
//!
//! Not yet implemented (deliberately left for later integration):
//! - Running coding agents / process supervision, budgets, and cancellation (the review/job
//!   controller in `live_runtime` adds a bounded external runner spec and hold/resume/cancel).
//! - Real Git worktree/branch creation, checkpoint/reset/commit/archive operations.
//! - MCP tool dispatch, owner requests, background operations, and cross-process job locking.
//! - Full compatibility with the Python journal's nested `start`/`saved` lines; this slice stores
//!   request ids beside monotonic `op-<seq>` ids instead of using the request id as the operation
//!   id.

use crate::verification::{self, CheckDefinition, RunOptions};
use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONFIG_FILE: &str = "config.json";
pub const STATE_FILE: &str = "state.json";
pub const PUBLIC_FILE: &str = "public.json";
pub const JOURNAL_FILE: &str = "operations.jsonl";
pub const ARTIFACTS_DIR: &str = "artifacts";
pub const WORKTREE_DIR: &str = "worktree";
pub const ORIGINAL_WORKTREE_DIR: &str = "original-worktree";
pub const REQUESTS_DIR: &str = "requests";

pub const MAX_REQUEST_ID_LEN: usize = 100;
pub const MAX_CHECK_REPEATS: u32 = 20;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Reject paths that are absolute or climb out with `..`; `.` components are allowed.
pub fn validate_relative_path(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty(),
        "path must not be empty"
    );
    let text = path.to_string_lossy();
    ensure!(!text.contains('\0'), "path must not contain NUL");
    ensure!(!path.is_absolute(), "path must be relative: {text}");
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                bail!("path must be relative: {text}");
            }
            Component::ParentDir => {
                bail!("path must not traverse parent directories: {text}");
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

/// Validate a Git branch name with the portable subset of Git's ref rules used by this runtime.
pub fn validate_branch_name(branch: &str) -> Result<()> {
    ensure!(!branch.is_empty(), "branch name must not be empty");
    ensure!(branch.len() <= 255, "branch name is too long");
    ensure!(!branch.starts_with('/') && !branch.ends_with('/'), "branch name must not start or end with '/'");
    ensure!(branch != "@", "branch name must not be '@'");
    for forbidden in [' ', '\t', '\n', '\r', '~', '^', ':', '?', '*', '[', '\\', '\0'] {
        ensure!(!branch.contains(forbidden), "branch name contains forbidden character {forbidden:?}: {branch}");
    }
    ensure!(!branch.contains("//"), "branch name must not contain '//': {branch}");
    ensure!(!branch.contains(".."), "branch name must not contain '..': {branch}");
    ensure!(!branch.contains("@{"), "branch name must not contain '@{{': {branch}");
    ensure!(!branch.ends_with('.'), "branch name must not end with '.': {branch}");
    ensure!(!branch.ends_with(".lock"), "branch name must not end with '.lock': {branch}");
    for part in branch.split('/') {
        ensure!(!part.is_empty(), "branch name has an empty component: {branch}");
        ensure!(!part.starts_with('.'), "branch component must not start with '.': {branch}");
        ensure!(!part.starts_with('-'), "branch component must not start with '-': {branch}");
        ensure!(!part.ends_with(".lock"), "branch component must not end with '.lock': {branch}");
    }
    Ok(())
}

pub fn branch_for_job(job_id: &str) -> Result<String> {
    ensure!(
        !job_id.is_empty()
            && job_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "job id must be non-empty letters, digits, '_' or '-'"
    );
    let branch = format!("codex/nanolize-{job_id}");
    validate_branch_name(&branch)?;
    Ok(branch)
}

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

fn canonical_json_value<T: Serialize>(value: &T) -> Result<Value> {
    let raw = serde_json::to_value(value).context("encode JSON value")?;
    Ok(canonicalize_value(raw))
}

fn compact_canonical_line<T: Serialize>(value: &T) -> Result<String> {
    let canonical = canonical_json_value(value)?;
    serde_json::to_string(&canonical).context("serialize canonical JSON")
}

fn pretty_canonical_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let canonical = canonical_json_value(value)?;
    let mut text = serde_json::to_string_pretty(&canonical).context("serialize JSON")?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent directory {}", parent.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "record".to_owned());
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temporary = parent.join(format!(
        ".{name}.tmp-{}-{nanos}-{nonce}",
        std::process::id()
    ));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .with_context(|| format!("create temporary file {}", temporary.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("write temporary file {}", temporary.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temporary file {}", temporary.display()))?;
        drop(file);
        fs::rename(&temporary, path)
            .with_context(|| format!("replace {} atomically", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Atomically replace `path` with canonical pretty JSON and a trailing newline.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = pretty_canonical_bytes(value)?;
    atomic_write_bytes(path, &bytes)
}

/// Read a JSON value from `path`.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse JSON {}", path.display()))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

// ---------------------------------------------------------------------------
// Config and state
// ---------------------------------------------------------------------------

fn default_strategy() -> String {
    "fixed".to_owned()
}

fn default_max_attempts() -> u32 {
    1
}

fn default_check_repeats() -> u32 {
    1
}

fn is_one(value: &u32) -> bool {
    *value == 1
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JobConfig {
    pub job_id: String,
    pub root: PathBuf,
    pub job_dir: PathBuf,
    pub branch: String,
    #[serde(default)]
    pub base_commit: String,
    #[serde(default = "default_strategy")]
    pub strategy: String,
    #[serde(default)]
    pub selection: Value,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    /// Validated candidate checks (from `verification::parse_checks`) run during verification.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckDefinition>,
    /// Number of runs per check when verifying (1 = single `run_check`; >1 = `run_repeated`).
    #[serde(default = "default_check_repeats", skip_serializing_if = "is_one")]
    pub check_repeats: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl JobConfig {
    pub fn new(
        job_id: impl Into<String>,
        root: impl Into<PathBuf>,
        job_dir: impl Into<PathBuf>,
        branch: impl Into<String>,
        base_commit: impl Into<String>,
    ) -> Self {
        Self {
            job_id: job_id.into(),
            root: root.into(),
            job_dir: job_dir.into(),
            branch: branch.into(),
            base_commit: base_commit.into(),
            strategy: default_strategy(),
            selection: Value::Null,
            max_attempts: default_max_attempts(),
            checks: Vec::new(),
            check_repeats: default_check_repeats(),
            extra: BTreeMap::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.job_id.is_empty()
                && self
                    .job_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "job_id must be non-empty letters, digits, '_' or '-'"
        );
        ensure!(!self.root.as_os_str().is_empty(), "root must not be empty");
        ensure!(!self.job_dir.as_os_str().is_empty(), "job_dir must not be empty");
        validate_branch_name(&self.branch)?;
        ensure!(!self.strategy.trim().is_empty(), "strategy must not be empty");
        ensure!(self.max_attempts > 0, "max_attempts must be at least 1");
        ensure!(
            (1..=MAX_CHECK_REPEATS).contains(&self.check_repeats),
            "check_repeats must be between 1 and {MAX_CHECK_REPEATS}"
        );
        if !self.checks.is_empty() {
            verification::validate_checks(&self.checks)
                .map_err(|error| anyhow::anyhow!("invalid checks: {error}"))?;
        }
        Ok(())
    }

    pub fn is_controller(&self) -> bool {
        self.strategy == "controller"
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Freezing,
    Rewriting,
    Verifying,
    Delivering,
    Succeeded,
    CompletedWithGaps,
    Failed,
    Cancelled,
    Paused,
}

impl JobPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::CompletedWithGaps | Self::Failed | Self::Cancelled
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum JobStage {
    Freeze,
    Rewrite,
    Verify,
    Deliver,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JobState {
    pub schema_version: u32,
    pub job_id: String,
    pub phase: JobPhase,
    pub stage: JobStage,
    #[serde(default)]
    pub completed_stages: Vec<JobStage>,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub step_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    #[serde(default)]
    pub delivered: bool,
    #[serde(default)]
    pub verification_passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_summary: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl JobState {
    pub fn new(config: &JobConfig) -> Self {
        let now = unix_now();
        Self {
            schema_version: 1,
            job_id: config.job_id.clone(),
            phase: JobPhase::Queued,
            stage: JobStage::Freeze,
            completed_stages: Vec::new(),
            attempt: 0,
            step_count: 0,
            candidate: None,
            candidate_commit: None,
            selected: None,
            delivered: false,
            verification_passed: false,
            verification_summary: None,
            last_error: None,
            created_at: Some(now),
            updated_at: Some(now),
            extra: BTreeMap::new(),
        }
    }

    pub fn is_terminal(&self) -> bool {
        self.phase.is_terminal()
    }

    fn mark_stage_completed(&mut self, stage: JobStage) {
        if !self.completed_stages.contains(&stage) {
            self.completed_stages.push(stage);
        }
    }
}

// ---------------------------------------------------------------------------
// Append-only journal / ledger
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Running,
    Ok,
    Blocked,
    Error,
    Stopped,
    Cancelled,
}

impl Default for OperationStatus {
    fn default() -> Self {
        Self::Running
    }
}

impl OperationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Stopped => "stopped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactRef {
    pub id: String,
    pub kind: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OperationRecord {
    pub seq: u64,
    pub id: String,
    #[serde(default)]
    pub session: u64,
    pub tool: String,
    #[serde(default = "default_caller")]
    pub caller: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub status: OperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

fn default_caller() -> String {
    "owner".to_owned()
}

impl OperationRecord {
    pub fn new(tool: impl Into<String>, caller: impl Into<String>, params: Value) -> Self {
        Self {
            seq: 0,
            id: String::new(),
            session: 0,
            tool: tool.into(),
            caller: caller.into(),
            params,
            request_id: None,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            status: OperationStatus::Running,
            outcome: None,
            result: None,
            error: None,
            artifacts: Vec::new(),
            candidate: None,
            binding: None,
            extra: BTreeMap::new(),
        }
    }

    pub fn with_status(mut self, status: OperationStatus) -> Self {
        self.status = status;
        self
    }

    pub fn with_result(mut self, result: Value) -> Self {
        self.result = Some(result);
        self
    }

    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalRecord {
    Session {
        seq: u64,
        session: u64,
        reason: String,
        time: u64,
    },
    #[serde(rename = "op")]
    Operation(OperationRecord),
    // `kind` is emitted by the enum tag; newtype variants containing structs are flattened by
    // serde's internally-tagged representation, so the JSON line is a flat operation object.
}

impl JournalRecord {
    pub fn session(session: u64, reason: impl Into<String>, time: u64) -> Self {
        Self::Session {
            seq: 0,
            session,
            reason: reason.into(),
            time,
        }
    }

    pub fn operation(record: OperationRecord) -> Self {
        Self::Operation(record)
    }

    pub fn seq(&self) -> u64 {
        match self {
            Self::Session { seq, .. } => *seq,
            Self::Operation(record) => record.seq,
        }
    }

    pub fn as_operation(&self) -> Option<&OperationRecord> {
        match self {
            Self::Operation(record) => Some(record),
            Self::Session { .. } => None,
        }
    }
}

pub fn validate_request_id(request_id: &str) -> Result<()> {
    ensure!(
        !request_id.is_empty()
            && request_id.len() <= MAX_REQUEST_ID_LEN
            && !request_id.starts_with("op-")
            && request_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'),
        "A request id is 1 to 100 letters, digits, - or _ and does not start with op-"
    );
    Ok(())
}

#[derive(Clone, Debug)]
pub struct JobJournal {
    path: PathBuf,
}

impl JobJournal {
    pub fn open(job_dir: &Path) -> Self {
        Self {
            path: job_dir.join(JOURNAL_FILE),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn begin_session(&self, reason: &str) -> Result<u64> {
        let records = self.read_records(false)?;
        let session = records
            .iter()
            .filter_map(|record| match record {
                JournalRecord::Session { session, .. } => Some(*session),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1;
        self.append_record(JournalRecord::session(session, reason, unix_now()))?;
        Ok(session)
    }

    /// Append one record, assigning the next monotonic sequence number. An operation's id is always
    /// `op-<seq>`; a caller's `request_id`, when present, is stored separately for replay lookup.
    pub fn append_record(&self, mut record: JournalRecord) -> Result<JournalRecord> {
        ensure!(
            self.path.parent().is_some(),
            "journal path has no parent: {}",
            self.path.display()
        );
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create journal directory {}", parent.display()))?;
        }
        if let JournalRecord::Operation(operation) = &record {
            if let Some(request_id) = operation.request_id.as_deref() {
                validate_request_id(request_id)?;
            }
        }
        let seq = self.next_sequence()?;
        match &mut record {
            JournalRecord::Session { seq: field, .. } => *field = seq,
            JournalRecord::Operation(operation) => {
                operation.seq = seq;
                operation.id = format!("op-{seq}");
            }
        }
        let line = compact_canonical_line(&record)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("open journal {}", self.path.display()))?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
        file.sync_data()?;
        Ok(record)
    }

    pub fn append_operation(&self, operation: OperationRecord) -> Result<OperationRecord> {
        match self.append_record(JournalRecord::operation(operation))? {
            JournalRecord::Operation(operation) => Ok(operation),
            JournalRecord::Session { .. } => unreachable!("append_record preserved the variant"),
        }
    }

    fn next_sequence(&self) -> Result<u64> {
        if !self.path.exists() {
            return Ok(1);
        }
        let data = fs::read(&self.path)
            .with_context(|| format!("read journal {}", self.path.display()))?;
        if !data.is_empty() && !data.ends_with(b"\n") {
            // A crash can cut off only the line being written, the last one. Drop that tail.
            let keep = data
                .iter()
                .rposition(|&byte| byte == b'\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let file = OpenOptions::new()
                .write(true)
                .open(&self.path)
                .with_context(|| format!("open journal for truncation {}", self.path.display()))?;
            file.set_len(keep as u64)?;
            file.sync_all()?;
        }
        let records = self.read_records(false)?;
        Ok(records.iter().map(JournalRecord::seq).max().unwrap_or(0) + 1)
    }

    /// Read journal lines. Strict mode validates contiguous sequence numbers and rejects any
    /// unreadable line except a cut-off last line without a newline; lenient mode skips damaged
    /// lines (as the Python journal reader does for fixed jobs).
    pub fn read_records(&self, strict: bool) -> Result<Vec<JournalRecord>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let data = fs::read(&self.path)
            .with_context(|| format!("read journal {}", self.path.display()))?;
        let text = String::from_utf8_lossy(&data);
        let ends_with_newline = text.ends_with('\n');
        let mut lines: Vec<&str> = text.split('\n').collect();
        if ends_with_newline {
            lines.pop();
        }
        let mut records = Vec::new();
        let total = lines.len();
        for (index, line) in lines.into_iter().enumerate() {
            let cut_off = !ends_with_newline && index + 1 == total;
            match serde_json::from_str::<JournalRecord>(line) {
                Ok(record) => {
                    if strict && record.seq() != records.len() as u64 + 1 {
                        bail!("The job's operation journal changed");
                    }
                    records.push(record);
                }
                Err(error) => {
                    if strict && !cut_off {
                        bail!("The job's operation journal changed: {error}");
                    }
                }
            }
        }
        Ok(records)
    }

    pub fn read(&self) -> Result<Vec<JournalRecord>> {
        self.read_records(false)
    }

    pub fn operations(&self) -> Result<Vec<OperationRecord>> {
        Ok(self
            .read_records(false)?
            .into_iter()
            .filter_map(|record| match record {
                JournalRecord::Operation(operation) => Some(operation),
                JournalRecord::Session { .. } => None,
            })
            .collect())
    }

    /// Look up a previously journaled call by request id. A matching call returns its recorded
    /// operation; a different tool or different parameters under the same id is a conflict.
    pub fn replay_request(
        &self,
        tool: &str,
        params: &Value,
        request_id: &str,
    ) -> Result<Option<OperationRecord>> {
        validate_request_id(request_id)?;
        let wanted_params = canonicalize_value(params.clone());
        let record = self
            .read_records(false)?
            .into_iter()
            .filter_map(|record| match record {
                JournalRecord::Operation(operation) => Some(operation),
                JournalRecord::Session { .. } => None,
            })
            .find(|operation| operation.request_id.as_deref() == Some(request_id));
        let Some(operation) = record else {
            return Ok(None);
        };
        if operation.tool != tool || canonicalize_value(operation.params.clone()) != wanted_params {
            bail!(
                "Request id {request_id} already names another call ({} with its own parameters); use a new request id",
                operation.tool
            );
        }
        match operation.status {
            OperationStatus::Ok | OperationStatus::Blocked | OperationStatus::Running => {
                Ok(Some(operation))
            }
            OperationStatus::Error
            | OperationStatus::Stopped
            | OperationStatus::Cancelled => bail!(
                "The operation of request id {request_id} ended without a result ({}); use a new request id to call the tool again",
                operation.status.as_str()
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// Job store: layout, config/state, artifacts
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct JobStore {
    dir: PathBuf,
}

impl JobStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join(CONFIG_FILE)
    }

    pub fn state_path(&self) -> PathBuf {
        self.dir.join(STATE_FILE)
    }

    pub fn journal_path(&self) -> PathBuf {
        self.dir.join(JOURNAL_FILE)
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.dir.join(ARTIFACTS_DIR)
    }

    pub fn journal(&self) -> JobJournal {
        JobJournal::open(&self.dir)
    }

    pub fn ensure_dir(&self) -> Result<()> {
        ensure!(
            !self.dir.as_os_str().is_empty(),
            "job directory must not be empty"
        );
        if let Ok(meta) = fs::symlink_metadata(&self.dir) {
            ensure!(
                !meta.file_type().is_symlink(),
                "job directory must not be a symbolic link: {}",
                self.dir.display()
            );
            ensure!(
                meta.is_dir(),
                "job directory exists and is not a directory: {}",
                self.dir.display()
            );
            return Ok(());
        }
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("create job directory {}", self.dir.display()))
    }

    pub fn write_config(&self, config: &JobConfig) -> Result<()> {
        config.validate()?;
        self.ensure_dir()?;
        atomic_write_json(&self.config_path(), config)
    }

    pub fn read_config(&self) -> Result<JobConfig> {
        read_json(&self.config_path())
    }

    pub fn write_state(&self, state: &JobState) -> Result<()> {
        self.ensure_dir()?;
        atomic_write_json(&self.state_path(), state)
    }

    pub fn read_state(&self) -> Result<JobState> {
        read_json(&self.state_path())
    }

    /// Create the initial config and state files of a new job.
    pub fn init(&self, config: &JobConfig) -> Result<JobState> {
        config.validate()?;
        self.ensure_dir()?;
        let state = JobState::new(config);
        self.write_config(config)?;
        self.write_state(&state)?;
        Ok(state)
    }

    fn validate_artifact_kind(kind: &str) -> Result<()> {
        ensure!(!kind.is_empty(), "artifact kind must not be empty");
        ensure!(
            kind.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "artifact kind must be letters, digits, '_' or '-': {kind}"
        );
        Ok(())
    }

    fn validate_artifact_id(id: &str) -> Result<()> {
        ensure!(!id.is_empty(), "artifact id must not be empty");
        ensure!(
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "artifact id must be letters, digits, '_' or '-': {id}"
        );
        Ok(())
    }

    fn next_artifact_number(&self) -> Result<u64> {
        let directory = self.artifacts_dir();
        if !directory.is_dir() {
            return Ok(1);
        }
        let mut max = 0u64;
        for entry in
            fs::read_dir(&directory).with_context(|| format!("read {}", directory.display()))?
        {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            if stem.starts_with("candidate-") {
                continue;
            }
            let Some((prefix, suffix)) = stem.rsplit_once('-') else {
                continue;
            };
            if prefix.is_empty()
                || suffix.is_empty()
                || !suffix.bytes().all(|byte| byte.is_ascii_digit())
            {
                continue;
            }
            if let Ok(number) = suffix.parse::<u64>() {
                max = max.max(number);
            }
        }
        Ok(max + 1)
    }

    /// Store an immutable JSON artifact as `artifacts/<kind>-<n>.json` and return its reference
    /// with the SHA-256 of the exact bytes written.
    pub fn put_artifact(&self, kind: &str, value: &Value) -> Result<ArtifactRef> {
        Self::validate_artifact_kind(kind)?;
        let directory = self.artifacts_dir();
        fs::create_dir_all(&directory)
            .with_context(|| format!("create artifacts directory {}", directory.display()))?;
        let number = self.next_artifact_number()?;
        let id = format!("{kind}-{number}");
        let bytes = pretty_canonical_bytes(value)?;
        let path = directory.join(format!("{id}.json"));
        atomic_write_bytes(&path, &bytes)?;
        Ok(ArtifactRef {
            id,
            kind: kind.to_owned(),
            sha256: sha256_hex(&bytes),
        })
    }

    pub fn artifact_path(&self, reference: &ArtifactRef) -> Result<PathBuf> {
        Self::validate_artifact_id(&reference.id)?;
        Ok(self.artifacts_dir().join(format!("{}.json", reference.id)))
    }

    /// Read an artifact and verify its SHA-256 digest against the reference.
    pub fn read_artifact(&self, reference: &ArtifactRef) -> Result<Value> {
        let path = self.artifact_path(reference)?;
        let bytes = fs::read(&path).with_context(|| format!("read artifact {}", path.display()))?;
        let digest = sha256_hex(&bytes);
        if digest != reference.sha256 {
            bail!("Saved evidence artifact changed: {}", reference.id);
        }
        serde_json::from_slice(&bytes)
            .with_context(|| format!("parse artifact {}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// Workspaces: original/candidate paths and branch names (directories only)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobWorkspaces {
    pub root: PathBuf,
    pub job_dir: PathBuf,
    pub candidate_branch: String,
    pub original_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceStatus {
    pub job_dir_exists: bool,
    pub original_exists: bool,
    pub candidate_exists: bool,
}

impl JobWorkspaces {
    pub fn new(
        root: impl Into<PathBuf>,
        job_dir: impl Into<PathBuf>,
        candidate_branch: impl Into<String>,
        original_branch: impl Into<String>,
        base_commit: Option<String>,
    ) -> Result<Self> {
        let root = root.into();
        let job_dir = job_dir.into();
        ensure!(!root.as_os_str().is_empty(), "root must not be empty");
        ensure!(!job_dir.as_os_str().is_empty(), "job_dir must not be empty");
        let candidate_branch = candidate_branch.into();
        let original_branch = original_branch.into();
        validate_branch_name(&candidate_branch)?;
        validate_branch_name(&original_branch)?;
        ensure!(
            candidate_branch != original_branch,
            "candidate and original branches must differ"
        );
        Ok(Self {
            root,
            job_dir,
            candidate_branch,
            original_branch,
            base_commit,
        })
    }

    pub fn from_config(config: &JobConfig) -> Result<Self> {
        config.validate()?;
        let original_branch = config
            .extra
            .get("original_branch")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("nanolize-original-{}", config.job_id));
        let base_commit = (!config.base_commit.trim().is_empty())
            .then(|| config.base_commit.clone());
        Self::new(
            config.root.clone(),
            config.job_dir.clone(),
            config.branch.clone(),
            original_branch,
            base_commit,
        )
    }

    pub fn candidate_worktree(&self) -> PathBuf {
        self.job_dir.join(WORKTREE_DIR)
    }

    pub fn original_worktree(&self) -> PathBuf {
        self.job_dir.join(ORIGINAL_WORKTREE_DIR)
    }

    pub fn candidate_path(&self, relative: &Path) -> Result<PathBuf> {
        validate_relative_path(relative)?;
        Ok(self.candidate_worktree().join(relative))
    }

    pub fn original_path(&self, relative: &Path) -> Result<PathBuf> {
        validate_relative_path(relative)?;
        Ok(self.original_worktree().join(relative))
    }

    fn ensure_real_directory(path: &Path, label: &str) -> Result<()> {
        if let Ok(meta) = fs::symlink_metadata(path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "{label} must not be a symbolic link: {}",
                path.display()
            );
            ensure!(
                meta.is_dir(),
                "{label} exists and is not a directory: {}",
                path.display()
            );
            return Ok(());
        }
        fs::create_dir_all(path).with_context(|| format!("create {label} {}", path.display()))?;
        let meta = fs::symlink_metadata(path)
            .with_context(|| format!("inspect {label} {}", path.display()))?;
        ensure!(
            !meta.file_type().is_symlink() && meta.is_dir(),
            "{label} is not a real directory: {}",
            path.display()
        );
        Ok(())
    }

    /// Create the job directory and both worktree directories. This touches only directories and
    /// never runs `git worktree`, `git branch`, `git reset`, or any other Git command.
    pub fn create_directories(&self) -> Result<()> {
        validate_branch_name(&self.candidate_branch)?;
        validate_branch_name(&self.original_branch)?;
        Self::ensure_real_directory(&self.job_dir, "job directory")?;
        Self::ensure_real_directory(&self.job_dir.join(ORIGINAL_WORKTREE_DIR), "original worktree")?;
        Self::ensure_real_directory(&self.job_dir.join(WORKTREE_DIR), "candidate worktree")?;
        Ok(())
    }

    pub fn check_directories(&self) -> Result<()> {
        validate_branch_name(&self.candidate_branch)?;
        validate_branch_name(&self.original_branch)?;
        for (path, label) in [
            (self.job_dir.clone(), "job directory"),
            (self.original_worktree(), "original worktree"),
            (self.candidate_worktree(), "candidate worktree"),
        ] {
            let meta = fs::symlink_metadata(&path)
                .with_context(|| format!("missing {label}: {}", path.display()))?;
            ensure!(
                !meta.file_type().is_symlink(),
                "{label} must not be a symbolic link: {}",
                path.display()
            );
            ensure!(
                meta.is_dir(),
                "{label} is not a directory: {}",
                path.display()
            );
        }
        Ok(())
    }

    pub fn status(&self) -> Result<WorkspaceStatus> {
        let exists_dir = |path: &Path| {
            fs::symlink_metadata(path)
                .map(|meta| !meta.file_type().is_symlink() && meta.is_dir())
                .unwrap_or(false)
        };
        Ok(WorkspaceStatus {
            job_dir_exists: exists_dir(&self.job_dir),
            original_exists: exists_dir(&self.original_worktree()),
            candidate_exists: exists_dir(&self.candidate_worktree()),
        })
    }
}

// ---------------------------------------------------------------------------
// Deterministic job-runner step loop skeleton
// ---------------------------------------------------------------------------

/// Check totals for job/review status snapshots.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CheckCounts {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub not_run: usize,
}

/// Outcome of running a job's configured candidate checks once in the verifying stage.
#[derive(Clone, Debug)]
pub struct CheckRunOutcome {
    pub passed: bool,
    /// Compact summary persisted in `JobState.verification_summary` (no captured stream text).
    pub summary: Value,
    /// Full summary stored as the immutable `verification` artifact (includes stream text).
    pub full_summary: Value,
    pub artifact: ArtifactRef,
    pub counts: CheckCounts,
    pub journal_id: String,
}

/// Execute configured checks against `cwd` through the native verification core.
///
/// Every check runs through `verification::run_check`; when `repeats > 1` it runs through
/// `verification::run_repeated` and must be exit- and output-stable to pass. The full result is
/// saved as a SHA-256 `verification` artifact on `store`'s `JobStore`, and a `run_checks`
/// operation referencing it is appended to the job journal. No shell is spawned by this layer.
pub fn run_candidate_checks(
    store: &JobStore,
    checks: &[CheckDefinition],
    repeats: u32,
    cwd: &Path,
    context: Value,
) -> Result<CheckRunOutcome> {
    ensure!(!checks.is_empty(), "no checks are configured for this job");
    ensure!(
        (1..=MAX_CHECK_REPEATS).contains(&repeats),
        "check repeats must be between 1 and {MAX_CHECK_REPEATS}"
    );
    ensure!(
        cwd.is_dir(),
        "check working directory does not exist: {}",
        cwd.display()
    );
    let mut full_entries = Vec::with_capacity(checks.len());
    let mut compact_entries = Vec::with_capacity(checks.len());
    let mut names = Vec::with_capacity(checks.len());
    let mut passed_count = 0usize;
    for check in checks {
        names.push(check.name.clone());
        let options = RunOptions::new(cwd).with_compare(check.compare);
        let (passed, entry) = if repeats == 1 {
            let result = verification::run_check(check, &options);
            let passed = result.status.passed();
            let mut entry = result.to_json(&check.name);
            if let Some(object) = entry.as_object_mut() {
                object.insert("passed".to_owned(), serde_json::json!(passed));
                object.insert("compare".to_owned(), serde_json::json!(check.compare.as_str()));
                object.insert("repeat_runs".to_owned(), serde_json::json!(1));
                object.insert("argv".to_owned(), serde_json::json!(&check.argv));
                object.insert("timeout".to_owned(), serde_json::json!(check.timeout));
                object.insert("role".to_owned(), serde_json::json!(check.role.as_str()));
            }
            (passed, entry)
        } else {
            let stability = verification::run_repeated(check, &options, repeats as usize)
                .map_err(|error| anyhow::anyhow!("check {}: {}", check.name, error))?;
            let passed =
                stability.first.status.passed() && stability.exit_stable && stability.output_stable;
            let mut entry = stability.first.to_json(&check.name);
            if let Some(object) = entry.as_object_mut() {
                object.insert("passed".to_owned(), serde_json::json!(passed));
                object.insert("compare".to_owned(), serde_json::json!(check.compare.as_str()));
                object.insert("repeat_runs".to_owned(), serde_json::json!(repeats));
                object.insert("argv".to_owned(), serde_json::json!(&check.argv));
                object.insert("timeout".to_owned(), serde_json::json!(check.timeout));
                object.insert("role".to_owned(), serde_json::json!(check.role.as_str()));
                object.insert("exit_stable".to_owned(), serde_json::json!(stability.exit_stable));
                object.insert("output_stable".to_owned(), serde_json::json!(stability.output_stable));
                object.insert("stability".to_owned(), stability.to_json());
            }
            (passed, entry)
        };
        if passed {
            passed_count += 1;
        }
        let mut compact = entry.clone();
        if let Some(object) = compact.as_object_mut() {
            object.remove("stdout");
            object.remove("stderr");
        }
        full_entries.push(entry);
        compact_entries.push(compact);
    }
    let total = checks.len();
    let failed_count = total - passed_count;
    let passed = failed_count == 0;
    let counts = CheckCounts {
        total,
        passed: passed_count,
        failed: failed_count,
        not_run: 0,
    };
    let make_summary = |entries: Vec<Value>| -> Value {
        serde_json::json!({
            "schema_version": 1,
            "kind": "candidate_checks",
            "passed": passed,
            "total": total,
            "passed_count": passed_count,
            "failed_count": failed_count,
            "repeats": repeats,
            "checks": entries,
            "context": &context,
        })
    };
    let full_summary = make_summary(full_entries);
    let artifact = store.put_artifact("verification", &full_summary)?;
    let mut summary = make_summary(compact_entries);
    summary["artifact"] = serde_json::json!(&artifact);
    let mut operation = OperationRecord::new(
        "run_checks",
        "live_runtime",
        serde_json::json!({
            "job_id": context.get("job_id"),
            "candidate": context.get("candidate"),
            "checks": &names,
            "repeats": repeats,
        }),
    );
    operation.status = if passed {
        OperationStatus::Ok
    } else {
        OperationStatus::Blocked
    };
    operation.artifacts.push(artifact.clone());
    operation.result = Some(serde_json::json!({
        "passed": passed,
        "total": total,
        "passed_count": passed_count,
        "failed_count": failed_count,
        "repeats": repeats,
        "checks": &names,
    }));
    let appended = store.journal().append_operation(operation)?;
    Ok(CheckRunOutcome {
        passed,
        summary,
        full_summary,
        artifact,
        counts,
        journal_id: appended.id,
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepAction {
    BeginFreeze,
    FinishFreeze,
    AwaitCandidate,
    BeginVerify,
    RunChecks,
    AwaitVerification,
    FinishVerify,
    FinishDeliver,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StepReport {
    pub action: StepAction,
    pub phase_before: JobPhase,
    pub phase_after: JobPhase,
    pub stage_before: JobStage,
    pub stage_after: JobStage,
    pub advanced: bool,
    pub message: String,
    pub step_count: u64,
}

pub struct JobRunner {
    store: JobStore,
    config: JobConfig,
    state: JobState,
}

impl JobRunner {
    pub fn initialize(store: JobStore, config: &JobConfig) -> Result<Self> {
        ensure!(
            !store.state_path().exists(),
            "job state already exists: {}",
            store.state_path().display()
        );
        let state = store.init(config)?;
        Ok(Self {
            store,
            config: config.clone(),
            state,
        })
    }

    pub fn load(store: JobStore) -> Result<Self> {
        let config = store.read_config()?;
        config.validate()?;
        let state = store.read_state()?;
        Ok(Self {
            store,
            config,
            state,
        })
    }

    pub fn config(&self) -> &JobConfig {
        &self.config
    }

    pub fn state(&self) -> &JobState {
        &self.state
    }

    pub fn store(&self) -> &JobStore {
        &self.store
    }

    pub fn workspaces(&self) -> Result<JobWorkspaces> {
        JobWorkspaces::from_config(&self.config)
    }

    fn ensure_not_terminal(&self, action: &str) -> Result<()> {
        ensure!(
            !self.state.phase.is_terminal(),
            "cannot {action}: job {} is terminal ({:?})",
            self.config.job_id,
            self.state.phase
        );
        Ok(())
    }

    /// Attach or replace the job's configured checks and repeat count while the job is active.
    pub fn set_checks(&mut self, checks: Vec<CheckDefinition>, repeats: Option<u32>) -> Result<()> {
        self.ensure_not_terminal("set checks")?;
        let repeats = repeats.unwrap_or(self.config.check_repeats);
        ensure!(
            (1..=MAX_CHECK_REPEATS).contains(&repeats),
            "check repeats must be between 1 and {MAX_CHECK_REPEATS}"
        );
        if !checks.is_empty() {
            verification::validate_checks(&checks)
                .map_err(|error| anyhow::anyhow!("invalid checks: {error}"))?;
        }
        let mut config = self.config.clone();
        config.checks = checks;
        config.check_repeats = repeats;
        config.validate()?;
        self.store.write_config(&config)?;
        self.config = config;
        Ok(())
    }

    pub fn record_candidate(&mut self, candidate_id: &str, commit: &str) -> Result<()> {
        self.ensure_not_terminal("record a candidate")?;
        ensure!(!candidate_id.trim().is_empty(), "candidate id must not be empty");
        ensure!(!commit.trim().is_empty(), "candidate commit must not be empty");
        self.state.candidate = Some(candidate_id.to_owned());
        self.state.candidate_commit = Some(commit.to_owned());
        self.state.verification_passed = false;
        self.state.verification_summary = None;
        self.state.updated_at = Some(unix_now());
        self.store.write_state(&self.state)
    }

    pub fn record_verification(&mut self, passed: bool, summary: Option<Value>) -> Result<()> {
        self.ensure_not_terminal("record verification")?;
        self.state.verification_passed = passed;
        self.state.verification_summary = summary;
        self.state.updated_at = Some(unix_now());
        self.store.write_state(&self.state)
    }

    /// Advance the job by one deterministic state transition. Steps that need an authoring agent
    /// or real check execution return `advanced = false` and leave the persisted state unchanged.
    pub fn step(&mut self) -> Result<StepReport> {
        let phase_before = self.state.phase;
        let stage_before = self.state.stage;

        let (action, advanced, message) = if self.state.phase.is_terminal() {
            (StepAction::Done, false, "job is terminal".to_owned())
        } else {
            match self.state.phase {
                JobPhase::Queued => {
                    self.state.phase = JobPhase::Freezing;
                    self.state.stage = JobStage::Freeze;
                    (
                        StepAction::BeginFreeze,
                        true,
                        "freeze started".to_owned(),
                    )
                }
                JobPhase::Freezing => {
                    self.state.mark_stage_completed(JobStage::Freeze);
                    self.state.stage = JobStage::Rewrite;
                    self.state.phase = JobPhase::Rewriting;
                    (
                        StepAction::FinishFreeze,
                        true,
                        "freeze completed; awaiting candidate".to_owned(),
                    )
                }
                JobPhase::Rewriting => {
                    if self.state.candidate.is_none() && self.state.candidate_commit.is_none() {
                        (
                            StepAction::AwaitCandidate,
                            false,
                            "awaiting a candidate from an authoring step".to_owned(),
                        )
                    } else {
                        self.state.mark_stage_completed(JobStage::Rewrite);
                        self.state.stage = JobStage::Verify;
                        self.state.phase = JobPhase::Verifying;
                        (
                            StepAction::BeginVerify,
                            true,
                            "candidate ready; verification pending".to_owned(),
                        )
                    }
                }
                JobPhase::Verifying => {
                    if self.state.verification_summary.is_none() && !self.config.checks.is_empty() {
                        let cwd = self.workspaces()?.candidate_worktree();
                        let context = serde_json::json!({
                            "job_id": self.config.job_id,
                            "candidate": self.state.candidate,
                            "source": "job_runner",
                        });
                        let outcome = run_candidate_checks(
                            &self.store,
                            &self.config.checks,
                            self.config.check_repeats,
                            &cwd,
                            context,
                        )?;
                        self.state.verification_passed = outcome.passed;
                        self.state.verification_summary = Some(outcome.summary);
                        self.state.extra.insert(
                            "verification_artifact".to_owned(),
                            serde_json::to_value(&outcome.artifact)?,
                        );
                        self.state.extra.insert(
                            "check_counts".to_owned(),
                            serde_json::to_value(&outcome.counts)?,
                        );
                        if outcome.passed {
                            (
                                StepAction::RunChecks,
                                true,
                                format!(
                                    "candidate checks passed ({}/{}); ready to finish verification",
                                    outcome.counts.passed, outcome.counts.total
                                ),
                            )
                        } else {
                            self.state.phase = JobPhase::Failed;
                            let failed_names: Vec<&str> = outcome
                                .full_summary["checks"]
                                .as_array()
                                .map(|rows| {
                                    rows.iter()
                                        .filter(|row| row["passed"] == false)
                                        .filter_map(|row| row["name"].as_str())
                                        .collect()
                                })
                                .unwrap_or_default();
                            let message = format!(
                                "candidate checks failed ({}/{}): {}",
                                outcome.counts.failed,
                                outcome.counts.total,
                                if failed_names.is_empty() {
                                    "check failed".to_owned()
                                } else {
                                    failed_names.join(", ")
                                }
                            );
                            self.state.last_error = Some(message.clone());
                            (
                                StepAction::RunChecks,
                                true,
                                format!("{message}; job failed"),
                            )
                        }
                    } else if !self.state.verification_passed {
                        (
                            StepAction::AwaitVerification,
                            false,
                            "awaiting verification result".to_owned(),
                        )
                    } else {
                        self.state.mark_stage_completed(JobStage::Verify);
                        self.state.stage = JobStage::Deliver;
                        self.state.phase = JobPhase::Delivering;
                        (
                            StepAction::FinishVerify,
                            true,
                            "verification passed; ready to deliver".to_owned(),
                        )
                    }
                }
                JobPhase::Delivering => {
                    self.state.delivered = true;
                    if self.state.selected.is_none() {
                        self.state.selected = self.state.candidate.clone();
                    }
                    self.state.mark_stage_completed(JobStage::Deliver);
                    self.state.stage = JobStage::Done;
                    self.state.phase = JobPhase::Succeeded;
                    (
                        StepAction::FinishDeliver,
                        true,
                        "job delivered".to_owned(),
                    )
                }
                JobPhase::Paused => (
                    StepAction::Done,
                    false,
                    "job is paused".to_owned(),
                ),
                JobPhase::Succeeded
                | JobPhase::CompletedWithGaps
                | JobPhase::Failed
                | JobPhase::Cancelled => {
                    (StepAction::Done, false, "job is terminal".to_owned())
                }
            }
        };

        if advanced {
            self.state.step_count += 1;
            self.state.updated_at = Some(unix_now());
            self.store.write_state(&self.state)?;
        }

        Ok(StepReport {
            action,
            phase_before,
            phase_after: self.state.phase,
            stage_before,
            stage_after: self.state.stage,
            advanced,
            message,
            step_count: self.state.step_count,
        })
    }

    pub fn run_steps(&mut self, max_steps: usize) -> Result<Vec<StepReport>> {
        let mut reports = Vec::new();
        for _ in 0..max_steps {
            let report = self.step()?;
            let advanced = report.advanced;
            reports.push(report);
            if !advanced {
                break;
            }
        }
        Ok(reports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "subnano-job-runtime-{label}-{}-{nanos}-{counter}",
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

    fn sample_config(root: &Path) -> JobConfig {
        let job_dir = root.join("job");
        let branch = branch_for_job("abcdef0123456789").expect("branch");
        JobConfig::new(
            "abcdef0123456789",
            root.join("repo"),
            &job_dir,
            branch,
            "0123456789abcdef0123456789abcdef01234567",
        )
    }

    #[test]
    fn state_and_config_roundtrip_atomic_json() {
        let temp = TempDir::new("roundtrip");
        let config = sample_config(&temp.path);
        let store = JobStore::new(&config.job_dir);
        let mut state = store.init(&config).expect("init job");

        let loaded_config = store.read_config().expect("read config");
        assert_eq!(loaded_config, config);
        let loaded_state = store.read_state().expect("read state");
        assert_eq!(loaded_state, state);
        assert_eq!(loaded_state.phase, JobPhase::Queued);
        assert_eq!(loaded_state.stage, JobStage::Freeze);
        assert_eq!(loaded_state.schema_version, 1);

        state.phase = JobPhase::Verifying;
        state.stage = JobStage::Verify;
        state.completed_stages = vec![JobStage::Freeze, JobStage::Rewrite];
        state.candidate = Some("candidate-1".to_owned());
        state.extra.insert("note".to_owned(), json!({"b": 2, "a": 1}));
        store.write_state(&state).expect("write state");

        // Canonical pretty JSON writes sorted keys and a trailing newline.
        let raw = fs::read_to_string(store.state_path()).expect("state text");
        assert!(raw.ends_with('\n'));
        assert!(raw.find("\"attempt\"").unwrap() < raw.find("\"candidate\"").unwrap());
        assert!(raw.find("\"candidate\"").unwrap() < raw.find("\"completed_stages\"").unwrap());
        let reloaded: JobState = read_json(&store.state_path()).expect("read state json");
        assert_eq!(reloaded, state);

        // No temp files are left behind after atomic writes.
        let leftovers: Vec<_> = fs::read_dir(&config.job_dir)
            .expect("read job dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn journal_append_read_canonical_and_replay() {
        let temp = TempDir::new("journal");
        let store = JobStore::new(temp.path.join("job"));
        store.ensure_dir().expect("job dir");
        let journal = store.journal();

        let session = journal.begin_session("start").expect("session");
        assert_eq!(session, 1);
        let session2 = journal.begin_session("resume").expect("session 2");
        assert_eq!(session2, 2);

        let mut first = OperationRecord::new(
            "compare_behavior",
            "owner",
            json!({"z": 1, "a": {"y": 2, "b": 3}}),
        )
        .with_status(OperationStatus::Ok)
        .with_result(json!({"passed": true}))
        .with_request_id("req-alpha");
        first.session = session;
        first.artifact_stub_for_test();
        let appended = journal.append_operation(first).expect("append op");
        assert_eq!(appended.seq, 3);
        assert_eq!(appended.id, "op-3");

        let second = OperationRecord::new("save_candidate", "owner", json!({"reason": "draft"}))
            .with_status(OperationStatus::Ok)
            .with_result(json!({"candidate": "candidate-1"}));
        let appended2 = journal.append_operation(second).expect("append op 2");
        assert_eq!(appended2.seq, 4);
        assert_eq!(appended2.id, "op-4");

        // Every line is canonical compact JSON with sorted keys.
        let text = fs::read_to_string(journal.path()).expect("journal text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("{\"kind\":\"session\""));
        for line in &lines {
            let value: Value = serde_json::from_str(line).expect("line json");
            let object = value.as_object().expect("object line");
            let keys: Vec<&String> = object.keys().collect();
            let mut sorted = keys.clone();
            sorted.sort();
            assert_eq!(keys, sorted, "line keys are canonically sorted: {line}");
            assert!(!line.contains('\n'));
        }
        let op_line: Value = serde_json::from_str(lines[2]).expect("op line");
        assert_eq!(op_line["kind"], "op");
        assert_eq!(op_line["seq"], 3);
        assert_eq!(op_line["id"], "op-3");
        assert_eq!(op_line["request_id"], "req-alpha");

        let records = journal.read().expect("read journal");
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].seq(), 1);
        assert!(matches!(records[0], JournalRecord::Session { session: 1, .. }));
        assert_eq!(records[2].seq(), op_line["seq"].as_u64().unwrap());
        let strict = journal.read_records(true).expect("strict journal");
        assert_eq!(strict.len(), 4);

        // Idempotent replay lookup: same tool and params returns the recorded operation.
        let replay = journal
            .replay_request(
                "compare_behavior",
                &json!({"a": {"b": 3, "y": 2}, "z": 1}),
                "req-alpha",
            )
            .expect("replay")
            .expect("recorded");
        assert_eq!(replay.id, "op-3");
        assert_eq!(replay.result, Some(json!({"passed": true})));

        // Another tool or other parameters under the same id is a conflict.
        let wrong_tool = journal
            .replay_request("other_tool", &json!({"z": 1}), "req-alpha")
            .expect_err("conflicting tool");
        assert!(wrong_tool.to_string().contains("already names another call"));
        let wrong_params = journal
            .replay_request(
                "compare_behavior",
                &json!({"z": 2, "a": {"y": 2, "b": 3}}),
                "req-alpha",
            )
            .expect_err("conflicting params");
        assert!(wrong_params.to_string().contains("already names another call"));

        assert!(journal
            .replay_request("compare_behavior", &json!({}), "unknown-request")
            .expect("missing request")
            .is_none());
        assert!(journal
            .replay_request("compare_behavior", &json!({}), "op-3")
            .is_err());

        // A failed operation cannot be replayed as a result.
        let mut failed = OperationRecord::new("run_check", "owner", json!({"name": "c"}))
            .with_status(OperationStatus::Error)
            .with_request_id("req-failed");
        failed.error = Some("boom".to_owned());
        journal.append_operation(failed).expect("append failed");
        let failed_replay = journal
            .replay_request("run_check", &json!({"name": "c"}), "req-failed")
            .expect_err("failed replay");
        assert!(failed_replay.to_string().contains("ended without a result"));

        // A cut-off final line is dropped and the next sequence continues monotonically.
        use std::io::Write as _;
        let mut file = OpenOptions::new()
            .append(true)
            .open(journal.path())
            .expect("open journal");
        file.write_all(b"{\"kind\":\"session\",\"seq\":99")
            .expect("write partial");
        drop(file);
        let next = journal
            .begin_session("after-crash")
            .expect("session after crash");
        assert_eq!(next, 3);
        let after = journal.read().expect("read after crash");
        assert_eq!(after.last().expect("last").seq(), 6);
    }

    impl OperationRecord {
        fn artifact_stub_for_test(&mut self) {
            self.artifacts.push(ArtifactRef {
                id: "verification-1".to_owned(),
                kind: "verification".to_owned(),
                sha256: "0".repeat(64),
            });
        }
    }

    #[test]
    fn artifact_store_hashes_and_verifies_content() {
        let temp = TempDir::new("artifact");
        let store = JobStore::new(temp.path.join("job"));
        store.ensure_dir().expect("job dir");

        let first = store
            .put_artifact("verification", &json!({"passed": true, "checks": 3}))
            .expect("put artifact");
        assert_eq!(first.id, "verification-1");
        assert_eq!(first.kind, "verification");
        assert_eq!(first.sha256.len(), 64);
        assert!(first.sha256.bytes().all(|b| b.is_ascii_hexdigit()));

        let path = store.artifact_path(&first).expect("artifact path");
        let bytes = fs::read(&path).expect("artifact bytes");
        assert_eq!(first.sha256, sha256_hex(&bytes));
        assert!(bytes.ends_with(b"\n"));
        let loaded = store.read_artifact(&first).expect("read artifact");
        assert_eq!(loaded, json!({"passed": true, "checks": 3}));

        let second = store
            .put_artifact("note", &json!({"text": "hello"}))
            .expect("put second");
        assert_eq!(second.id, "note-2");
        assert_eq!(store.read_artifact(&second).expect("read second"), json!({"text": "hello"}));

        // Tampered content fails the digest check.
        let mut tampered = bytes.clone();
        let position = tampered
            .iter()
            .position(|&b| b == b't')
            .expect("true in payload");
        tampered[position] = b'f';
        fs::write(&path, tampered).expect("tamper artifact");
        let error = store.read_artifact(&first).expect_err("tampered artifact");
        assert!(error.to_string().contains("Saved evidence artifact changed"));

        // Artifact ids cannot escape the artifacts directory.
        let bad = ArtifactRef {
            id: "../escape".to_owned(),
            kind: "note".to_owned(),
            sha256: "0".repeat(64),
        };
        assert!(store.artifact_path(&bad).is_err());
    }

    #[test]
    fn workspace_paths_branches_and_directories() {
        assert!(validate_relative_path(Path::new("src/lib.rs")).is_ok());
        assert!(validate_relative_path(Path::new("./src/./lib.rs")).is_ok());
        assert!(validate_relative_path(Path::new("../escape")).is_err());
        assert!(validate_relative_path(Path::new("src/../../escape")).is_err());
        assert!(validate_relative_path(Path::new("/absolute/path")).is_err());
        assert!(validate_relative_path(Path::new("C:\\absolute\\path")).is_err());

        assert!(validate_branch_name("codex/nanolize-abc123").is_ok());
        assert!(validate_branch_name("nanolize-original-abc123").is_ok());
        for bad in [
            "",
            "../escape",
            "has space",
            "bad..name",
            "bad.lock",
            "bad//name",
            "/leading",
            "trailing/",
            "component/.hidden",
            "bad~1",
            "bad:name",
            "bad@{name",
        ] {
            assert!(validate_branch_name(bad).is_err(), "expected invalid branch: {bad:?}");
        }

        let temp = TempDir::new("workspace");
        let config = sample_config(&temp.path);
        let workspaces = JobWorkspaces::from_config(&config).expect("workspaces");
        assert_eq!(workspaces.candidate_branch, config.branch);
        assert_eq!(
            workspaces.original_branch,
            "nanolize-original-abcdef0123456789"
        );
        assert_eq!(
            workspaces.candidate_worktree(),
            config.job_dir.join("worktree")
        );
        assert_eq!(
            workspaces.original_worktree(),
            config.job_dir.join("original-worktree")
        );

        // Check before create reports missing directories.
        assert!(workspaces.check_directories().is_err());
        let status = workspaces.status().expect("status");
        assert!(!status.original_exists && !status.candidate_exists);

        workspaces.create_directories().expect("create dirs");
        workspaces.check_directories().expect("check dirs");
        let status = workspaces.status().expect("status");
        assert!(status.job_dir_exists && status.original_exists && status.candidate_exists);

        assert_eq!(
            workspaces
                .candidate_path(Path::new("src/lib.rs"))
                .expect("candidate path"),
            workspaces.candidate_worktree().join("src/lib.rs")
        );
        assert_eq!(
            workspaces
                .original_path(Path::new("tests/test_x.rs"))
                .expect("original path"),
            workspaces.original_worktree().join("tests/test_x.rs")
        );
        assert!(workspaces.candidate_path(Path::new("../outside")).is_err());
        assert!(workspaces.original_path(Path::new("C:/outside")).is_err());

        // Calling create again is idempotent for directories.
        workspaces.create_directories().expect("create dirs again");
        assert_eq!(workspaces.root, temp.path.join("repo"));
    }

    #[test]
    fn deterministic_step_loop_advances_and_persists() {
        let temp = TempDir::new("steps");
        let config = sample_config(&temp.path);
        let store = JobStore::new(&config.job_dir);
        let mut runner = JobRunner::initialize(store.clone(), &config).expect("init runner");

        let first = runner.step().expect("step 1");
        assert_eq!(first.action, StepAction::BeginFreeze);
        assert!(first.advanced);
        assert_eq!(first.phase_before, JobPhase::Queued);
        assert_eq!(first.phase_after, JobPhase::Freezing);
        assert_eq!(runner.state().step_count, 1);

        let second = runner.step().expect("step 2");
        assert_eq!(second.action, StepAction::FinishFreeze);
        assert!(second.advanced);
        assert_eq!(second.phase_after, JobPhase::Rewriting);
        assert_eq!(second.stage_after, JobStage::Rewrite);

        // Without an authoring step there is no candidate, so the loop blocks deterministically.
        let blocked = runner.step().expect("blocked step");
        assert_eq!(blocked.action, StepAction::AwaitCandidate);
        assert!(!blocked.advanced);
        assert_eq!(blocked.phase_after, JobPhase::Rewriting);
        assert_eq!(runner.state().step_count, 2);
        let stored = store.read_state().expect("persisted state");
        assert_eq!(stored.step_count, 2);
        assert_eq!(stored.phase, JobPhase::Rewriting);

        // Recording a candidate lets the next step begin verification.
        runner
            .record_candidate("candidate-1", "1111111111111111111111111111111111111111")
            .expect("record candidate");
        let begin_verify = runner.step().expect("begin verify");
        assert_eq!(begin_verify.action, StepAction::BeginVerify);
        assert!(begin_verify.advanced);
        assert_eq!(begin_verify.phase_after, JobPhase::Verifying);
        assert_eq!(begin_verify.stage_after, JobStage::Verify);

        let awaiting = runner.step().expect("await verification");
        assert_eq!(awaiting.action, StepAction::AwaitVerification);
        assert!(!awaiting.advanced);

        runner
            .record_verification(true, Some(json!({"passed": 3, "failed": 0})))
            .expect("record verification");
        let finish_verify = runner.step().expect("finish verify");
        assert_eq!(finish_verify.action, StepAction::FinishVerify);
        assert!(finish_verify.advanced);
        assert_eq!(finish_verify.phase_after, JobPhase::Delivering);
        assert_eq!(finish_verify.stage_after, JobStage::Deliver);

        let deliver = runner.step().expect("deliver");
        assert_eq!(deliver.action, StepAction::FinishDeliver);
        assert!(deliver.advanced);
        assert_eq!(deliver.phase_after, JobPhase::Succeeded);
        assert_eq!(deliver.stage_after, JobStage::Done);
        assert_eq!(deliver.step_count, 5);
        assert!(runner.state().delivered);
        assert_eq!(runner.state().selected.as_deref(), Some("candidate-1"));
        assert_eq!(
            runner.state().completed_stages,
            vec![
                JobStage::Freeze,
                JobStage::Rewrite,
                JobStage::Verify,
                JobStage::Deliver
            ]
        );

        let done = runner.step().expect("done");
        assert_eq!(done.action, StepAction::Done);
        assert!(!done.advanced);
        assert_eq!(done.message, "job is terminal");

        // Reloading from disk gives the same state, and terminal record calls are refused.
        let mut reloaded = JobRunner::load(store.clone()).expect("reload runner");
        assert_eq!(reloaded.state().phase, JobPhase::Succeeded);
        assert_eq!(reloaded.state().step_count, 5);
        assert!(reloaded.record_candidate("candidate-2", "deadbeef").is_err());
        assert!(reloaded.record_verification(true, None).is_err());
        assert!(JobRunner::initialize(store, &config).is_err());

        // run_steps stops at the first non-advancing step.
        let temp2 = TempDir::new("steps-loop");
        let config2 = sample_config(&temp2.path);
        let store2 = JobStore::new(&config2.job_dir);
        let mut runner2 = JobRunner::initialize(store2, &config2).expect("init runner 2");
        let reports = runner2.run_steps(10).expect("run steps");
        assert_eq!(reports.len(), 3);
        assert_eq!(
            reports
                .iter()
                .map(|report| report.action)
                .collect::<Vec<_>>(),
            vec![
                StepAction::BeginFreeze,
                StepAction::FinishFreeze,
                StepAction::AwaitCandidate
            ]
        );
    }
}
