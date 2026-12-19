//! Extended runtime primitives for Sub Nano Rust.
//!
//! Provides:
//! - [`ProcessLock`]: cross-process advisory lockfile using atomic `create_new(true)`,
//!   JSON metadata (`pid`, `owner`, `acquired_ms`, `label`), stale-lock detection,
//!   bounded wait timeout, and RAII [`Drop`] release (zero `unsafe`).
//! - [`run_with_repair`]: budgeted retry/repair loop with attempt, wall-time, cost,
//!   and token caps. Stops immediately on terminal or [`AttemptOutcome::Unknown`]
//!   outcomes (never blind-retrying uncertain side effects) and records a full ledger.
//! - Git worktree & checkpoint helpers backed by bounded `std::process::Command`
//!   executions (explicit argv, no shell, pipe-safe timeout handling).
//! - [`evaluate_checkless_job`]: explicit honest policy evaluator for jobs that carry
//!   no automated verification checks.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(25);
const GIT_MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;
const GIT_MAX_STDERR_BYTES: usize = 1024 * 1024;

/// Current wall-clock timestamp in Unix epoch milliseconds.
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 1. Cross-process advisory lockfile (`ProcessLock`)
// ---------------------------------------------------------------------------

/// JSON metadata written into an advisory lockfile on acquisition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockMetadata {
    pub pid: u32,
    pub owner: String,
    pub acquired_ms: u64,
    pub label: String,
}

/// Evaluation of whether an existing lockfile appears stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleLockReport {
    pub path: String,
    pub present: bool,
    pub corrupt_metadata: bool,
    pub metadata: Option<LockMetadata>,
    pub age_ms: Option<u64>,
    pub stale: bool,
    pub reason: String,
}

/// Cross-process advisory lockfile with RAII release.
///
/// Acquisition uses `OpenOptions::new().write(true).create_new(true)` so lock
/// creation is atomic on POSIX and Windows filesystems. Releasing checks that
/// the file still matches this lock's recorded metadata before unlinking, so a
/// dropped handle will not remove a lock created by a newer owner.
#[derive(Debug)]
pub struct ProcessLock {
    path: PathBuf,
    metadata: LockMetadata,
    released: bool,
}

impl ProcessLock {
    /// Attempt to acquire the lockfile once without blocking.
    ///
    /// Returns `Ok(Some(lock))` if acquired, or `Ok(None)` if the lockfile
    /// already exists.
    pub fn try_acquire(
        path: impl AsRef<Path>,
        label: impl Into<String>,
        owner: impl Into<String>,
    ) -> Result<Option<Self>> {
        let path = path.as_ref().to_path_buf();
        let label = label.into();
        let owner = owner.into();
        ensure!(!label.trim().is_empty(), "lock label must not be empty");
        ensure!(!owner.trim().is_empty(), "lock owner must not be empty");

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!("creating lockfile parent directory {}", parent.display())
            })?;
        }

        let metadata = LockMetadata {
            pid: std::process::id(),
            owner,
            acquired_ms: now_epoch_ms(),
            label,
        };
        let encoded = serde_json::to_vec_pretty(&metadata)
            .context("serializing advisory lock metadata")?;

        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Ok(None);
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("creating advisory lockfile {}", path.display())
                });
            }
        };

        if let Err(error) = file.write_all(&encoded).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error).with_context(|| {
                format!("writing advisory lock metadata to {}", path.display())
            });
        }

        Ok(Some(Self {
            path,
            metadata,
            released: false,
        }))
    }

    /// Acquire the lockfile, polling until `timeout` elapses.
    pub fn acquire(
        path: impl AsRef<Path>,
        label: impl Into<String>,
        owner: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let label = label.into();
        let owner = owner.into();
        let deadline = Instant::now() + timeout;

        loop {
            if let Some(lock) = Self::try_acquire(&path, label.clone(), owner.clone())? {
                return Ok(lock);
            }
            let now = Instant::now();
            if now >= deadline {
                let holder = read_lock_metadata(&path)
                    .ok()
                    .flatten()
                    .map(|meta| {
                        format!(
                            " (held by owner={}, pid={}, label={}, acquired_ms={})",
                            meta.owner, meta.pid, meta.label, meta.acquired_ms
                        )
                    })
                    .unwrap_or_default();
                bail!(
                    "timed out after {} ms waiting for advisory lock {}{}",
                    timeout.as_millis(),
                    path.display(),
                    holder
                );
            }
            let remaining = deadline.saturating_duration_since(now);
            thread::sleep(LOCK_POLL_INTERVAL.min(remaining));
        }
    }

    /// Path to the underlying lockfile.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Metadata written when this lock was acquired.
    pub fn metadata(&self) -> &LockMetadata {
        &self.metadata
    }

    /// Explicitly release the lockfile and return whether it was removed.
    pub fn release(mut self) -> Result<bool> {
        self.release_inner()
    }

    fn release_inner(&mut self) -> Result<bool> {
        if self.released {
            return Ok(false);
        }
        self.released = true;

        match read_lock_metadata(&self.path) {
            Ok(Some(on_disk)) if on_disk == self.metadata => match fs::remove_file(&self.path) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error).with_context(|| {
                    format!("removing advisory lockfile {}", self.path.display())
                }),
            },
            Ok(Some(_different)) => Ok(false),
            Ok(None) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

/// Read lock metadata if the lockfile currently exists.
pub fn read_lock_metadata(path: impl AsRef<Path>) -> Result<Option<LockMetadata>> {
    let path = path.as_ref();
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("reading advisory lockfile {}", path.display()));
        }
    };
    let meta: LockMetadata = serde_json::from_str(&raw)
        .with_context(|| format!("parsing advisory lockfile metadata {}", path.display()))?;
    Ok(Some(meta))
}

/// Inspect a lockfile and classify whether it is stale relative to `now_ms` and `max_age_ms`.
///
/// This check is purely advisory and never mutates or removes the lockfile.
pub fn detect_stale_lock(
    path: impl AsRef<Path>,
    max_age_ms: u64,
    now_ms: u64,
) -> StaleLockReport {
    let path = path.as_ref();
    let path_str = path.to_string_lossy().into_owned();
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return StaleLockReport {
                path: path_str,
                present: false,
                corrupt_metadata: false,
                metadata: None,
                age_ms: None,
                stale: false,
                reason: "lockfile is not present".to_string(),
            };
        }
        Err(error) => {
            return StaleLockReport {
                path: path_str,
                present: true,
                corrupt_metadata: true,
                metadata: None,
                age_ms: None,
                stale: false,
                reason: format!("unable to read lockfile: {error}"),
            };
        }
    };

    let metadata: LockMetadata = match serde_json::from_str(&raw) {
        Ok(meta) => meta,
        Err(error) => {
            let file_age_ms = fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map(|dur| now_ms.saturating_sub(dur.as_millis().min(u128::from(u64::MAX)) as u64));
            let stale = file_age_ms.is_some_and(|age| age > max_age_ms);
            return StaleLockReport {
                path: path_str,
                present: true,
                corrupt_metadata: true,
                metadata: None,
                age_ms: file_age_ms,
                stale,
                reason: if stale {
                    format!("unparseable lock metadata older than {max_age_ms} ms: {error}")
                } else {
                    format!("unparseable lock metadata (not yet past {max_age_ms} ms): {error}")
                },
            };
        }
    };

    let age_ms = now_ms.saturating_sub(metadata.acquired_ms);
    let stale = age_ms > max_age_ms;
    let reason = if stale {
        format!(
            "lock held by pid {} ({}) is {} ms old, exceeding max_age_ms={}",
            metadata.pid, metadata.owner, age_ms, max_age_ms
        )
    } else {
        format!(
            "lock held by pid {} ({}) is {} ms old (within max_age_ms={})",
            metadata.pid, metadata.owner, age_ms, max_age_ms
        )
    };

    StaleLockReport {
        path: path_str,
        present: true,
        corrupt_metadata: false,
        metadata: Some(metadata),
        age_ms: Some(age_ms),
        stale,
        reason,
    }
}

/// Check whether `pid` is currently running using only safe std primitives.
///
/// Returns `Some(true)` if confirmed alive, `Some(false)` if confirmed not
/// running, or `None` if liveness cannot be determined reliably.
fn is_pid_alive(pid: u32) -> Option<bool> {
    if pid == std::process::id() {
        return Some(true);
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let needle = format!("\",\"{pid}\",\"");
        let found = stdout
            .lines()
            .map(str::trim)
            .any(|line| line.starts_with('"') && line.contains(&needle));
        Some(found)
    }
    #[cfg(not(windows))]
    {
        let proc_dir = Path::new("/proc");
        if proc_dir.is_dir() {
            return Some(proc_dir.join(pid.to_string()).exists());
        }
        let output = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .ok()?;
        if output.status.success() {
            return Some(true);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if stderr.contains("no such process") {
            Some(false)
        } else if stderr.contains("not permitted") || stderr.contains("permission denied") {
            Some(true)
        } else {
            None
        }
    }
}

/// Remove a lockfile only if [`detect_stale_lock`] confirms it is stale, the
/// recorded PID is not alive, and the lockfile contents have not changed since
/// inspection (TOCTOU guard).
///
/// Returns `Ok(true)` if a stale lockfile was removed, `Ok(false)` otherwise.
pub fn reclaim_stale_lock(
    path: impl AsRef<Path>,
    max_age_ms: u64,
    now_ms: u64,
) -> Result<bool> {
    let path = path.as_ref();
    let original_raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("reading advisory lockfile {}", path.display()));
        }
    };

    let report = detect_stale_lock(path, max_age_ms, now_ms);
    if !report.present || !report.stale {
        return Ok(false);
    }

    if let Some(meta) = report.metadata.as_ref() {
        match is_pid_alive(meta.pid) {
            Some(true) => return Ok(false),
            Some(false) => {}
            None => {
                bail!(
                    "unable to confirm whether lock holder pid {} is alive for {}",
                    meta.pid,
                    path.display()
                );
            }
        }
    }

    // Re-verify lockfile contents immediately before removal to guard against TOCTOU.
    let current_raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("re-verifying advisory lockfile {}", path.display()));
        }
    };
    if current_raw != original_raw {
        return Ok(false);
    }

    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("removing stale advisory lockfile {}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// 2. Budgeted retry/repair loop (`run_with_repair`)
// ---------------------------------------------------------------------------

/// Budget limits governing [`run_with_repair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepairPolicy {
    pub max_attempts: u32,
    pub max_elapsed_ms: u64,
    pub max_cost_usd: f64,
    pub max_tokens: u64,
}

impl Default for RepairPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            max_elapsed_ms: 120_000,
            max_cost_usd: 1.0,
            max_tokens: 100_000,
        }
    }
}

/// Result returned by a single repair attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttemptOutcome {
    /// Attempt completed successfully with a final output string.
    Succeeded {
        output: String,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        tokens: u64,
    },
    /// Attempt failed with a transient/repairable error; retry allowed if budget remains.
    RetryableError {
        reason: String,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        tokens: u64,
    },
    /// Attempt failed with a terminal, non-retryable error; loop stops immediately.
    TerminalError {
        reason: String,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        tokens: u64,
    },
    /// Side-effect outcome is unknown; SubBerry rule forbids blind retry.
    Unknown {
        reason: String,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        tokens: u64,
    },
}

/// Reason the repair loop terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairStopReason {
    Succeeded,
    TerminalError,
    UnknownOutcome,
    MaxAttempts,
    MaxElapsedMs,
    MaxCostUsd,
    MaxTokens,
}

/// Immutable ledger entry recorded for each attempt executed by [`run_with_repair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub attempt: u32,
    pub duration_ms: u64,
    pub cumulative_elapsed_ms: u64,
    pub cost_usd: f64,
    pub cumulative_cost_usd: f64,
    pub tokens: u64,
    pub cumulative_tokens: u64,
    pub outcome_kind: String,
    pub detail: String,
    pub retry_scheduled: bool,
}

/// Full report and attempt ledger returned by [`run_with_repair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepairReport {
    pub succeeded: bool,
    pub stop_reason: RepairStopReason,
    pub attempts_made: u32,
    pub total_elapsed_ms: u64,
    pub total_cost_usd: f64,
    pub total_tokens: u64,
    pub policy: RepairPolicy,
    pub final_output: Option<String>,
    pub last_error: Option<String>,
    pub ledger: Vec<AttemptRecord>,
}

/// Execute `attempt_fn` under strict attempt, elapsed-time, cost, and token budgets.
///
/// Honors the SubBerry safety invariant: [`AttemptOutcome::Unknown`] and
/// [`AttemptOutcome::TerminalError`] stop immediately without retrying.
pub fn run_with_repair<F>(policy: RepairPolicy, mut attempt_fn: F) -> Result<RepairReport>
where
    F: FnMut(u32) -> AttemptOutcome,
{
    ensure!(
        policy.max_cost_usd.is_finite() && policy.max_cost_usd >= 0.0,
        "RepairPolicy.max_cost_usd must be finite and non-negative"
    );

    let start = Instant::now();
    let mut ledger = Vec::new();
    let mut total_cost_usd = 0.0_f64;
    let mut total_tokens = 0_u64;
    let mut final_output = None;
    let mut last_error = None;

    if policy.max_attempts == 0 {
        return Ok(RepairReport {
            succeeded: false,
            stop_reason: RepairStopReason::MaxAttempts,
            attempts_made: 0,
            total_elapsed_ms: 0,
            total_cost_usd: 0.0,
            total_tokens: 0,
            policy,
            final_output: None,
            last_error: Some("max_attempts is 0; no attempt executed".to_string()),
            ledger,
        });
    }

    let mut stop_reason = RepairStopReason::MaxAttempts;

    for attempt in 1..=policy.max_attempts {
        let attempt_start = Instant::now();
        let outcome = attempt_fn(attempt);
        let duration_ms = attempt_start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let cumulative_elapsed_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;

        let (cost_usd, tokens, outcome_kind, detail, retryable, immediate_stop) = match outcome {
            AttemptOutcome::Succeeded {
                output,
                cost_usd,
                tokens,
            } => {
                final_output = Some(output.clone());
                (
                    cost_usd,
                    tokens,
                    "succeeded",
                    output,
                    false,
                    Some(RepairStopReason::Succeeded),
                )
            }
            AttemptOutcome::RetryableError {
                reason,
                cost_usd,
                tokens,
            } => {
                last_error = Some(reason.clone());
                (cost_usd, tokens, "retryable_error", reason, true, None)
            }
            AttemptOutcome::TerminalError {
                reason,
                cost_usd,
                tokens,
            } => {
                last_error = Some(reason.clone());
                (
                    cost_usd,
                    tokens,
                    "terminal_error",
                    reason,
                    false,
                    Some(RepairStopReason::TerminalError),
                )
            }
            AttemptOutcome::Unknown {
                reason,
                cost_usd,
                tokens,
            } => {
                last_error = Some(reason.clone());
                (
                    cost_usd,
                    tokens,
                    "unknown",
                    reason,
                    false,
                    Some(RepairStopReason::UnknownOutcome),
                )
            }
        };

        ensure!(
            cost_usd.is_finite() && cost_usd >= 0.0,
            "attempt {attempt} reported invalid cost_usd: {cost_usd}"
        );
        total_cost_usd += cost_usd;
        total_tokens = total_tokens.saturating_add(tokens);

        let budget_stop = if let Some(reason) = immediate_stop {
            Some(reason)
        } else if !retryable {
            Some(RepairStopReason::TerminalError)
        } else if total_cost_usd >= policy.max_cost_usd {
            Some(RepairStopReason::MaxCostUsd)
        } else if total_tokens >= policy.max_tokens {
            Some(RepairStopReason::MaxTokens)
        } else if cumulative_elapsed_ms >= policy.max_elapsed_ms {
            Some(RepairStopReason::MaxElapsedMs)
        } else if attempt >= policy.max_attempts {
            Some(RepairStopReason::MaxAttempts)
        } else {
            None
        };

        let retry_scheduled = budget_stop.is_none();
        ledger.push(AttemptRecord {
            attempt,
            duration_ms,
            cumulative_elapsed_ms,
            cost_usd,
            cumulative_cost_usd: total_cost_usd,
            tokens,
            cumulative_tokens: total_tokens,
            outcome_kind: outcome_kind.to_string(),
            detail,
            retry_scheduled,
        });

        if let Some(reason) = budget_stop {
            stop_reason = reason;
            break;
        }
    }

    let attempts_made = ledger.len() as u32;
    let total_elapsed_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let succeeded = stop_reason == RepairStopReason::Succeeded;

    Ok(RepairReport {
        succeeded,
        stop_reason,
        attempts_made,
        total_elapsed_ms,
        total_cost_usd,
        total_tokens,
        policy,
        final_output,
        last_error,
        ledger,
    })
}

// ---------------------------------------------------------------------------
// 3. Git worktree & checkpoint helpers
// ---------------------------------------------------------------------------

/// Summary of `git status --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub clean: bool,
    pub porcelain: String,
    pub entries: Vec<String>,
}

/// Parsed entry from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitWorktreeInfo {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

struct GitOutput {
    status_code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn read_stream_bounded(mut stream: impl Read, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < limit {
                    let keep = n.min(limit - out.len());
                    out.extend_from_slice(&buf[..keep]);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

fn run_git(repo: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput> {
    ensure!(
        repo.exists(),
        "git repository path does not exist: {}",
        repo.display()
    );
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning git {:?} in {}", args, repo.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || {
        stdout_pipe
            .map(|pipe| read_stream_bounded(pipe, GIT_MAX_STDOUT_BYTES))
            .unwrap_or_default()
    });
    let stderr_handle = thread::spawn(move || {
        stderr_pipe
            .map(|pipe| read_stream_bounded(pipe, GIT_MAX_STDERR_BYTES))
            .unwrap_or_default()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    bail!(
                        "git {:?} in {} timed out after {} ms",
                        args,
                        repo.display(),
                        timeout.as_millis()
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(error)
                    .with_context(|| format!("waiting for git {:?} in {}", args, repo.display()));
            }
        }
    };

    let stdout = String::from_utf8_lossy(&stdout_handle.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_handle.join().unwrap_or_default()).into_owned();

    Ok(GitOutput {
        status_code: status.code(),
        stdout,
        stderr,
    })
}

fn ensure_git_ok(repo: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput> {
    let output = run_git(repo, args, timeout)?;
    if output.status_code != Some(0) {
        let stderr = output.stderr.trim();
        let stdout = output.stdout.trim();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!(
            "git {:?} failed (exit {:?}) in {}: {}",
            args,
            output.status_code,
            repo.display(),
            detail
        );
    }
    Ok(output)
}

/// Read `git status --porcelain` for `repo`.
pub fn git_status(repo: &Path, timeout: Duration) -> Result<GitStatus> {
    let output = ensure_git_ok(repo, &["status", "--porcelain"], timeout)?;
    let entries: Vec<String> = output
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(ToOwned::to_owned)
        .collect();
    Ok(GitStatus {
        clean: entries.is_empty(),
        porcelain: output.stdout,
        entries,
    })
}

/// Return the currently checked-out branch name (or `HEAD` when detached).
pub fn git_branch(repo: &Path, timeout: Duration) -> Result<String> {
    let output = ensure_git_ok(repo, &["rev-parse", "--abbrev-ref", "HEAD"], timeout)?;
    Ok(output.stdout.trim().to_string())
}

/// Parse `git worktree list --porcelain` output into [`GitWorktreeInfo`] records.
pub fn parse_worktree_porcelain(text: &str) -> Vec<GitWorktreeInfo> {
    let mut worktrees = Vec::new();
    let mut current: Option<GitWorktreeInfo> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_end();
        if line.is_empty() {
            if let Some(info) = current.take() {
                worktrees.push(info);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(info) = current.take() {
                worktrees.push(info);
            }
            current = Some(GitWorktreeInfo {
                path: path.to_string(),
                head: None,
                branch: None,
                detached: false,
                bare: false,
                locked: false,
                prunable: false,
            });
        } else if let Some(info) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                info.head = Some(head.to_string());
            } else if let Some(branch) = line.strip_prefix("branch ") {
                let normalized = branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_string();
                info.branch = Some(normalized);
            } else if line == "detached" {
                info.detached = true;
            } else if line == "bare" {
                info.bare = true;
            } else if line == "locked" || line.starts_with("locked ") {
                info.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                info.prunable = true;
            }
        }
    }
    if let Some(info) = current {
        worktrees.push(info);
    }
    worktrees
}

/// List all worktrees attached to `repo`.
pub fn git_list_worktrees(repo: &Path, timeout: Duration) -> Result<Vec<GitWorktreeInfo>> {
    let output = ensure_git_ok(repo, &["worktree", "list", "--porcelain"], timeout)?;
    Ok(parse_worktree_porcelain(&output.stdout))
}

/// Create a new branch `branch` (from `base_ref` or `HEAD`) in a linked worktree at `worktree_path`.
pub fn git_create_worktree(
    repo: &Path,
    worktree_path: &Path,
    branch: &str,
    base_ref: Option<&str>,
    timeout: Duration,
) -> Result<GitWorktreeInfo> {
    ensure!(!branch.trim().is_empty(), "branch name must not be empty");
    ensure!(
        !branch.starts_with('-'),
        "branch name must not start with '-'"
    );
    ensure!(
        !worktree_path.exists(),
        "worktree target path already exists: {}",
        worktree_path.display()
    );
    let wt_str = worktree_path
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", worktree_path.display()))?;
    ensure!(
        !wt_str.trim().is_empty(),
        "worktree path must not be empty"
    );
    ensure!(
        !wt_str.starts_with('-'),
        "worktree path must not start with '-': {wt_str}"
    );

    let mut args = vec!["worktree", "add", "-b", branch, wt_str];
    if let Some(base) = base_ref {
        ensure!(!base.trim().is_empty(), "base_ref must not be empty");
        ensure!(!base.starts_with('-'), "base_ref must not start with '-'");
        args.push(base);
    }
    ensure_git_ok(repo, &args, timeout)?;

    let listed = git_list_worktrees(repo, timeout)?;
    let target_canonical = fs::canonicalize(worktree_path).ok();
    if let Some(info) = listed.into_iter().find(|info| {
        if info.branch.as_deref() == Some(branch) {
            return true;
        }
        if let (Some(canon), Ok(entry_canon)) =
            (target_canonical.as_ref(), fs::canonicalize(&info.path))
        {
            return canon == &entry_canon;
        }
        false
    }) {
        return Ok(info);
    }

    let head = ensure_git_ok(worktree_path, &["rev-parse", "HEAD"], timeout)
        .ok()
        .map(|out| out.stdout.trim().to_string());
    Ok(GitWorktreeInfo {
        path: wt_str.to_string(),
        head,
        branch: Some(branch.to_string()),
        detached: false,
        bare: false,
        locked: false,
        prunable: false,
    })
}

/// Remove a linked worktree from `repo`. The branch itself is preserved.
pub fn git_remove_worktree(
    repo: &Path,
    worktree_path: &Path,
    force: bool,
    timeout: Duration,
) -> Result<()> {
    let wt_str = worktree_path
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", worktree_path.display()))?;
    ensure!(
        !wt_str.trim().is_empty(),
        "worktree path must not be empty"
    );
    ensure!(
        !wt_str.starts_with('-'),
        "worktree path must not start with '-': {wt_str}"
    );
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(wt_str);
    ensure_git_ok(repo, &args, timeout)?;
    Ok(())
}

/// Create a checkpoint commit on the current branch and return the resulting commit SHA.
///
/// When `stage_all` is true, runs `git add -A` first. Fails cleanly if nothing is staged.
pub fn git_checkpoint_commit(
    repo: &Path,
    message: &str,
    stage_all: bool,
    timeout: Duration,
) -> Result<String> {
    ensure!(!message.trim().is_empty(), "commit message must not be empty");
    if stage_all {
        ensure_git_ok(repo, &["add", "-A"], timeout)?;
    }

    let diff_cached = run_git(repo, &["diff", "--cached", "--quiet"], timeout)?;
    if diff_cached.status_code == Some(0) {
        bail!(
            "no staged changes to commit in checkpoint for {}",
            repo.display()
        );
    }
    if diff_cached.status_code != Some(1) {
        bail!(
            "git diff --cached --quiet failed (exit {:?}) in {}: {}",
            diff_cached.status_code,
            repo.display(),
            diff_cached.stderr.trim()
        );
    }

    ensure_git_ok(repo, &["commit", "-m", message], timeout)?;
    let head = ensure_git_ok(repo, &["rev-parse", "HEAD"], timeout)?;
    Ok(head.stdout.trim().to_string())
}

// ---------------------------------------------------------------------------
// 4. Non-check job parity helper (`evaluate_checkless_job`)
// ---------------------------------------------------------------------------

/// Policy controlling how jobs without automated verification checks are handled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklessPolicy {
    /// Must be explicitly `true` to permit auto-pass when zero checks exist.
    pub allow_auto_pass: bool,
    /// Optional human-readable justification recorded in the decision.
    #[serde(default)]
    pub reason: Option<String>,
}

impl Default for ChecklessPolicy {
    fn default() -> Self {
        Self {
            allow_auto_pass: false,
            reason: None,
        }
    }
}

impl ChecklessPolicy {
    /// Default strict policy: blocks checkless jobs pending explicit verification.
    pub fn strict() -> Self {
        Self::default()
    }

    /// Explicit opt-in policy allowing a checkless job to pass without running checks.
    pub fn explicit_auto_pass(reason: impl Into<String>) -> Self {
        Self {
            allow_auto_pass: true,
            reason: Some(reason.into()),
        }
    }
}

/// Explicit honest outcome status for a job with no automated checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecklessStatus {
    BlockedAwaitingVerification,
    AutoPassedIfExplicitlyAllowed,
}

/// Full decision record returned by [`evaluate_checkless_job`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklessDecision {
    pub job_id: String,
    pub status: ChecklessStatus,
    pub passed: bool,
    pub blocked: bool,
    /// Always `0` for checkless jobs; never claims behavioral checks ran.
    pub checks_executed: usize,
    /// Always `false`; auto-pass without checks is never proof of equivalence.
    pub verified_equivalence: bool,
    pub honest_note: String,
    pub policy: ChecklessPolicy,
}

/// Evaluate a job that declares zero automated checks under `policy`.
///
/// By default ([`ChecklessPolicy::strict`]), returns
/// [`ChecklessStatus::BlockedAwaitingVerification`]. Returns
/// [`ChecklessStatus::AutoPassedIfExplicitlyAllowed`] only when
/// `policy.allow_auto_pass` is explicitly `true`, while still recording
/// `checks_executed = 0` and `verified_equivalence = false`.
pub fn evaluate_checkless_job(job_id: &str, policy: &ChecklessPolicy) -> ChecklessDecision {
    let trimmed_id = job_id.trim().to_string();
    if policy.allow_auto_pass {
        let justification = policy
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("explicit allow_auto_pass policy");
        ChecklessDecision {
            job_id: trimmed_id,
            status: ChecklessStatus::AutoPassedIfExplicitlyAllowed,
            passed: true,
            blocked: false,
            checks_executed: 0,
            verified_equivalence: false,
            honest_note: format!(
                "auto-passed solely because allow_auto_pass=true ({justification}); zero automated checks ran and equivalence is NOT verified"
            ),
            policy: policy.clone(),
        }
    } else {
        let note_suffix = policy
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        ChecklessDecision {
            job_id: trimmed_id,
            status: ChecklessStatus::BlockedAwaitingVerification,
            passed: false,
            blocked: true,
            checks_executed: 0,
            verified_equivalence: false,
            honest_note: format!(
                "job declares no automated checks and cannot auto-pass; blocked awaiting explicit verification{note_suffix}"
            ),
            policy: policy.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "subnano-runtime-ext-{prefix}-{}-{}-{seq}",
                std::process::id(),
                now_epoch_ms()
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

    #[test]
    fn process_lock_contention_timeout_and_raii_release() {
        let dir = TempDir::new("lock");
        let lock_path = dir.path.join("state.lock");

        let lock1 = ProcessLock::try_acquire(&lock_path, "job-run", "worker-a")
            .expect("first try_acquire ok")
            .expect("first lock acquired");
        assert!(lock_path.exists());
        assert_eq!(lock1.metadata().pid, std::process::id());
        assert_eq!(lock1.metadata().owner, "worker-a");
        assert_eq!(lock1.metadata().label, "job-run");

        let read_back = read_lock_metadata(&lock_path)
            .expect("read metadata")
            .expect("metadata present");
        assert_eq!(&read_back, lock1.metadata());

        // Second non-blocking acquire must observe contention.
        let lock2 = ProcessLock::try_acquire(&lock_path, "job-run", "worker-b")
            .expect("second try_acquire ok");
        assert!(lock2.is_none());

        // Bounded blocking acquire must time out cleanly with holder details.
        let err = ProcessLock::acquire(
            &lock_path,
            "job-run",
            "worker-b",
            Duration::from_millis(60),
        )
        .expect_err("blocking acquire should time out");
        let msg = err.to_string();
        assert!(msg.contains("timed out"), "unexpected error: {msg}");
        assert!(msg.contains("worker-a"), "unexpected error: {msg}");

        // RAII drop removes lockfile.
        drop(lock1);
        assert!(!lock_path.exists());

        // Re-acquire succeeds immediately after drop.
        let lock3 = ProcessLock::try_acquire(&lock_path, "job-run", "worker-c")
            .expect("re-acquire ok")
            .expect("re-acquire succeeded");
        assert_eq!(lock3.metadata().owner, "worker-c");
        assert!(lock3.release().expect("explicit release"));
        assert!(!lock_path.exists());
    }

    #[test]
    fn process_lock_stale_detection_and_reclaim() {
        let dir = TempDir::new("stale-lock");
        let lock_path = dir.path.join("stale.lock");

        let missing = detect_stale_lock(&lock_path, 1_000, 5_000);
        assert!(!missing.present);
        assert!(!missing.stale);

        let old_meta = LockMetadata {
            pid: 42_424,
            owner: "dead-worker".to_string(),
            acquired_ms: 1_000,
            label: "checkpoint".to_string(),
        };
        fs::write(&lock_path, serde_json::to_string(&old_meta).unwrap()).unwrap();

        let fresh = detect_stale_lock(&lock_path, 5_000, 4_000);
        assert!(fresh.present);
        assert!(!fresh.stale);
        assert!(!reclaim_stale_lock(&lock_path, 5_000, 4_000).unwrap());
        assert!(lock_path.exists());

        let stale = detect_stale_lock(&lock_path, 5_000, 10_000);
        assert!(stale.present);
        assert!(stale.stale);
        assert_eq!(stale.age_ms, Some(9_000));
        assert!(reclaim_stale_lock(&lock_path, 5_000, 10_000).unwrap());
        assert!(!lock_path.exists());
    }

    #[test]
    fn repair_loop_retries_and_succeeds() {
        let policy = RepairPolicy {
            max_attempts: 4,
            max_elapsed_ms: 10_000,
            max_cost_usd: 1.0,
            max_tokens: 10_000,
        };
        let report = run_with_repair(policy, |attempt| {
            if attempt < 3 {
                AttemptOutcome::RetryableError {
                    reason: format!("transient failure #{attempt}"),
                    cost_usd: 0.1,
                    tokens: 500,
                }
            } else {
                AttemptOutcome::Succeeded {
                    output: "fixed".to_string(),
                    cost_usd: 0.2,
                    tokens: 700,
                }
            }
        })
        .expect("repair report");

        assert!(report.succeeded);
        assert_eq!(report.stop_reason, RepairStopReason::Succeeded);
        assert_eq!(report.attempts_made, 3);
        assert_eq!(report.total_tokens, 1_700);
        assert!((report.total_cost_usd - 0.4).abs() < 1e-9);
        assert_eq!(report.final_output.as_deref(), Some("fixed"));
        assert_eq!(report.ledger.len(), 3);
        assert!(report.ledger[0].retry_scheduled);
        assert!(report.ledger[1].retry_scheduled);
        assert!(!report.ledger[2].retry_scheduled);
    }

    #[test]
    fn repair_loop_never_retries_unknown_or_terminal() {
        let policy = RepairPolicy {
            max_attempts: 5,
            max_elapsed_ms: 10_000,
            max_cost_usd: 5.0,
            max_tokens: 50_000,
        };
        let mut calls = 0u32;
        let unknown_report = run_with_repair(policy.clone(), |_attempt| {
            calls += 1;
            AttemptOutcome::Unknown {
                reason: "network drop after write".to_string(),
                cost_usd: 0.05,
                tokens: 100,
            }
        })
        .expect("unknown report");

        assert!(!unknown_report.succeeded);
        assert_eq!(calls, 1);
        assert_eq!(unknown_report.attempts_made, 1);
        assert_eq!(unknown_report.stop_reason, RepairStopReason::UnknownOutcome);
        assert!(!unknown_report.ledger[0].retry_scheduled);

        let mut terminal_calls = 0u32;
        let terminal_report = run_with_repair(policy, |_attempt| {
            terminal_calls += 1;
            AttemptOutcome::TerminalError {
                reason: "invalid schema".to_string(),
                cost_usd: 0.01,
                tokens: 50,
            }
        })
        .expect("terminal report");

        assert!(!terminal_report.succeeded);
        assert_eq!(terminal_calls, 1);
        assert_eq!(
            terminal_report.stop_reason,
            RepairStopReason::TerminalError
        );
    }

    #[test]
    fn repair_loop_enforces_cost_token_and_attempt_budgets() {
        let cost_report = run_with_repair(
            RepairPolicy {
                max_attempts: 10,
                max_elapsed_ms: 10_000,
                max_cost_usd: 0.25,
                max_tokens: 100_000,
            },
            |_| AttemptOutcome::RetryableError {
                reason: "still failing".to_string(),
                cost_usd: 0.15,
                tokens: 10,
            },
        )
        .unwrap();
        assert_eq!(cost_report.stop_reason, RepairStopReason::MaxCostUsd);
        assert_eq!(cost_report.attempts_made, 2);

        let token_report = run_with_repair(
            RepairPolicy {
                max_attempts: 10,
                max_elapsed_ms: 10_000,
                max_cost_usd: 10.0,
                max_tokens: 100,
            },
            |_| AttemptOutcome::RetryableError {
                reason: "still failing".to_string(),
                cost_usd: 0.01,
                tokens: 60,
            },
        )
        .unwrap();
        assert_eq!(token_report.stop_reason, RepairStopReason::MaxTokens);
        assert_eq!(token_report.attempts_made, 2);

        let zero_report = run_with_repair(
            RepairPolicy {
                max_attempts: 0,
                ..RepairPolicy::default()
            },
            |_| AttemptOutcome::Succeeded {
                output: "should never run".to_string(),
                cost_usd: 0.0,
                tokens: 0,
            },
        )
        .unwrap();
        assert!(!zero_report.succeeded);
        assert_eq!(zero_report.stop_reason, RepairStopReason::MaxAttempts);
        assert_eq!(zero_report.attempts_made, 0);
    }

    #[test]
    fn git_worktree_lifecycle_and_checkpoint_commit() {
        let timeout = Duration::from_secs(20);
        let root = TempDir::new("git");
        let repo = root.path.join("repo");
        let wt_path = root.path.join("wt-input");
        fs::create_dir_all(&repo).unwrap();

        ensure_git_ok(&repo, &["init", "-b", "main"], timeout).expect("git init");
        ensure_git_ok(
            &repo,
            &["config", "user.email", "subnano-test@example.invalid"],
            timeout,
        )
        .unwrap();
        ensure_git_ok(&repo, &["config", "user.name", "SubNano Test"], timeout).unwrap();

        fs::write(repo.join("README.md"), "hello\n").unwrap();
        let initial_sha = git_checkpoint_commit(&repo, "initial commit", true, timeout)
            .expect("initial checkpoint commit");
        assert!(initial_sha.len() >= 7);

        let branch = git_branch(&repo, timeout).expect("git branch");
        assert_eq!(branch, "main");
        assert!(git_status(&repo, timeout).expect("clean status").clean);

        // Clean checkpoint commit fails honestly.
        let clean_err = git_checkpoint_commit(&repo, "empty", true, timeout)
            .expect_err("clean commit should fail");
        assert!(clean_err.to_string().contains("no staged changes"));

        // Create worktree on a new branch.
        let created = git_create_worktree(&repo, &wt_path, "nanolize/input-test", None, timeout)
            .expect("create worktree");
        assert_eq!(created.branch.as_deref(), Some("nanolize/input-test"));
        assert!(wt_path.exists());

        let worktrees = git_list_worktrees(&repo, timeout).expect("list worktrees");
        assert_eq!(worktrees.len(), 2);
        assert!(
            worktrees
                .iter()
                .any(|wt| wt.branch.as_deref() == Some("nanolize/input-test"))
        );

        // Make a dirty edit in worktree, verify status, then checkpoint commit.
        fs::write(wt_path.join("added.txt"), "worktree data\n").unwrap();
        let dirty = git_status(&wt_path, timeout).expect("dirty status");
        assert!(!dirty.clean);
        assert!(dirty.porcelain.contains("added.txt"));

        let wt_sha = git_checkpoint_commit(&wt_path, "worktree checkpoint", true, timeout)
            .expect("worktree checkpoint commit");
        assert_ne!(wt_sha, initial_sha);
        assert!(git_status(&wt_path, timeout).expect("clean wt").clean);

        // Main repo remains clean on main.
        assert_eq!(git_branch(&repo, timeout).unwrap(), "main");
        assert!(!repo.join("added.txt").exists());

        // Remove worktree cleanly.
        git_remove_worktree(&repo, &wt_path, false, timeout).expect("remove worktree");
        assert!(!wt_path.exists());
        let after = git_list_worktrees(&repo, timeout).expect("list after remove");
        assert_eq!(after.len(), 1);
    }

    #[test]
    fn checkless_policy_is_explicit_and_honest() {
        let strict = evaluate_checkless_job("job-1", &ChecklessPolicy::strict());
        assert_eq!(strict.status, ChecklessStatus::BlockedAwaitingVerification);
        assert!(!strict.passed);
        assert!(strict.blocked);
        assert_eq!(strict.checks_executed, 0);
        assert!(!strict.verified_equivalence);
        assert!(strict.honest_note.contains("blocked"));

        let allowed = evaluate_checkless_job(
            "job-2",
            &ChecklessPolicy::explicit_auto_pass("owner signed off manual review"),
        );
        assert_eq!(
            allowed.status,
            ChecklessStatus::AutoPassedIfExplicitlyAllowed
        );
        assert!(allowed.passed);
        assert!(!allowed.blocked);
        assert_eq!(allowed.checks_executed, 0);
        assert!(!allowed.verified_equivalence);
        assert!(allowed.honest_note.contains("NOT verified"));
    }

    #[test]
    fn reclaim_stale_lock_refuses_live_pid() {
        let dir = TempDir::new("live-pid-lock");
        let lock_path = dir.path.join("live.lock");

        let live_meta = LockMetadata {
            pid: std::process::id(),
            owner: "current-process".to_string(),
            acquired_ms: 1,
            label: "active".to_string(),
        };
        fs::write(&lock_path, serde_json::to_string(&live_meta).unwrap()).unwrap();

        let report = detect_stale_lock(&lock_path, 1_000, 100_000);
        assert!(report.present);
        assert!(report.stale);
        assert!(!reclaim_stale_lock(&lock_path, 1_000, 100_000).unwrap());
        assert!(lock_path.exists());
    }

    #[test]
    fn git_worktree_rejects_dash_prefixed_path() {
        let dir = TempDir::new("dash-wt");
        let timeout = Duration::from_secs(5);

        let create_err = git_create_worktree(
            &dir.path,
            Path::new("-injected"),
            "test-branch",
            None,
            timeout,
        )
        .expect_err("dash-prefixed create path must be rejected");
        assert!(create_err.to_string().contains("must not start with '-'"));

        let remove_err =
            git_remove_worktree(&dir.path, Path::new("--force-other"), false, timeout)
                .expect_err("dash-prefixed remove path must be rejected");
        assert!(remove_err.to_string().contains("must not start with '-'"));
    }
}
