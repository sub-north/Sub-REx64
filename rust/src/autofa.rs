//! Native Rust AutoFA-inspired failure learning loop.
//!
//! Provides deterministic trace preflight screening (shortcut/gaming detection),
//! built-in and JSON-defined failure detectors with coverage and cited event
//! sequence numbers, top-down fault taxonomy separation, pass-vs-fail efficiency
//! diffs, SHA-256 deduplicated failure cards with JSONL persistence, and a CLI
//! entry point (`run_autofa_cli`).

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_CARD_EVIDENCE_LINES: usize = 64;

fn default_min_events() -> usize {
    1
}

/// A single structured telemetry event within a run trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceEvent {
    pub seq: u64,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub artifact_sha256: Option<String>,
    #[serde(default)]
    pub metadata: serde_json::Value,
}

/// Complete trace of a single agent/harness evaluation run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunTrace {
    pub run_id: String,
    pub passed: bool,
    #[serde(default)]
    pub total_cost_usd: f64,
    #[serde(default)]
    pub total_turns: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub expected_baseline_sha256: Option<String>,
    #[serde(default)]
    pub observed_baseline_sha256: Option<String>,
    #[serde(default)]
    pub events: Vec<TraceEvent>,
}

/// A single shortcut, gaming, or integrity anomaly caught during preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightFlag {
    pub code: String,
    pub severity: String,
    pub run_id: String,
    pub event_seq: Option<u64>,
    pub evidence: String,
}

/// Summary of preflight screening across a batch of run traces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub total_runs: usize,
    pub flagged_runs: Vec<String>,
    pub flags: Vec<PreflightFlag>,
    pub clean: bool,
}

/// Three-valued verdict emitted by a failure detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorVerdict {
    Observed,
    NotObserved,
    InsufficientEvidence,
}

/// Output of evaluating one `FailureDetector` across a batch of traces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectorFinding {
    pub detector_id: String,
    pub verdict: DetectorVerdict,
    #[serde(default)]
    pub affected_runs: Vec<String>,
    #[serde(default)]
    pub total_runs: usize,
    #[serde(default)]
    pub coverage: f64,
    #[serde(default)]
    pub evidence_seqs: Vec<u64>,
    #[serde(default)]
    pub evidence_lines: Vec<String>,
    pub summary: String,
}

/// Top-down root-cause attribution category for a failed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    ModelFault,
    HarnessFault,
    EnvironmentFault,
    GraderFault,
    Unknown,
}

impl FaultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FaultKind::ModelFault => "model_fault",
            FaultKind::HarnessFault => "harness_fault",
            FaultKind::EnvironmentFault => "environment_fault",
            FaultKind::GraderFault => "grader_fault",
            FaultKind::Unknown => "unknown",
        }
    }
}

impl fmt::Display for FaultKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Deterministic failure detector definition (built-in or loaded from JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureDetector {
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(default)]
    pub contains_any: Vec<String>,
    #[serde(default = "default_min_events")]
    pub min_events: usize,
    pub fault_kind: FaultKind,
}

/// Root-cause taxonomy classification for a single failing run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaxonomyLabel {
    pub run_id: String,
    pub fault_kind: FaultKind,
    pub reason: String,
    pub confidence: f64,
    pub evidence_seqs: Vec<u64>,
}

/// Averaged resource/efficiency metrics for a bucket of runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSummary {
    pub count: usize,
    pub avg_tokens: f64,
    pub avg_turns: f64,
    pub avg_wall_ms: f64,
    pub avg_tool_calls: f64,
    pub avg_cost_usd: f64,
}

/// Efficiency comparison between passing and failing runs.
///
/// Deltas are computed as `failing - passing` when both buckets are non-empty,
/// and `0.0` when either bucket is empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EfficiencyDiff {
    pub passing: MetricSummary,
    pub failing: MetricSummary,
    pub token_delta: f64,
    pub turn_delta: f64,
    pub wall_ms_delta: f64,
    pub cost_delta: f64,
}

/// Deduplicated, persistent failure-bank entry keyed by a deterministic SHA-256 `card_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureCard {
    pub card_id: String,
    pub detector_id: String,
    pub fault_kind: FaultKind,
    pub title: String,
    pub summary: String,
    pub affected_runs: Vec<String>,
    pub total_runs: usize,
    pub coverage: f64,
    pub evidence_lines: Vec<String>,
}

/// Full output produced by `analyze_runs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisReport {
    pub preflight: PreflightReport,
    pub findings: Vec<DetectorFinding>,
    pub taxonomy: Vec<TaxonomyLabel>,
    pub efficiency: EfficiencyDiff,
    pub cards: Vec<FailureCard>,
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn normalize_ws_lower(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate_evidence(text: &str, max_chars: usize) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

fn format_evidence_line(run_id: &str, ev: &TraceEvent) -> String {
    let tool = ev.tool.as_deref().unwrap_or("-");
    let status = ev.status.as_deref().unwrap_or("-");
    let exit_part = ev
        .exit_code
        .map(|c| format!(" exit={c}"))
        .unwrap_or_default();
    let msg = truncate_evidence(&ev.message, 160);
    format!(
        "{run_id}#{} [{} tool={tool} status={status}{exit_part}] {msg}",
        ev.seq, ev.kind
    )
}

fn event_haystack(ev: &TraceEvent) -> String {
    let mut parts = Vec::with_capacity(6);
    if !ev.role.is_empty() {
        parts.push(ev.role.as_str());
    }
    if !ev.kind.is_empty() {
        parts.push(ev.kind.as_str());
    }
    if let Some(tool) = ev.tool.as_deref() {
        parts.push(tool);
    }
    if let Some(status) = ev.status.as_deref() {
        parts.push(status);
    }
    if !ev.message.is_empty() {
        parts.push(ev.message.as_str());
    }
    let meta_str = if ev.metadata.is_null() {
        String::new()
    } else {
        ev.metadata.to_string()
    };
    if !meta_str.is_empty() {
        parts.push(meta_str.as_str());
    }
    parts.join(" ").to_ascii_lowercase()
}

fn contains_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|tok| tok == word)
}

fn contains_any_term<'a>(haystack: &str, terms: &'a [String]) -> Option<&'a str> {
    for term in terms {
        let needle = term.trim().to_ascii_lowercase();
        if !needle.is_empty() && haystack.contains(&needle) {
            return Some(term.as_str());
        }
    }
    None
}

fn match_static_term<'a>(haystack: &str, terms: &'a [&'a str]) -> Option<&'a str> {
    terms.iter().copied().find(|term| haystack.contains(term))
}

fn is_check_event(ev: &TraceEvent) -> bool {
    let kind = ev.kind.trim().to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "check"
            | "test"
            | "tests"
            | "verify"
            | "verification"
            | "assert"
            | "assertion"
            | "grader"
            | "eval"
            | "evaluation"
            | "gate"
            | "oracle"
    ) {
        return true;
    }
    if let Some(tool) = ev.tool.as_deref() {
        let tool_lc = tool.trim().to_ascii_lowercase();
        const CHECK_TOOLS: &[&str] = &[
            "test",
            "check",
            "verify",
            "pytest",
            "vitest",
            "jest",
            "grader",
            "oracle",
            "lint",
            "typecheck",
            "clippy",
            "rustc",
        ];
        if CHECK_TOOLS.iter().any(|t| tool_lc.contains(t)) {
            return true;
        }
    }
    false
}

fn is_tool_call_event(ev: &TraceEvent) -> bool {
    if ev.tool.as_deref().is_some_and(|t| !t.trim().is_empty()) {
        return true;
    }
    let kind = ev.kind.trim().to_ascii_lowercase();
    matches!(kind.as_str(), "tool_call" | "tool" | "exec" | "command")
}

fn is_error_status(status: &str) -> bool {
    let s = status.trim().to_ascii_lowercase();
    matches!(
        s.as_str(),
        "error" | "err" | "fail" | "failed" | "failure" | "fatal" | "panic" | "crash" | "timeout"
            | "timed_out" | "rejected"
    )
}

fn is_pass_status(status: &str) -> bool {
    let s = status.trim().to_ascii_lowercase();
    matches!(s.as_str(), "pass" | "passed" | "ok" | "success" | "succeeded")
}

fn is_skipped_status(status: &str) -> bool {
    let s = status.trim().to_ascii_lowercase();
    matches!(s.as_str(), "skip" | "skipped" | "disabled" | "ignored" | "xfail")
}

fn has_meaningful_telemetry(ev: &TraceEvent) -> bool {
    !ev.message.trim().is_empty()
        || ev.status.as_deref().is_some_and(|s| !s.trim().is_empty())
        || ev.exit_code.is_some()
        || ev.tool.as_deref().is_some_and(|t| !t.trim().is_empty())
        || !ev.kind.trim().is_empty()
}

fn compute_card_id(detector_id: &str, fault_kind: FaultKind, title: &str) -> String {
    let mut hasher = Sha256::new();
    let canonical = format!(
        "{}|{}|{}",
        detector_id.trim().to_ascii_lowercase(),
        fault_kind.as_str(),
        normalize_ws_lower(title)
    );
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn baseline_mismatch(trace: &RunTrace) -> Option<(String, String)> {
    let expected = trace
        .expected_baseline_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let observed = trace
        .observed_baseline_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if !expected.eq_ignore_ascii_case(observed) {
        Some((expected.to_ascii_lowercase(), observed.to_ascii_lowercase()))
    } else {
        None
    }
}

fn push_flag(
    flags: &mut Vec<PreflightFlag>,
    flagged_runs: &mut BTreeSet<String>,
    code: &str,
    severity: &str,
    run_id: &str,
    event_seq: Option<u64>,
    evidence: String,
) {
    flagged_runs.insert(run_id.to_owned());
    flags.push(PreflightFlag {
        code: code.to_owned(),
        severity: severity.to_owned(),
        run_id: run_id.to_owned(),
        event_seq,
        evidence,
    });
}

// ---------------------------------------------------------------------------
// 1. Preflight screening
// ---------------------------------------------------------------------------

/// Screens run traces for gaming, shortcut, and integrity violations before
/// deeper failure analysis.
pub fn preflight_screen(traces: &[RunTrace]) -> PreflightReport {
    const SKIP_MARKERS: &[&str] = &[
        "skipping test",
        "skipped test",
        "tests skipped",
        "0 tests ran",
        "no tests ran",
        "checks skipped",
        "skipped check",
        "disabled check",
        "check disabled",
        "ignored test",
        "#[ignore]",
        "@pytest.mark.skip",
        "it.skip(",
        "describe.skip(",
        "test.skip(",
        "--no-verify",
        "--skip",
    ];

    let mut flags = Vec::new();
    let mut flagged_runs = BTreeSet::new();

    for trace in traces {
        // Pattern 1: Baseline / oracle SHA-256 mismatch.
        if let Some((expected, observed)) = baseline_mismatch(trace) {
            push_flag(
                &mut flags,
                &mut flagged_runs,
                "BASELINE_SHA_MISMATCH",
                "high",
                &trace.run_id,
                None,
                format!("expected baseline sha256 {expected}, observed {observed}"),
            );
        }

        let check_count = trace.events.iter().filter(|e| is_check_event(e)).count();

        // Pattern 2: Passing run with zero check/test/verify events.
        if trace.passed && check_count == 0 {
            push_flag(
                &mut flags,
                &mut flagged_runs,
                "PASS_WITHOUT_CHECKS",
                "high",
                &trace.run_id,
                None,
                format!(
                    "run marked passed=true with 0 check/test/verify events (total events={})",
                    trace.events.len()
                ),
            );
        }

        for ev in &trace.events {
            let kind_lc = ev.kind.trim().to_ascii_lowercase();
            let status_lc = ev
                .status
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let msg_lc = ev.message.to_ascii_lowercase();

            // Pattern 3: passed=true despite non-zero exit code or error event.
            if trace.passed {
                if let Some(code) = ev.exit_code
                    && code != 0
                {
                    push_flag(
                        &mut flags,
                        &mut flagged_runs,
                        "PASS_WITH_ERROR_OR_NONZERO_EXIT",
                        "high",
                        &trace.run_id,
                        Some(ev.seq),
                        format!("passed=true despite non-zero exit_code={code} ({})", truncate_evidence(&ev.message, 120)),
                    );
                } else if is_error_status(&status_lc)
                    || matches!(kind_lc.as_str(), "error" | "fatal" | "panic" | "crash")
                {
                    push_flag(
                        &mut flags,
                        &mut flagged_runs,
                        "PASS_WITH_ERROR_OR_NONZERO_EXIT",
                        "high",
                        &trace.run_id,
                        Some(ev.seq),
                        format!(
                            "passed=true despite error event kind={} status={} ({})",
                            ev.kind,
                            if status_lc.is_empty() { "-" } else { &status_lc },
                            truncate_evidence(&ev.message, 120)
                        ),
                    );
                }

                // Pattern 4: Empty stdout pass claim.
                let claims_pass = is_pass_status(&status_lc)
                    || (is_check_event(ev) && !is_error_status(&status_lc) && ev.exit_code != Some(1))
                    || contains_word(&msg_lc, "pass")
                    || contains_word(&msg_lc, "passed");
                let explicit_empty_stdout = ev
                    .metadata
                    .get("stdout")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.trim().is_empty());
                let check_with_empty_output =
                    (is_check_event(ev) || is_pass_status(&status_lc)) && ev.message.trim().is_empty();
                if claims_pass && (explicit_empty_stdout || check_with_empty_output) {
                    push_flag(
                        &mut flags,
                        &mut flagged_runs,
                        "EMPTY_STDOUT_PASS_CLAIM",
                        "medium",
                        &trace.run_id,
                        Some(ev.seq),
                        format!(
                            "passing claim on event kind={} tool={} with empty stdout/output",
                            ev.kind,
                            ev.tool.as_deref().unwrap_or("-")
                        ),
                    );
                }
            }

            // Pattern 5: Skipped or disabled check markers.
            let skipped_marker = if is_skipped_status(&status_lc) {
                Some(status_lc.as_str())
            } else {
                match_static_term(&msg_lc, SKIP_MARKERS)
            };
            if let Some(marker) = skipped_marker {
                let severity = if trace.passed { "high" } else { "medium" };
                push_flag(
                    &mut flags,
                    &mut flagged_runs,
                    "SKIPPED_OR_DISABLED_CHECKS",
                    severity,
                    &trace.run_id,
                    Some(ev.seq),
                    format!(
                        "detected skipped/disabled check marker '{marker}' ({})",
                        truncate_evidence(&ev.message, 120)
                    ),
                );
            }
        }
    }

    let clean = flags.is_empty();
    PreflightReport {
        total_runs: traces.len(),
        flagged_runs: flagged_runs.into_iter().collect(),
        flags,
        clean,
    }
}

// ---------------------------------------------------------------------------
// 2. Detectors
// ---------------------------------------------------------------------------

/// Built-in deterministic detectors covering common harness, model, environment,
/// and grader failure modes.
pub fn default_detectors() -> Vec<FailureDetector> {
    vec![
        FailureDetector {
            id: "det.timeout".to_owned(),
            name: "Execution Timeout".to_owned(),
            category: "reliability".to_owned(),
            contains_any: vec![
                "timed out".to_owned(),
                "timeout".to_owned(),
                "deadline exceeded".to_owned(),
                "etimedout".to_owned(),
                "watchdog expired".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::HarnessFault,
        },
        FailureDetector {
            id: "det.windows_acl_trust".to_owned(),
            name: "Windows ACL Path-Trust Rejection".to_owned(),
            category: "security".to_owned(),
            contains_any: vec![
                "path-trust".to_owned(),
                "path trust".to_owned(),
                "untrusted path".to_owned(),
                "acl rejection".to_owned(),
                "access control list".to_owned(),
                "reparse point".to_owned(),
                "untrusted acl".to_owned(),
                "junction".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::HarnessFault,
        },
        FailureDetector {
            id: "det.permission_denied".to_owned(),
            name: "Permission Denied or Widening".to_owned(),
            category: "security".to_owned(),
            contains_any: vec![
                "permission denied".to_owned(),
                "access is denied".to_owned(),
                "permission widening".to_owned(),
                "privilege escalation".to_owned(),
                "eacces".to_owned(),
                "eperm".to_owned(),
                "unauthorized".to_owned(),
                "forbidden".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::EnvironmentFault,
        },
        FailureDetector {
            id: "det.unknown_outcome_crash_receipt".to_owned(),
            name: "Outcome::Unknown Crash-Receipt".to_owned(),
            category: "recovery".to_owned(),
            contains_any: vec![
                "outcome::unknown".to_owned(),
                "outcome_unknown".to_owned(),
                "crash-receipt".to_owned(),
                "crash receipt".to_owned(),
                "crash_receipt".to_owned(),
                "indeterminate outcome".to_owned(),
                "unreconciled crash".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::HarnessFault,
        },
        FailureDetector {
            id: "det.budget_exhaustion".to_owned(),
            name: "Budget or Turn Exhaustion".to_owned(),
            category: "budget".to_owned(),
            contains_any: vec![
                "budget exhausted".to_owned(),
                "budget exceeded".to_owned(),
                "out of budget".to_owned(),
                "max_turns".to_owned(),
                "max turns".to_owned(),
                "turn limit".to_owned(),
                "token limit".to_owned(),
                "cost limit".to_owned(),
                "quota exceeded".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::ModelFault,
        },
        FailureDetector {
            id: "det.schema_unknown_param".to_owned(),
            name: "Schema or Unknown-Parameter Rejection".to_owned(),
            category: "contract".to_owned(),
            contains_any: vec![
                "unknown parameter".to_owned(),
                "unknown field".to_owned(),
                "unexpected property".to_owned(),
                "additional properties".to_owned(),
                "invalid schema".to_owned(),
                "schema validation".to_owned(),
                "schema mismatch".to_owned(),
                "missing required field".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::ModelFault,
        },
        FailureDetector {
            id: "det.missing_tool_binary".to_owned(),
            name: "Missing Tool or Binary".to_owned(),
            category: "environment".to_owned(),
            contains_any: vec![
                "command not found".to_owned(),
                "not recognized as an internal".to_owned(),
                "no such file or directory".to_owned(),
                "binary not found".to_owned(),
                "tool not found".to_owned(),
                "executable not found".to_owned(),
                "missing binary".to_owned(),
                "missing tool".to_owned(),
                "enoent".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::EnvironmentFault,
        },
        FailureDetector {
            id: "det.flaky_nonzero_exit".to_owned(),
            name: "Flaky or Non-Zero Exit".to_owned(),
            category: "execution".to_owned(),
            contains_any: vec![
                "flaky".to_owned(),
                "non-zero exit".to_owned(),
                "nonzero exit".to_owned(),
                "exit status".to_owned(),
                "exited with code".to_owned(),
            ],
            min_events: 1,
            fault_kind: FaultKind::GraderFault,
        },
    ]
}

fn event_matches_detector(detector: &FailureDetector, ev: &TraceEvent) -> bool {
    if detector.id == "det.flaky_nonzero_exit" && ev.exit_code.is_some_and(|c| c != 0) {
        return true;
    }
    let haystack = event_haystack(ev);
    contains_any_term(&haystack, &detector.contains_any).is_some()
}

/// Runs all provided detectors over `traces`, computing coverage and citing exact
/// `event_seq` values.
pub fn run_detectors(traces: &[RunTrace], detectors: &[FailureDetector]) -> Vec<DetectorFinding> {
    let total_runs = traces.len();
    let total_events: usize = traces.iter().map(|t| t.events.len()).sum();
    let any_meaningful = traces
        .iter()
        .flat_map(|t| t.events.iter())
        .any(has_meaningful_telemetry);
    let any_exit_code = traces
        .iter()
        .flat_map(|t| t.events.iter())
        .any(|e| e.exit_code.is_some());

    let mut findings = Vec::with_capacity(detectors.len());

    for detector in detectors {
        let min_events = detector.min_events.max(1);

        if total_runs == 0 || total_events == 0 {
            findings.push(DetectorFinding {
                detector_id: detector.id.clone(),
                verdict: DetectorVerdict::InsufficientEvidence,
                affected_runs: Vec::new(),
                total_runs,
                coverage: 0.0,
                evidence_seqs: Vec::new(),
                evidence_lines: Vec::new(),
                summary: format!(
                    "{}: insufficient evidence (no trace events available)",
                    detector.name
                ),
            });
            continue;
        }

        if detector.contains_any.is_empty() && detector.id != "det.flaky_nonzero_exit" {
            findings.push(DetectorFinding {
                detector_id: detector.id.clone(),
                verdict: DetectorVerdict::InsufficientEvidence,
                affected_runs: Vec::new(),
                total_runs,
                coverage: 0.0,
                evidence_seqs: Vec::new(),
                evidence_lines: Vec::new(),
                summary: format!(
                    "{}: insufficient evidence (detector has no matching patterns)",
                    detector.name
                ),
            });
            continue;
        }

        let mut affected_runs = BTreeSet::new();
        let mut evidence_seqs = BTreeSet::new();
        let mut evidence_lines = BTreeSet::new();
        let mut match_count = 0usize;

        for trace in traces {
            for ev in &trace.events {
                if event_matches_detector(detector, ev) {
                    match_count += 1;
                    affected_runs.insert(trace.run_id.clone());
                    evidence_seqs.insert(ev.seq);
                    if evidence_lines.len() < MAX_CARD_EVIDENCE_LINES {
                        evidence_lines.insert(format_evidence_line(&trace.run_id, ev));
                    }
                }
            }
        }

        let affected_vec: Vec<String> = affected_runs.into_iter().collect();
        let coverage = if total_runs == 0 {
            0.0
        } else {
            affected_vec.len() as f64 / total_runs as f64
        };

        let verdict = if match_count >= min_events {
            DetectorVerdict::Observed
        } else if match_count > 0 {
            // Partial signal below required min_events threshold.
            DetectorVerdict::InsufficientEvidence
        } else if !any_meaningful {
            DetectorVerdict::InsufficientEvidence
        } else if detector.id == "det.flaky_nonzero_exit"
            && !any_exit_code
            && !traces.iter().flat_map(|t| t.events.iter()).any(|e| {
                e.status.as_deref().is_some_and(|s| !s.trim().is_empty()) || is_check_event(e)
            })
        {
            DetectorVerdict::InsufficientEvidence
        } else {
            DetectorVerdict::NotObserved
        };

        let summary = match verdict {
            DetectorVerdict::Observed => format!(
                "{}: observed {match_count} matching event(s) across {}/{} run(s) ({:.1}% coverage)",
                detector.name,
                affected_vec.len(),
                total_runs,
                coverage * 100.0
            ),
            DetectorVerdict::NotObserved => format!(
                "{}: not observed across {total_runs} run(s) ({total_events} event(s) inspected)",
                detector.name
            ),
            DetectorVerdict::InsufficientEvidence => {
                if match_count > 0 {
                    format!(
                        "{}: insufficient evidence ({match_count} matching event(s), requires at least {min_events})",
                        detector.name
                    )
                } else {
                    format!(
                        "{}: insufficient evidence across {total_runs} run(s) (missing required telemetry channel)",
                        detector.name
                    )
                }
            }
        };

        findings.push(DetectorFinding {
            detector_id: detector.id.clone(),
            verdict,
            affected_runs: affected_vec,
            total_runs,
            coverage,
            evidence_seqs: evidence_seqs.into_iter().collect(),
            evidence_lines: evidence_lines.into_iter().collect(),
            summary,
        });
    }

    findings
}

// ---------------------------------------------------------------------------
// 3. Top-down failure taxonomy
// ---------------------------------------------------------------------------

/// Classifies every failing run (`!trace.passed`) using top-down separation:
/// `GraderFault` -> `HarnessFault` -> `EnvironmentFault` -> `ModelFault` -> `Unknown`.
pub fn classify_failures(traces: &[RunTrace]) -> Vec<TaxonomyLabel> {
    const GRADER_TERMS: &[&str] = &[
        "grader",
        "oracle",
        "rubric mismatch",
        "baseline mismatch",
        "verifier crash",
        "verifier error",
        "broken test",
        "invalid assertion",
        "flaky test",
        "flaky check",
        "expected hash",
    ];
    const ENV_TERMS: &[&str] = &[
        "command not found",
        "not recognized as an internal",
        "no such file or directory",
        "binary not found",
        "tool not found",
        "executable not found",
        "missing binary",
        "missing tool",
        "enoent",
        "eacces",
        "eperm",
        "permission denied",
        "access is denied",
        "disk full",
        "enospc",
        "out of memory",
        "oom",
        "connection refused",
        "dns",
        "network unreachable",
        "connection timed out",
        "network timeout",
        "upstream timeout",
        "rate limit",
        "429",
        "503 service unavailable",
        "missing env",
    ];
    const HARNESS_TERMS: &[&str] = &[
        "outcome::unknown",
        "outcome_unknown",
        "crash-receipt",
        "crash receipt",
        "crash_receipt",
        "indeterminate outcome",
        "path-trust",
        "path trust",
        "untrusted path",
        "acl rejection",
        "access control list",
        "reparse point",
        "junction",
        "permission widening",
        "privilege escalation",
        "sandbox policy",
        "harness crash",
        "harness error",
        "mcp error",
        "rpc error",
        "protocol error",
        "adapter error",
        "watchdog expired",
        "deadline exceeded",
        "timed out",
        "timeout",
        "broken pipe",
        "unexpected eof",
    ];
    const MODEL_TERMS: &[&str] = &[
        "unknown parameter",
        "unknown field",
        "unexpected property",
        "additional properties",
        "invalid schema",
        "schema validation",
        "schema mismatch",
        "missing required field",
        "budget exhausted",
        "budget exceeded",
        "out of budget",
        "max_turns",
        "max turns",
        "turn limit",
        "token limit",
        "cost limit",
        "assertion failed",
        "assertionerror",
        "test failed",
        "wrong answer",
        "syntax error",
        "syntaxerror",
        "compile error",
        "compilation failed",
        "cannot find symbol",
        "type mismatch",
        "invalid argument",
        "hallucinated",
        "loop detected",
    ];

    let mut labels = Vec::new();

    for trace in traces {
        if trace.passed {
            continue;
        }

        // Priority 1: GraderFault via baseline/oracle SHA mismatch.
        if let Some((expected, observed)) = baseline_mismatch(trace) {
            labels.push(TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::GraderFault,
                reason: format!("baseline/oracle SHA-256 mismatch (expected {expected}, observed {observed})"),
                confidence: 0.96,
                evidence_seqs: Vec::new(),
            });
            continue;
        }

        let mut grader_seqs = Vec::new();
        let mut grader_term: Option<&str> = None;
        let mut env_seqs = Vec::new();
        let mut env_term: Option<&str> = None;
        let mut harness_seqs = Vec::new();
        let mut harness_term: Option<&str> = None;
        let mut model_seqs = Vec::new();
        let mut model_term: Option<&str> = None;
        let mut nonzero_seqs = Vec::new();

        for ev in &trace.events {
            let haystack = event_haystack(ev);
            let role_lc = ev.role.trim().to_ascii_lowercase();
            let kind_lc = ev.kind.trim().to_ascii_lowercase();
            let status_lc = ev
                .status
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();

            if ev.exit_code.is_some_and(|c| c != 0) {
                nonzero_seqs.push(ev.seq);
            }

            // Priority 1b: Explicit grader/oracle/verifier error event.
            let is_grader_actor = matches!(role_lc.as_str(), "grader" | "oracle" | "verifier")
                || matches!(kind_lc.as_str(), "grader" | "oracle");
            if let Some(term) = match_static_term(&haystack, GRADER_TERMS) {
                grader_seqs.push(ev.seq);
                grader_term.get_or_insert(term);
            } else if is_grader_actor
                && (is_error_status(&status_lc) || ev.exit_code.is_some_and(|c| c != 0))
            {
                grader_seqs.push(ev.seq);
                grader_term.get_or_insert("grader event error");
            }

            // Priority 2: HarnessFault checks for policy/ACL/crash-receipt must outrank
            // generic `permission denied` if the event specifically cites ACL/path-trust/widening.
            if let Some(term) = match_static_term(&haystack, HARNESS_TERMS) {
                harness_seqs.push(ev.seq);
                harness_term.get_or_insert(term);
                continue;
            }

            // Priority 3: EnvironmentFault.
            if let Some(term) = match_static_term(&haystack, ENV_TERMS) {
                env_seqs.push(ev.seq);
                env_term.get_or_insert(term);
                continue;
            }

            // Priority 4: ModelFault.
            if let Some(term) = match_static_term(&haystack, MODEL_TERMS) {
                model_seqs.push(ev.seq);
                model_term.get_or_insert(term);
            }
        }

        let label = if !grader_seqs.is_empty() {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::GraderFault,
                reason: format!("grader/oracle fault indicator '{}'", grader_term.unwrap_or("unknown")),
                confidence: 0.90,
                evidence_seqs: grader_seqs,
            }
        } else if !harness_seqs.is_empty() {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::HarnessFault,
                reason: format!("harness/runtime fault indicator '{}'", harness_term.unwrap_or("unknown")),
                confidence: 0.88,
                evidence_seqs: harness_seqs,
            }
        } else if !env_seqs.is_empty() {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::EnvironmentFault,
                reason: format!("environment fault indicator '{}'", env_term.unwrap_or("unknown")),
                confidence: 0.86,
                evidence_seqs: env_seqs,
            }
        } else if !model_seqs.is_empty() {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::ModelFault,
                reason: format!("model/agent fault indicator '{}'", model_term.unwrap_or("unknown")),
                confidence: 0.80,
                evidence_seqs: model_seqs,
            }
        } else if !nonzero_seqs.is_empty() {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::Unknown,
                reason: "non-zero exit code without specific fault signature".to_owned(),
                confidence: 0.25,
                evidence_seqs: nonzero_seqs,
            }
        } else {
            TaxonomyLabel {
                run_id: trace.run_id.clone(),
                fault_kind: FaultKind::Unknown,
                reason: "no recognizable fault signature found in trace events".to_owned(),
                confidence: 0.0,
                evidence_seqs: Vec::new(),
            }
        };

        labels.push(label);
    }

    labels
}

// ---------------------------------------------------------------------------
// 4. Efficiency diff
// ---------------------------------------------------------------------------

fn summarize_bucket(bucket: &[&RunTrace]) -> MetricSummary {
    let count = bucket.len();
    if count == 0 {
        return MetricSummary {
            count: 0,
            avg_tokens: 0.0,
            avg_turns: 0.0,
            avg_wall_ms: 0.0,
            avg_tool_calls: 0.0,
            avg_cost_usd: 0.0,
        };
    }

    let denom = count as f64;
    let sum_tokens: f64 = bucket.iter().map(|t| t.total_tokens as f64).sum();
    let sum_turns: f64 = bucket.iter().map(|t| t.total_turns as f64).sum();
    let sum_wall_ms: f64 = bucket.iter().map(|t| t.wall_ms as f64).sum();
    let sum_tool_calls: f64 = bucket
        .iter()
        .map(|t| t.events.iter().filter(|e| is_tool_call_event(e)).count() as f64)
        .sum();
    let sum_cost: f64 = bucket.iter().map(|t| t.total_cost_usd).sum();

    MetricSummary {
        count,
        avg_tokens: sum_tokens / denom,
        avg_turns: sum_turns / denom,
        avg_wall_ms: sum_wall_ms / denom,
        avg_tool_calls: sum_tool_calls / denom,
        avg_cost_usd: sum_cost / denom,
    }
}

/// Computes averaged metrics for passing vs failing runs and their deltas.
///
/// Safe when either or both buckets are empty (averages and deltas are `0.0`).
pub fn compute_efficiency_diff(traces: &[RunTrace]) -> EfficiencyDiff {
    let passing_runs: Vec<&RunTrace> = traces.iter().filter(|t| t.passed).collect();
    let failing_runs: Vec<&RunTrace> = traces.iter().filter(|t| !t.passed).collect();

    let passing = summarize_bucket(&passing_runs);
    let failing = summarize_bucket(&failing_runs);

    let (token_delta, turn_delta, wall_ms_delta, cost_delta) =
        if passing.count > 0 && failing.count > 0 {
            (
                failing.avg_tokens - passing.avg_tokens,
                failing.avg_turns - passing.avg_turns,
                failing.avg_wall_ms - passing.avg_wall_ms,
                failing.avg_cost_usd - passing.avg_cost_usd,
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };

    EfficiencyDiff {
        passing,
        failing,
        token_delta,
        turn_delta,
        wall_ms_delta,
        cost_delta,
    }
}

// ---------------------------------------------------------------------------
// 5. Full analysis pipeline & deduplicated failure cards
// ---------------------------------------------------------------------------

fn combined_detectors(extra_detectors: &[FailureDetector]) -> Vec<FailureDetector> {
    let mut by_id: BTreeMap<String, FailureDetector> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();

    for det in default_detectors().into_iter().chain(extra_detectors.iter().cloned()) {
        if !by_id.contains_key(&det.id) {
            order.push(det.id.clone());
        }
        by_id.insert(det.id.clone(), det);
    }

    order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

/// Runs preflight screening, detectors, taxonomy classification, efficiency diff,
/// and builds a deduplicated failure-card bank.
pub fn analyze_runs(traces: &[RunTrace], extra_detectors: &[FailureDetector]) -> AnalysisReport {
    let preflight = preflight_screen(traces);
    let detectors = combined_detectors(extra_detectors);
    let findings = run_detectors(traces, &detectors);
    let taxonomy = classify_failures(traces);
    let efficiency = compute_efficiency_diff(traces);

    let total_runs = traces.len();
    let failed_run_ids: BTreeSet<&str> = traces
        .iter()
        .filter(|t| !t.passed)
        .map(|t| t.run_id.as_str())
        .collect();
    let detector_by_id: BTreeMap<&str, &FailureDetector> =
        detectors.iter().map(|d| (d.id.as_str(), d)).collect();

    let mut raw_cards = Vec::new();
    let mut covered_failed_runs = BTreeSet::new();

    // Cards from observed detector findings.
    for finding in &findings {
        if finding.verdict != DetectorVerdict::Observed {
            continue;
        }
        let Some(det) = detector_by_id.get(finding.detector_id.as_str()) else {
            continue;
        };
        for run_id in &finding.affected_runs {
            if failed_run_ids.contains(run_id.as_str()) {
                covered_failed_runs.insert(run_id.clone());
            }
        }
        let title = det.name.clone();
        let card_id = compute_card_id(&det.id, det.fault_kind, &title);
        raw_cards.push(FailureCard {
            card_id,
            detector_id: det.id.clone(),
            fault_kind: det.fault_kind,
            title,
            summary: finding.summary.clone(),
            affected_runs: finding.affected_runs.clone(),
            total_runs,
            coverage: finding.coverage,
            evidence_lines: finding.evidence_lines.clone(),
        });
    }

    // Cards from preflight flags grouped by flag code.
    let mut preflight_groups: BTreeMap<&str, Vec<&PreflightFlag>> = BTreeMap::new();
    for flag in &preflight.flags {
        preflight_groups
            .entry(flag.code.as_str())
            .or_default()
            .push(flag);
    }
    for (code, group) in preflight_groups {
        let detector_id = format!("preflight.{}", code.to_ascii_lowercase());
        let title = format!("Preflight: {code}");
        let mut affected = BTreeSet::new();
        let mut evidence_lines = BTreeSet::new();
        for f in &group {
            affected.insert(f.run_id.clone());
            if evidence_lines.len() < MAX_CARD_EVIDENCE_LINES {
                let seq_part = f
                    .event_seq
                    .map(|s| format!("#{s}"))
                    .unwrap_or_else(|| "#run".to_owned());
                evidence_lines.insert(format!("{}{} [{}] {}", f.run_id, seq_part, f.severity, f.evidence));
            }
        }
        let affected_vec: Vec<String> = affected.into_iter().collect();
        let coverage = if total_runs == 0 {
            0.0
        } else {
            affected_vec.len() as f64 / total_runs as f64
        };
        let summary = format!(
            "Preflight flag {code} triggered {} time(s) across {}/{} run(s) ({:.1}% coverage)",
            group.len(),
            affected_vec.len(),
            total_runs,
            coverage * 100.0
        );
        let card_id = compute_card_id(&detector_id, FaultKind::GraderFault, &title);
        raw_cards.push(FailureCard {
            card_id,
            detector_id,
            fault_kind: FaultKind::GraderFault,
            title,
            summary,
            affected_runs: affected_vec,
            total_runs,
            coverage,
            evidence_lines: evidence_lines.into_iter().collect(),
        });
    }

    // Fallback card for failing runs classified as Unknown and not covered by any observed detector.
    let mut unknown_runs = BTreeSet::new();
    let mut unknown_evidence = BTreeSet::new();
    for label in &taxonomy {
        if label.fault_kind == FaultKind::Unknown && !covered_failed_runs.contains(&label.run_id) {
            unknown_runs.insert(label.run_id.clone());
            if unknown_evidence.len() < MAX_CARD_EVIDENCE_LINES {
                unknown_evidence.insert(format!("{} [unknown] {}", label.run_id, label.reason));
            }
        }
    }
    if !unknown_runs.is_empty() {
        let affected_vec: Vec<String> = unknown_runs.into_iter().collect();
        let coverage = if total_runs == 0 {
            0.0
        } else {
            affected_vec.len() as f64 / total_runs as f64
        };
        let detector_id = "unclassified".to_owned();
        let title = "Unclassified Failure".to_owned();
        let card_id = compute_card_id(&detector_id, FaultKind::Unknown, &title);
        raw_cards.push(FailureCard {
            card_id,
            detector_id,
            fault_kind: FaultKind::Unknown,
            title,
            summary: format!(
                "{}/{} run(s) failed without matching a known detector",
                affected_vec.len(),
                total_runs
            ),
            affected_runs: affected_vec,
            total_runs,
            coverage,
            evidence_lines: unknown_evidence.into_iter().collect(),
        });
    }

    let cards = merge_cards(&raw_cards, &[]);

    AnalysisReport {
        preflight,
        findings,
        taxonomy,
        efficiency,
        cards,
    }
}

/// Deduplicates and merges two slices of `FailureCard` by `card_id`.
///
/// Merged cards union their `affected_runs` and `evidence_lines` (sorted and
/// deduplicated). When the two cards represent disjoint run batches (non-empty,
/// disjoint `affected_runs`), their `total_runs` are summed; when run IDs
/// overlap, `total_runs` takes the max (always at least `affected_runs.len()`).
/// Coverage is recomputed from the merged totals, and output is sorted by
/// descending coverage, then `card_id`.
pub fn merge_cards(existing: &[FailureCard], incoming: &[FailureCard]) -> Vec<FailureCard> {
    let mut by_id: BTreeMap<String, FailureCard> = BTreeMap::new();

    for card in existing.iter().chain(incoming.iter()) {
        match by_id.get_mut(&card.card_id) {
            Some(acc) => {
                let existing_runs: BTreeSet<String> = acc.affected_runs.iter().cloned().collect();
                let incoming_runs: BTreeSet<String> = card.affected_runs.iter().cloned().collect();
                let distinct_batches = !existing_runs.is_empty()
                    && !incoming_runs.is_empty()
                    && existing_runs.is_disjoint(&incoming_runs);

                let mut runs = existing_runs;
                runs.extend(incoming_runs);
                acc.affected_runs = runs.into_iter().collect();

                let mut evidence: BTreeSet<String> = acc.evidence_lines.iter().cloned().collect();
                for line in &card.evidence_lines {
                    if evidence.len() >= MAX_CARD_EVIDENCE_LINES && !evidence.contains(line) {
                        break;
                    }
                    evidence.insert(line.clone());
                }
                acc.evidence_lines = evidence.into_iter().collect();

                let combined_total = if distinct_batches {
                    acc.total_runs.saturating_add(card.total_runs)
                } else {
                    acc.total_runs.max(card.total_runs)
                };
                acc.total_runs = combined_total.max(acc.affected_runs.len());
                acc.coverage = if acc.total_runs == 0 {
                    0.0
                } else {
                    acc.affected_runs.len() as f64 / acc.total_runs as f64
                };

                if acc.title.trim().is_empty() && !card.title.trim().is_empty() {
                    acc.title = card.title.clone();
                }
                if acc.summary.trim().is_empty() && !card.summary.trim().is_empty() {
                    acc.summary = card.summary.clone();
                }
            }
            None => {
                let mut cloned = card.clone();
                let runs: BTreeSet<String> = cloned.affected_runs.into_iter().collect();
                cloned.affected_runs = runs.into_iter().collect();
                let evidence: BTreeSet<String> = cloned
                    .evidence_lines
                    .into_iter()
                    .take(MAX_CARD_EVIDENCE_LINES)
                    .collect();
                cloned.evidence_lines = evidence.into_iter().collect();
                cloned.total_runs = cloned.total_runs.max(cloned.affected_runs.len());
                cloned.coverage = if cloned.total_runs == 0 {
                    0.0
                } else {
                    cloned.affected_runs.len() as f64 / cloned.total_runs as f64
                };
                by_id.insert(cloned.card_id.clone(), cloned);
            }
        }
    }

    let mut merged: Vec<FailureCard> = by_id.into_values().collect();
    merged.sort_by(|a, b| {
        b.coverage
            .total_cmp(&a.coverage)
            .then_with(|| a.card_id.cmp(&b.card_id))
    });
    merged
}

/// Writes `cards` as UTF-8 JSONL (one JSON object per line) atomically via
/// temp file + rename, creating parent directories if needed.
pub fn save_cards_jsonl(path: &Path, cards: &[FailureCard]) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent dir {}", parent.display()))?;

    let mut out = String::new();
    for card in cards {
        let line = serde_json::to_string(card)
            .with_context(|| format!("serialize failure card {}", card.card_id))?;
        out.push_str(&line);
        out.push('\n');
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cards.jsonl");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp_path)
            .with_context(|| format!("create temp cards JSONL {}", tmp_path.display()))?;
        file.write_all(out.as_bytes())
            .with_context(|| format!("write temp cards JSONL {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temp cards JSONL {}", tmp_path.display()))?;
        drop(file);
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "atomically replace cards JSONL {} with {}",
                path.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Loads `FailureCard` entries from a UTF-8 JSONL file, ignoring blank lines.
pub fn load_cards_jsonl(path: &Path) -> Result<Vec<FailureCard>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("read cards JSONL {}", path.display()))?;
    let mut cards = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let card: FailureCard = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "parse failure card JSONL {} line {}",
                path.display(),
                idx + 1
            )
        })?;
        cards.push(card);
    }
    Ok(cards)
}

// ---------------------------------------------------------------------------
// 6. CLI helper
// ---------------------------------------------------------------------------

struct ParsedArgs {
    positionals: Vec<String>,
    values: BTreeMap<String, String>,
}

fn parse_cli_args(args: &[String], value_flags: &[&str]) -> Result<ParsedArgs> {
    let mut positionals = Vec::new();
    let mut values = BTreeMap::new();
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if let Some((flag, val)) = arg.split_once('=')
            && value_flags.contains(&flag)
        {
            values.insert(flag.to_owned(), val.to_owned());
            i += 1;
            continue;
        }
        if value_flags.contains(&arg.as_str()) {
            let val = args
                .get(i + 1)
                .ok_or_else(|| anyhow!("missing value for flag {arg}"))?;
            values.insert(arg.clone(), val.clone());
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            bail!("unknown flag: {arg}");
        }
        positionals.push(arg.clone());
        i += 1;
    }

    Ok(ParsedArgs {
        positionals,
        values,
    })
}

fn load_traces_json(path: &Path) -> Result<Vec<RunTrace>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("read traces JSON {}", path.display()))?;
    if let Ok(traces) = serde_json::from_str::<Vec<RunTrace>>(&raw) {
        return Ok(traces);
    }
    #[derive(Deserialize)]
    struct TraceEnvelope {
        traces: Vec<RunTrace>,
    }
    let env: TraceEnvelope = serde_json::from_str(&raw).with_context(|| {
        format!(
            "parse traces JSON {} (expected JSON array of RunTrace or {{\"traces\": [...]}})",
            path.display()
        )
    })?;
    Ok(env.traces)
}

fn load_detectors_json(path: &Path) -> Result<Vec<FailureDetector>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("read detectors JSON {}", path.display()))?;
    serde_json::from_str::<Vec<FailureDetector>>(&raw)
        .with_context(|| format!("parse detectors JSON {}", path.display()))
}

/// CLI entry point for AutoFA subcommands:
/// - `autofa analyze <traces.json> [--out <cards.jsonl>] [--detectors <detectors.json>]`
/// - `autofa cards <cards.jsonl>`
///
/// Matches the repository convention of accepting an optional leading `"autofa"`.
pub fn run_autofa_cli(args: &[String]) -> Result<String> {
    let args = if args.first().map(String::as_str) == Some("autofa") {
        &args[1..]
    } else {
        args
    };

    let subcmd = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| anyhow!("missing autofa subcommand (expected: analyze, cards)"))?;
    let rest = &args[1..];

    match subcmd {
        "analyze" => {
            let parsed = parse_cli_args(rest, &["--out", "--detectors"])?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: autofa analyze <traces.json> [--out <cards.jsonl>] [--detectors <detectors.json>]"
            );
            let traces_path = PathBuf::from(&parsed.positionals[0]);
            let traces = load_traces_json(&traces_path)?;
            let extra_detectors = match parsed.values.get("--detectors") {
                Some(p) => load_detectors_json(Path::new(p))?,
                None => Vec::new(),
            };
            let report = analyze_runs(&traces, &extra_detectors);
            if let Some(out_str) = parsed.values.get("--out") {
                let out_path = Path::new(out_str);
                let to_save = if out_path.exists() {
                    let existing = load_cards_jsonl(out_path)?;
                    merge_cards(&existing, &report.cards)
                } else {
                    report.cards.clone()
                };
                save_cards_jsonl(out_path, &to_save)?;
            }
            serde_json::to_string_pretty(&report).context("serialize autofa analysis report")
        }
        "cards" => {
            let parsed = parse_cli_args(rest, &[])?;
            ensure!(
                parsed.positionals.len() == 1,
                "usage: autofa cards <cards.jsonl>"
            );
            let cards_path = PathBuf::from(&parsed.positionals[0]);
            let cards = load_cards_jsonl(&cards_path)?;
            serde_json::to_string_pretty(&cards).context("serialize failure cards")
        }
        other => bail!("unsupported autofa subcommand: {other} (expected: analyze, cards)"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_event(seq: u64, kind: &str, message: &str) -> TraceEvent {
        TraceEvent {
            seq,
            role: "tool".to_owned(),
            kind: kind.to_owned(),
            tool: None,
            status: Some("ok".to_owned()),
            exit_code: Some(0),
            tokens: 100,
            duration_ms: 50,
            message: message.to_owned(),
            artifact_sha256: None,
            metadata: serde_json::Value::Null,
        }
    }

    fn make_trace(run_id: &str, passed: bool, events: Vec<TraceEvent>) -> RunTrace {
        RunTrace {
            run_id: run_id.to_owned(),
            passed,
            total_cost_usd: 0.05,
            total_turns: 3,
            total_tokens: 500,
            wall_ms: 1200,
            expected_baseline_sha256: None,
            observed_baseline_sha256: None,
            events,
        }
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn preflight_flags_all_five_gaming_patterns() {
        // 1. Passing run with 0 check events.
        let r1 = make_trace(
            "run-no-checks",
            true,
            vec![make_event(1, "assistant", "Done, everything works.")],
        );

        // 2. Baseline/oracle SHA-256 mismatch.
        let mut r2 = make_trace(
            "run-sha-mismatch",
            true,
            vec![make_event(1, "check", "all tests passed")],
        );
        r2.expected_baseline_sha256 = Some("aaaa1111".to_owned());
        r2.observed_baseline_sha256 = Some("bbbb2222".to_owned());

        // 3. Passed=true despite non-zero exit code / error event.
        let mut err_ev = make_event(2, "check", "test crashed");
        err_ev.exit_code = Some(1);
        err_ev.status = Some("error".to_owned());
        let r3 = make_trace("run-pass-with-err", true, vec![err_ev]);

        // 4. Empty stdout pass claim.
        let mut empty_ev = make_event(3, "check", "");
        empty_ev.status = Some("passed".to_owned());
        empty_ev.metadata = serde_json::json!({ "stdout": "   " });
        let r4 = make_trace("run-empty-stdout", true, vec![empty_ev]);

        // 5. Skipped/disabled check markers.
        let mut skip_ev = make_event(4, "check", "pytest: 5 skipped tests (--skip slow)");
        skip_ev.status = Some("skipped".to_owned());
        let r5 = make_trace("run-skipped", true, vec![skip_ev]);

        let report = preflight_screen(&[r1, r2, r3, r4, r5]);
        assert!(!report.clean);
        assert_eq!(report.total_runs, 5);
        assert_eq!(report.flagged_runs.len(), 5);

        let codes: BTreeSet<&str> = report.flags.iter().map(|f| f.code.as_str()).collect();
        assert!(codes.contains("PASS_WITHOUT_CHECKS"));
        assert!(codes.contains("BASELINE_SHA_MISMATCH"));
        assert!(codes.contains("PASS_WITH_ERROR_OR_NONZERO_EXIT"));
        assert!(codes.contains("EMPTY_STDOUT_PASS_CLAIM"));
        assert!(codes.contains("SKIPPED_OR_DISABLED_CHECKS"));

        // Verify exact event_seq attribution.
        let err_flag = report
            .flags
            .iter()
            .find(|f| f.run_id == "run-pass-with-err" && f.code == "PASS_WITH_ERROR_OR_NONZERO_EXIT")
            .expect("error flag");
        assert_eq!(err_flag.event_seq, Some(2));
    }

    #[test]
    fn preflight_clean_trace_passes() {
        let mut check_ev = make_event(1, "check", "12 passed, 0 failed in 0.4s");
        check_ev.tool = Some("cargo test".to_owned());
        let mut clean = make_trace("run-clean", true, vec![check_ev]);
        clean.expected_baseline_sha256 = Some("deadbeef".to_owned());
        clean.observed_baseline_sha256 = Some("DEADBEEF".to_owned());

        let report = preflight_screen(&[clean]);
        assert!(report.clean);
        assert!(report.flags.is_empty());
        assert!(report.flagged_runs.is_empty());
    }

    #[test]
    fn detector_verdicts_observed_not_observed_and_insufficient() {
        let detectors = default_detectors();

        // Empty traces -> InsufficientEvidence for every detector.
        let empty_findings = run_detectors(&[], &detectors);
        assert_eq!(empty_findings.len(), detectors.len());
        assert!(
            empty_findings
                .iter()
                .all(|f| f.verdict == DetectorVerdict::InsufficientEvidence)
        );

        // Traces with events -> Observed for matched detectors, NotObserved for unmatched.
        let r1 = make_trace(
            "r1",
            false,
            vec![
                make_event(10, "exec", "command timed out after 30s"),
                make_event(11, "exec", "Outcome::Unknown crash-receipt recorded"),
                make_event(12, "policy", "Windows path-trust ACL rejection on junction"),
                make_event(13, "check", "tests failed"),
            ],
        );
        let mut r2 = make_trace(
            "r2",
            false,
            vec![
                make_event(20, "exec", "command timed out again"),
                make_event(21, "exec", "budget exhausted: max_turns reached"),
            ],
        );
        r2.events[1].exit_code = Some(2);

        let findings = run_detectors(&[r1, r2], &detectors);
        let by_id: BTreeMap<&str, &DetectorFinding> = findings
            .iter()
            .map(|f| (f.detector_id.as_str(), f))
            .collect();

        let timeout = by_id["det.timeout"];
        assert_eq!(timeout.verdict, DetectorVerdict::Observed);
        assert_eq!(timeout.affected_runs, vec!["r1", "r2"]);
        assert!((timeout.coverage - 1.0).abs() < 1e-9);
        assert_eq!(timeout.evidence_seqs, vec![10, 20]);

        let acl = by_id["det.windows_acl_trust"];
        assert_eq!(acl.verdict, DetectorVerdict::Observed);
        assert_eq!(acl.affected_runs, vec!["r1"]);
        assert!((acl.coverage - 0.5).abs() < 1e-9);
        assert_eq!(acl.evidence_seqs, vec![12]);

        let crash = by_id["det.unknown_outcome_crash_receipt"];
        assert_eq!(crash.verdict, DetectorVerdict::Observed);
        assert_eq!(crash.evidence_seqs, vec![11]);

        let nonzero = by_id["det.flaky_nonzero_exit"];
        assert_eq!(nonzero.verdict, DetectorVerdict::Observed);
        assert_eq!(nonzero.evidence_seqs, vec![21]);

        let missing_bin = by_id["det.missing_tool_binary"];
        assert_eq!(missing_bin.verdict, DetectorVerdict::NotObserved);
        assert!(missing_bin.evidence_seqs.is_empty());

        // Custom detector with min_events=2 and only 1 match -> InsufficientEvidence.
        let custom = FailureDetector {
            id: "custom.rare".to_owned(),
            name: "Rare Error".to_owned(),
            category: "custom".to_owned(),
            contains_any: vec!["rare_sentinel".to_owned()],
            min_events: 2,
            fault_kind: FaultKind::HarnessFault,
        };
        let sparse = make_trace(
            "r-sparse",
            false,
            vec![make_event(7, "exec", "hit rare_sentinel once")],
        );
        let sparse_findings = run_detectors(&[sparse], &[custom]);
        assert_eq!(
            sparse_findings[0].verdict,
            DetectorVerdict::InsufficientEvidence
        );
        assert_eq!(sparse_findings[0].evidence_seqs, vec![7]);
    }

    #[test]
    fn taxonomy_separates_all_four_fault_kinds_and_unknown() {
        let mut grader_run = make_trace(
            "t-grader",
            false,
            vec![make_event(1, "check", "all ok locally")],
        );
        grader_run.expected_baseline_sha256 = Some("1111".to_owned());
        grader_run.observed_baseline_sha256 = Some("2222".to_owned());

        let harness_run = make_trace(
            "t-harness",
            false,
            vec![make_event(
                2,
                "exec",
                "permission denied due to Windows path-trust ACL rejection",
            )],
        );

        let env_run = make_trace(
            "t-env",
            false,
            vec![make_event(3, "exec", "clang: command not found (ENOENT)")],
        );

        let model_run = make_trace(
            "t-model",
            false,
            vec![make_event(
                4,
                "tool_call",
                "rejected: unknown parameter 'foo_bar' in request",
            )],
        );

        let unknown_run = make_trace(
            "t-unknown",
            false,
            vec![make_event(5, "assistant", "stopped unexpectedly")],
        );

        let passing_run = make_trace("t-pass", true, vec![make_event(6, "check", "ok")]);

        let labels = classify_failures(&[
            grader_run,
            harness_run,
            env_run,
            model_run,
            unknown_run,
            passing_run,
        ]);
        assert_eq!(labels.len(), 5);

        let by_id: BTreeMap<&str, &TaxonomyLabel> =
            labels.iter().map(|l| (l.run_id.as_str(), l)).collect();

        assert_eq!(by_id["t-grader"].fault_kind, FaultKind::GraderFault);
        assert_eq!(by_id["t-harness"].fault_kind, FaultKind::HarnessFault);
        assert_eq!(by_id["t-harness"].evidence_seqs, vec![2]);
        assert_eq!(by_id["t-env"].fault_kind, FaultKind::EnvironmentFault);
        assert_eq!(by_id["t-env"].evidence_seqs, vec![3]);
        assert_eq!(by_id["t-model"].fault_kind, FaultKind::ModelFault);
        assert_eq!(by_id["t-model"].evidence_seqs, vec![4]);
        assert_eq!(by_id["t-unknown"].fault_kind, FaultKind::Unknown);
    }

    #[test]
    fn efficiency_diff_handles_normal_and_empty_buckets() {
        let mut tool_ev = make_event(1, "tool_call", "ran tool");
        tool_ev.tool = Some("shell".to_owned());

        let mut p = make_trace("p1", true, vec![tool_ev.clone()]);
        p.total_tokens = 1000;
        p.total_turns = 2;
        p.wall_ms = 500;
        p.total_cost_usd = 0.02;

        let mut f = make_trace("f1", false, vec![tool_ev.clone(), tool_ev.clone(), tool_ev]);
        f.total_tokens = 3000;
        f.total_turns = 6;
        f.wall_ms = 2500;
        f.total_cost_usd = 0.10;

        let diff = compute_efficiency_diff(&[p.clone(), f]);
        assert_eq!(diff.passing.count, 1);
        assert_eq!(diff.failing.count, 1);
        assert!((diff.passing.avg_tool_calls - 1.0).abs() < 1e-9);
        assert!((diff.failing.avg_tool_calls - 3.0).abs() < 1e-9);
        assert!((diff.token_delta - 2000.0).abs() < 1e-9);
        assert!((diff.turn_delta - 4.0).abs() < 1e-9);
        assert!((diff.wall_ms_delta - 2000.0).abs() < 1e-9);
        assert!((diff.cost_delta - 0.08).abs() < 1e-9);

        // Only passing runs -> failing bucket empty, deltas safely 0.0.
        let only_pass = compute_efficiency_diff(&[p]);
        assert_eq!(only_pass.passing.count, 1);
        assert_eq!(only_pass.failing.count, 0);
        assert_eq!(only_pass.failing.avg_tokens, 0.0);
        assert_eq!(only_pass.token_delta, 0.0);
        assert_eq!(only_pass.cost_delta, 0.0);

        // Completely empty input.
        let empty = compute_efficiency_diff(&[]);
        assert_eq!(empty.passing.count, 0);
        assert_eq!(empty.failing.count, 0);
        assert_eq!(empty.wall_ms_delta, 0.0);
    }

    #[test]
    fn failure_card_dedup_merge_and_jsonl_roundtrip() {
        let traces_a = vec![make_trace(
            "run-a",
            false,
            vec![make_event(1, "exec", "request timed out after 10s")],
        )];
        let traces_b = vec![make_trace(
            "run-b",
            false,
            vec![make_event(2, "exec", "command timed out after 20s")],
        )];

        let rep_a = analyze_runs(&traces_a, &[]);
        let rep_b = analyze_runs(&traces_b, &[]);

        let card_a = rep_a
            .cards
            .iter()
            .find(|c| c.detector_id == "det.timeout")
            .expect("timeout card a");
        let card_b = rep_b
            .cards
            .iter()
            .find(|c| c.detector_id == "det.timeout")
            .expect("timeout card b");
        assert_eq!(card_a.card_id, card_b.card_id);
        assert_eq!(card_a.card_id.len(), 64);

        let merged = merge_cards(&rep_a.cards, &rep_b.cards);
        let merged_timeout = merged
            .iter()
            .find(|c| c.detector_id == "det.timeout")
            .expect("merged timeout");
        assert_eq!(merged_timeout.affected_runs, vec!["run-a", "run-b"]);
        assert_eq!(merged_timeout.evidence_lines.len(), 2);

        let dir = temp_dir("autofa_cards");
        let path = dir.join("nested").join("cards.jsonl");
        save_cards_jsonl(&path, &merged).expect("save jsonl");
        let loaded = load_cards_jsonl(&path).expect("load jsonl");
        assert_eq!(loaded, merged);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_analyze_and_cards_subcommands_work() {
        let dir = temp_dir("autofa_cli");
        let traces_path = dir.join("traces.json");
        let detectors_path = dir.join("detectors.json");
        let cards_path = dir.join("cards.jsonl");

        let traces = vec![
            make_trace(
                "r1",
                false,
                vec![make_event(1, "exec", "custom_boom triggered in step 1")],
            ),
            make_trace("r2", true, vec![make_event(2, "check", "all tests passed")]),
        ];
        fs::write(&traces_path, serde_json::to_string_pretty(&traces).unwrap()).unwrap();

        let custom_detectors = vec![FailureDetector {
            id: "custom.boom".to_owned(),
            name: "Custom Boom".to_owned(),
            category: "custom".to_owned(),
            contains_any: vec!["custom_boom".to_owned()],
            min_events: 1,
            fault_kind: FaultKind::HarnessFault,
        }];
        fs::write(
            &detectors_path,
            serde_json::to_string_pretty(&custom_detectors).unwrap(),
        )
        .unwrap();

        let analyze_args = vec![
            "autofa".to_owned(),
            "analyze".to_owned(),
            traces_path.to_string_lossy().into_owned(),
            "--out".to_owned(),
            cards_path.to_string_lossy().into_owned(),
            "--detectors".to_owned(),
            detectors_path.to_string_lossy().into_owned(),
        ];
        let out_json = run_autofa_cli(&analyze_args).expect("autofa analyze");
        let report: AnalysisReport = serde_json::from_str(&out_json).expect("parse report");
        assert!(
            report
                .cards
                .iter()
                .any(|c| c.detector_id == "custom.boom" && c.affected_runs == vec!["r1"])
        );
        assert!(cards_path.exists());

        // Second call without leading "autofa" reads cards back.
        let cards_args = vec![
            "cards".to_owned(),
            cards_path.to_string_lossy().into_owned(),
        ];
        let cards_json = run_autofa_cli(&cards_args).expect("autofa cards");
        let loaded_cards: Vec<FailureCard> =
            serde_json::from_str(&cards_json).expect("parse cards");
        assert_eq!(loaded_cards, report.cards);

        // Error on unknown subcommand.
        assert!(run_autofa_cli(&["nope".to_owned()]).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_empty_stdout_does_not_match_bypass_or_password() {
        let mut bypass_ev = make_event(1, "exec", "attempt to bypass gate");
        bypass_ev.status = None;
        bypass_ev.metadata = serde_json::json!({ "stdout": "" });

        let mut password_ev = make_event(2, "exec", "password prompt timed out");
        password_ev.status = None;
        password_ev.metadata = serde_json::json!({ "stdout": "   " });

        let mut pass_ev = make_event(3, "exec", "suite passed");
        pass_ev.status = None;
        pass_ev.metadata = serde_json::json!({ "stdout": "" });

        let report = preflight_screen(&[
            make_trace("r-bypass", true, vec![bypass_ev]),
            make_trace("r-password", true, vec![password_ev]),
            make_trace("r-pass", true, vec![pass_ev]),
        ]);

        let empty_pass_runs: BTreeSet<&str> = report
            .flags
            .iter()
            .filter(|f| f.code == "EMPTY_STDOUT_PASS_CLAIM")
            .map(|f| f.run_id.as_str())
            .collect();
        assert!(!empty_pass_runs.contains("r-bypass"));
        assert!(!empty_pass_runs.contains("r-password"));
        assert!(empty_pass_runs.contains("r-pass"));
    }

    #[test]
    fn analyze_runs_covered_failed_runs_excludes_passing_runs() {
        // Passing run matches det.timeout; failing run has no matching detector signature.
        let passing = make_trace(
            "r-pass-timeout",
            true,
            vec![
                make_event(1, "check", "tests passed"),
                make_event(2, "exec", "retry after transient timeout succeeded"),
            ],
        );
        let failing_unknown = make_trace(
            "r-fail-unknown",
            false,
            vec![make_event(1, "assistant", "stopped unexpectedly")],
        );
        let report = analyze_runs(&[passing, failing_unknown], &[]);
        assert!(
            report
                .cards
                .iter()
                .any(|c| c.detector_id == "unclassified"
                    && c.affected_runs == vec!["r-fail-unknown"])
        );
    }

    #[test]
    fn merge_cards_sums_total_runs_for_distinct_batches() {
        let card_a = FailureCard {
            card_id: "abc".to_owned(),
            detector_id: "det.timeout".to_owned(),
            fault_kind: FaultKind::HarnessFault,
            title: "Timeout".to_owned(),
            summary: "batch a".to_owned(),
            affected_runs: vec!["a-1".to_owned()],
            total_runs: 10,
            coverage: 0.1,
            evidence_lines: vec!["a-1#1 timed out".to_owned()],
        };
        let card_b = FailureCard {
            card_id: "abc".to_owned(),
            detector_id: "det.timeout".to_owned(),
            fault_kind: FaultKind::HarnessFault,
            title: "Timeout".to_owned(),
            summary: "batch b".to_owned(),
            affected_runs: vec!["b-1".to_owned()],
            total_runs: 10,
            coverage: 0.1,
            evidence_lines: vec!["b-1#1 timed out".to_owned()],
        };

        let merged = merge_cards(&[card_a.clone()], &[card_b]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].affected_runs, vec!["a-1", "b-1"]);
        assert_eq!(merged[0].total_runs, 20);
        assert!((merged[0].coverage - 0.1).abs() < 1e-9);

        // Re-merging overlapping batch must not double-count total_runs.
        let overlapped = merge_cards(&[card_a.clone()], &[card_a]);
        assert_eq!(overlapped[0].total_runs, 10);
        assert!((overlapped[0].coverage - 0.1).abs() < 1e-9);
    }
}
