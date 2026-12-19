//! Native verification runner cores: JUnit XML case reports and JSON scenario record/compare.
//!
//! JUnit core:
//! - `parse_junit_xml` parses `<testsuite>`/`<testcase>` elements (`name`, `classname`, `time`,
//!   and `<failure>`, `<error>`, `<skipped>` children) into `JUnitCase` records with a small
//!   dependency-free XML scanner (quoted attributes, comments, processing instructions, CDATA,
//!   the five predefined entities and numeric character references).
//! - `summarize_junit_cases` produces count totals plus per-case pass/fail/error/skipped rows.
//! - `write_junit_xml` emits a minimal single-suite report that round-trips through the parser.
//! - `compare_junit_baseline` compares current case outcomes against a baseline. Outcomes are
//!   ranked `Passed < Skipped < Failed < Error`; a strictly higher rank is a regression, a
//!   strictly lower rank is a fix, missing baseline cases fail the comparison, and new cases
//!   fail only when they are not passed/skipped. Case identity is `classname::name` falling
//!   back to `suite::name` and then `name`; duplicate keys keep the last occurrence.
//!
//! Scenario core (pragmatic subset of the original Python `scenarios.py`/`scenario_runner.py`):
//! - A scenario JSON document is either an array of cases or an object with `schema_version: 1`
//!   and a `cases` array (plus optional `name`, `cwd`, `timeout` document defaults).
//! - A case has a unique `name` and either `argv` (full argv), `command` + optional `args`, or
//!   `args` alone (treated as the full argv). Optional fields: `stdin` or `input` (a string is
//!   sent verbatim; any other JSON value is serialized compactly as UTF-8 bytes; `stdin` and
//!   `input` are mutually exclusive), `timeout` (seconds, default 30), `cwd` (relative to the
//!   supplied base directory), `env` (string overrides), and `expected`.
//! - An `expected` object may contain any of `status`, `exit_code` (integer or `null`),
//!   `stdout`, `stderr`, `stdout_sha256`, `stderr_sha256`; at least one field is required.
//! - `record_scenarios` executes every case through `verification::run_command` with bounded
//!   capture (`Compare::Output`) and fills `expected` with status, exit code, stdout/stderr and
//!   their SHA-256 digests. The resulting document is itself a reloadable scenario file.
//! - `compare_scenarios` re-runs each case and compares the observation against its recorded
//!   `expected` block, reporting the changed field names.
//! - Not ported here: interactive/PTY scenarios, filesystem fixtures, streaming/timeline
//!   recording, per-function dispatch, scenario-specific sandboxing, and the full Python
//!   scenario schema.

use crate::verification::{self, Compare, RunOptions};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------------------
// JUnit XML core
// ---------------------------------------------------------------------------

/// Outcome of one JUnit test case.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaseOutcome {
    Passed,
    Failed,
    Error,
    Skipped,
}

impl CaseOutcome {
    pub fn status(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }

    pub fn passed(self) -> bool {
        self == Self::Passed
    }

    fn rank(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Skipped => 1,
            Self::Failed => 2,
            Self::Error => 3,
        }
    }
}

/// One parsed JUnit test case report.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JUnitCase {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    #[serde(default)]
    pub classname: String,
    pub name: String,
    pub outcome: CaseOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl JUnitCase {
    pub fn new(
        classname: impl Into<String>,
        name: impl Into<String>,
        outcome: CaseOutcome,
    ) -> Self {
        Self {
            suite: None,
            classname: classname.into(),
            name: name.into(),
            outcome,
            time_seconds: None,
            message: None,
            detail: None,
        }
    }

    /// Stable comparison key: `classname::name`, then `suite::name`, then `name`.
    pub fn key(&self) -> String {
        let classname = self.classname.trim();
        if !classname.is_empty() {
            return format!("{classname}::{}", self.name);
        }
        if let Some(suite) = self
            .suite
            .as_deref()
            .map(str::trim)
            .filter(|suite| !suite.is_empty())
        {
            return format!("{suite}::{}", self.name);
        }
        self.name.clone()
    }

    pub fn passed(&self) -> bool {
        self.outcome.passed()
    }
}

/// Per-case row of a JUnit summary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JUnitCaseStatus {
    pub key: String,
    pub name: String,
    pub classname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    pub status: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_seconds: Option<f64>,
}

/// Aggregate counts plus per-case outcome rows for a JUnit run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JUnitSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub errored: usize,
    pub skipped: usize,
    pub duration_seconds: f64,
    pub cases: Vec<JUnitCaseStatus>,
}

/// Classification of one case difference against a baseline.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaseChange {
    Regressed,
    Fixed,
    Missing,
    New,
}

/// One changed case between a baseline run and a current run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CaseDelta {
    pub key: String,
    pub name: String,
    pub classname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<CaseOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<CaseOutcome>,
    pub change: CaseChange,
}

/// Outcome of comparing current JUnit cases against a baseline.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JUnitComparison {
    pub passed: bool,
    pub baseline_total: usize,
    pub current_total: usize,
    pub unchanged: usize,
    pub regressed: Vec<CaseDelta>,
    pub fixed: Vec<CaseDelta>,
    pub new_cases: Vec<CaseDelta>,
    pub missing: Vec<CaseDelta>,
}

/// Summarize parsed cases into totals and per-case pass/fail/error/skipped rows.
pub fn summarize_junit_cases(cases: &[JUnitCase]) -> JUnitSummary {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut errored = 0usize;
    let mut skipped = 0usize;
    let mut duration_seconds = 0.0f64;
    let mut rows = Vec::with_capacity(cases.len());
    for case in cases {
        match case.outcome {
            CaseOutcome::Passed => passed += 1,
            CaseOutcome::Failed => failed += 1,
            CaseOutcome::Error => errored += 1,
            CaseOutcome::Skipped => skipped += 1,
        }
        if let Some(time) = case.time_seconds {
            duration_seconds += time;
        }
        rows.push(JUnitCaseStatus {
            key: case.key(),
            name: case.name.clone(),
            classname: case.classname.clone(),
            suite: case.suite.clone(),
            status: case.outcome.status().to_owned(),
            passed: case.outcome.passed(),
            time_seconds: case.time_seconds,
        });
    }
    JUnitSummary {
        total: cases.len(),
        passed,
        failed,
        errored,
        skipped,
        duration_seconds,
        cases: rows,
    }
}

struct OpenDetail {
    tag: String,
    text: String,
}

fn preview(text: &str) -> String {
    let count = text.chars().count();
    let mut out: String = text.chars().take(40).collect();
    if count > 40 {
        out.push_str("...");
    }
    out
}

fn find_tag_end(rest: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, ch) in rest.char_indices().skip(1) {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '>' => return Some(index),
                _ => {}
            },
        }
    }
    None
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;
    let mut text_start = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'&' {
            if let Some(relative_end) = input[index..].find(';') {
                let entity = &input[index + 1..index + relative_end];
                let decoded = match entity {
                    "amp" => Some("&".to_owned()),
                    "lt" => Some("<".to_owned()),
                    "gt" => Some(">".to_owned()),
                    "quot" => Some("\"".to_owned()),
                    "apos" => Some("'".to_owned()),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|ch| ch.to_string())
                    }
                    _ if entity.starts_with('#') => entity[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|ch| ch.to_string()),
                    _ => None,
                };
                if let Some(decoded) = decoded {
                    out.push_str(&input[text_start..index]);
                    out.push_str(&decoded);
                    index += relative_end + 1;
                    text_start = index;
                    continue;
                }
            }
        }
        index += 1;
    }
    out.push_str(&input[text_start..]);
    out
}

fn parse_tag_header(inner: &str) -> Result<(String, BTreeMap<String, String>)> {
    let bytes = inner.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    let name_start = index;
    while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'/' {
        index += 1;
    }
    ensure!(index > name_start, "XML tag is missing a name");
    let name = inner[name_start..index].to_owned();
    let mut attrs = BTreeMap::new();
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let attr_start = index;
        while index < bytes.len() && bytes[index] != b'=' && !bytes[index].is_ascii_whitespace() {
            ensure!(
                bytes[index] != b'/' && bytes[index] != b'>',
                "malformed XML attribute in <{name}>"
            );
            index += 1;
        }
        ensure!(index > attr_start, "malformed XML attribute in <{name}>");
        let attr_name = inner[attr_start..index].to_owned();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        ensure!(
            index < bytes.len() && bytes[index] == b'=',
            "attribute {attr_name} is missing '=' in <{name}>"
        );
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        ensure!(
            index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\''),
            "attribute {attr_name} is missing a quoted value in <{name}>"
        );
        let quote = bytes[index];
        index += 1;
        let value_start = index;
        while index < bytes.len() && bytes[index] != quote {
            index += 1;
        }
        ensure!(
            index < bytes.len(),
            "unterminated attribute value for {attr_name} in <{name}>"
        );
        let raw_value = &inner[value_start..index];
        index += 1;
        attrs.insert(attr_name, decode_xml_entities(raw_value));
    }
    Ok((name, attrs))
}

/// Parse JUnit XML into flat case records.
///
/// Supports `<testsuites>` wrappers, nested `<testsuite>` elements (the innermost named suite is
/// recorded per case), and `<testcase>` elements with `<failure>`, `<error>`, or `<skipped>`
/// children. Malformed tags, unterminated elements, missing testcase names, and invalid `time`
/// attributes are rejected.
pub fn parse_junit_xml(xml: &str) -> Result<Vec<JUnitCase>> {
    let text = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut cases: Vec<JUnitCase> = Vec::new();
    let mut suite_stack: Vec<Option<String>> = Vec::new();
    let mut current: Option<JUnitCase> = None;
    let mut open_detail: Option<OpenDetail> = None;
    let mut position = 0usize;

    while let Some(offset) = text[position..].find('<') {
        let tag_start = position + offset;
        if let Some(detail) = open_detail.as_mut() {
            if tag_start > position {
                detail
                    .text
                    .push_str(&decode_xml_entities(&text[position..tag_start]));
            }
        }
        let rest = &text[tag_start..];
        if rest.starts_with("<!--") {
            let Some(end) = rest[4..].find("-->") else {
                bail!("unterminated XML comment");
            };
            position = tag_start + 4 + end + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let Some(end) = rest[9..].find("]]>") else {
                bail!("unterminated CDATA section");
            };
            let data = &rest[9..9 + end];
            if let Some(detail) = open_detail.as_mut() {
                detail.text.push_str(data);
            }
            position = tag_start + 9 + end + 3;
            continue;
        }
        if rest.starts_with("<?") {
            let Some(end) = rest[2..].find("?>") else {
                bail!("unterminated XML processing instruction");
            };
            position = tag_start + 2 + end + 2;
            continue;
        }
        if rest.starts_with("<!") {
            let Some(end) = rest.find('>') else {
                bail!("unterminated XML declaration");
            };
            position = tag_start + end + 1;
            continue;
        }
        let Some(tag_end_offset) = find_tag_end(rest) else {
            bail!("unterminated XML tag near: {}", preview(rest));
        };
        let raw = &rest[1..tag_end_offset];
        position = tag_start + tag_end_offset + 1;
        let trimmed = raw.trim();
        ensure!(!trimmed.is_empty(), "empty XML tag");
        if let Some(closing) = trimmed.strip_prefix('/') {
            let name = closing.trim();
            match name {
                "testsuite" => {
                    let _ = suite_stack.pop();
                }
                "testcase" => {
                    if let Some(detail) = open_detail.take() {
                        bail!("unterminated <{}> element inside <testcase>", detail.tag);
                    }
                    match current.take() {
                        Some(case) => cases.push(case),
                        None => bail!("closing </testcase> without a matching <testcase>"),
                    }
                }
                "failure" | "error" | "skipped" => {
                    let matches_open = open_detail
                        .as_ref()
                        .is_some_and(|detail| detail.tag == name);
                    if matches_open {
                        let detail = open_detail.take().expect("checked open detail");
                        if let Some(case) = current.as_mut() {
                            if case.detail.is_none() && !detail.text.is_empty() {
                                case.detail = Some(detail.text);
                            }
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let self_closing = trimmed.ends_with('/');
        let inner = if self_closing {
            trimmed[..trimmed.len() - 1].trim_end()
        } else {
            trimmed
        };
        let (name, attrs) = parse_tag_header(inner)?;
        match name.as_str() {
            "testsuite" => {
                if !self_closing {
                    suite_stack.push(attrs.get("name").cloned());
                }
            }
            "testcase" => {
                ensure!(current.is_none(), "nested <testcase> is not supported");
                let case_name = attrs
                    .get("name")
                    .cloned()
                    .filter(|name| !name.is_empty())
                    .context("<testcase> is missing a name attribute")?;
                let classname = attrs.get("classname").cloned().unwrap_or_default();
                let time_seconds = match attrs.get("time") {
                    Some(raw_time) => Some(
                        raw_time
                            .trim()
                            .parse::<f64>()
                            .with_context(|| format!("invalid testcase time attribute: {raw_time}"))?,
                    ),
                    None => None,
                };
                ensure!(
                    time_seconds.map_or(true, |time| time.is_finite() && time >= 0.0),
                    "invalid testcase time attribute"
                );
                let suite = suite_stack.iter().rev().find_map(|entry| entry.clone());
                let case = JUnitCase {
                    suite,
                    classname,
                    name: case_name,
                    outcome: CaseOutcome::Passed,
                    time_seconds,
                    message: None,
                    detail: None,
                };
                if self_closing {
                    cases.push(case);
                } else {
                    current = Some(case);
                }
            }
            "failure" | "error" | "skipped" => {
                if let Some(case) = current.as_mut() {
                    ensure!(
                        open_detail.is_none(),
                        "nested <{name}> element inside <testcase> is not supported"
                    );
                    let outcome = match name.as_str() {
                        "failure" => CaseOutcome::Failed,
                        "error" => CaseOutcome::Error,
                        _ => CaseOutcome::Skipped,
                    };
                    if case.outcome == CaseOutcome::Passed || outcome.rank() > case.outcome.rank()
                    {
                        case.outcome = outcome;
                        case.message = attrs.get("message").cloned();
                    }
                    if !self_closing {
                        open_detail = Some(OpenDetail {
                            tag: name.clone(),
                            text: String::new(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(detail) = open_detail.as_mut() {
        if position < text.len() {
            detail
                .text
                .push_str(&decode_xml_entities(&text[position..]));
        }
    }
    if let Some(detail) = open_detail.take() {
        bail!("unterminated <{}> element", detail.tag);
    }
    if current.is_some() {
        bail!("unterminated <testcase> element");
    }
    Ok(cases)
}

fn escape_xml(value: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\'' if attribute => out.push_str("&apos;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\r' if attribute => out.push_str("&#13;"),
            other if (other as u32) < 0x20 && other != '\t' && other != '\n' && other != '\r' => {
                out.push('\u{fffd}');
            }
            other => out.push(other),
        }
    }
    out
}

fn format_time(seconds: f64) -> String {
    if seconds.is_finite() && seconds >= 0.0 {
        format!("{seconds}")
    } else {
        "0".to_owned()
    }
}

/// Render cases as a minimal single-suite JUnit XML report.
///
/// The suite name is written to the `<testsuite>` element; parsed cases get that name in their
/// `suite` field. Attribute and text escaping round-trips through `parse_junit_xml`.
pub fn write_junit_xml(suite_name: &str, cases: &[JUnitCase]) -> String {
    let summary = summarize_junit_cases(cases);
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!(
        "<testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{}\">\n",
        escape_xml(suite_name, true),
        summary.total,
        summary.failed,
        summary.errored,
        summary.skipped,
        format_time(summary.duration_seconds),
    ));
    for case in cases {
        let classname_attr = if case.classname.is_empty() {
            String::new()
        } else {
            format!(" classname=\"{}\"", escape_xml(&case.classname, true))
        };
        let time_attr = case
            .time_seconds
            .map(|time| format!(" time=\"{}\"", format_time(time)))
            .unwrap_or_default();
        let head = format!(
            "    <testcase{} name=\"{}\"{}",
            classname_attr,
            escape_xml(&case.name, true),
            time_attr,
        );
        match case.outcome {
            CaseOutcome::Passed => out.push_str(&format!("{head}/>\n")),
            CaseOutcome::Failed | CaseOutcome::Error => {
                let tag = if case.outcome == CaseOutcome::Failed {
                    "failure"
                } else {
                    "error"
                };
                let message_attr = case
                    .message
                    .as_deref()
                    .map(|message| format!(" message=\"{}\"", escape_xml(message, true)))
                    .unwrap_or_default();
                out.push_str(&format!("{head}>\n"));
                match case.detail.as_deref() {
                    Some(detail) if !detail.is_empty() => out.push_str(&format!(
                        "      <{tag}{message_attr}>{}</{tag}>\n",
                        escape_xml(detail, false)
                    )),
                    _ => out.push_str(&format!("      <{tag}{message_attr}/>\n")),
                }
                out.push_str("    </testcase>\n");
            }
            CaseOutcome::Skipped => {
                let message_attr = case
                    .message
                    .as_deref()
                    .map(|message| format!(" message=\"{}\"", escape_xml(message, true)))
                    .unwrap_or_default();
                out.push_str(&format!("{head}>\n"));
                match case.detail.as_deref() {
                    Some(detail) if !detail.is_empty() => out.push_str(&format!(
                        "      <skipped{message_attr}>{}</skipped>\n",
                        escape_xml(detail, false)
                    )),
                    _ => out.push_str(&format!("      <skipped{message_attr}/>\n")),
                }
                out.push_str("    </testcase>\n");
            }
        }
    }
    out.push_str("</testsuite>\n");
    out
}

/// Compare current case outcomes against a baseline run.
///
/// A case regresses when its outcome rank increases (`Passed -> Skipped/Failed/Error`,
/// `Skipped -> Failed/Error`, `Failed -> Error`). Missing baseline cases and new non-passing
/// cases (anything other than `Passed`/`Skipped`) make `passed` false.
pub fn compare_junit_baseline(baseline: &[JUnitCase], current: &[JUnitCase]) -> JUnitComparison {
    let baseline_map: BTreeMap<String, &JUnitCase> = baseline
        .iter()
        .map(|case| (case.key(), case))
        .collect();
    let current_map: BTreeMap<String, &JUnitCase> =
        current.iter().map(|case| (case.key(), case)).collect();
    let mut regressed = Vec::new();
    let mut fixed = Vec::new();
    let mut new_cases = Vec::new();
    let mut missing = Vec::new();
    let mut unchanged = 0usize;

    for (key, base) in &baseline_map {
        match current_map.get(key) {
            None => missing.push(CaseDelta {
                key: key.clone(),
                name: base.name.clone(),
                classname: base.classname.clone(),
                baseline: Some(base.outcome),
                current: None,
                change: CaseChange::Missing,
            }),
            Some(cur) => {
                if cur.outcome.rank() > base.outcome.rank() {
                    regressed.push(CaseDelta {
                        key: key.clone(),
                        name: cur.name.clone(),
                        classname: cur.classname.clone(),
                        baseline: Some(base.outcome),
                        current: Some(cur.outcome),
                        change: CaseChange::Regressed,
                    });
                } else if cur.outcome.rank() < base.outcome.rank() {
                    fixed.push(CaseDelta {
                        key: key.clone(),
                        name: cur.name.clone(),
                        classname: cur.classname.clone(),
                        baseline: Some(base.outcome),
                        current: Some(cur.outcome),
                        change: CaseChange::Fixed,
                    });
                } else {
                    unchanged += 1;
                }
            }
        }
    }
    for (key, cur) in &current_map {
        if !baseline_map.contains_key(key) {
            new_cases.push(CaseDelta {
                key: key.clone(),
                name: cur.name.clone(),
                classname: cur.classname.clone(),
                baseline: None,
                current: Some(cur.outcome),
                change: CaseChange::New,
            });
        }
    }
    let passed = regressed.is_empty()
        && missing.is_empty()
        && new_cases.iter().all(|delta| {
            matches!(
                delta.current,
                Some(CaseOutcome::Passed | CaseOutcome::Skipped)
            )
        });
    JUnitComparison {
        passed,
        baseline_total: baseline.len(),
        current_total: current.len(),
        unchanged,
        regressed,
        fixed,
        new_cases,
        missing,
    }
}

// ---------------------------------------------------------------------------
// Scenario record/compare core
// ---------------------------------------------------------------------------

pub const SCENARIO_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_SCENARIO_TIMEOUT: f64 = 30.0;
const MAX_SCENARIO_TIMEOUT: f64 = 3600.0;
const RUN_STATUSES: [&str; 6] = [
    "passed",
    "failed",
    "timed_out",
    "output_limit_exceeded",
    "execution_failed",
    "output_incomplete",
];

fn is_known_status(status: &str) -> bool {
    RUN_STATUSES.contains(&status)
}

fn validate_timeout(seconds: f64, label: &str) -> Result<()> {
    ensure!(
        seconds.is_finite() && seconds > 0.0 && seconds <= MAX_SCENARIO_TIMEOUT,
        "{label} must be greater than 0 and at most {MAX_SCENARIO_TIMEOUT} seconds"
    );
    Ok(())
}

fn validate_sha256_field(label: &str, digest: &str) -> Result<()> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{label} must be a lowercase 64-character SHA-256 hex digest"
    );
    Ok(())
}

fn optional_nonempty_string(
    object: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<Option<String>> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(Some(text.clone())),
        Some(_) => bail!("{label} must be a non-empty string"),
    }
}

fn parse_timeout(value: &Value, label: &str) -> Result<f64> {
    let seconds = value
        .as_f64()
        .with_context(|| format!("{label} must be a number"))?;
    validate_timeout(seconds, label)?;
    Ok(seconds)
}

/// Expected/recorded output for one scenario case.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioExpectation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `None` = not checked; `Some(None)` = expected no exit code; `Some(Some(code))` = exact code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr_sha256: Option<String>,
}

impl ScenarioExpectation {
    pub fn from_value(value: &Value) -> Result<Self> {
        let object = value
            .as_object()
            .context("scenario expected must be an object")?;
        for key in object.keys() {
            ensure!(
                matches!(
                    key.as_str(),
                    "status"
                        | "exit_code"
                        | "stdout"
                        | "stderr"
                        | "stdout_sha256"
                        | "stderr_sha256"
                ),
                "unknown scenario expected field: {key}"
            );
        }
        let optional_string = |key: &str| -> Result<Option<String>> {
            match object.get(key) {
                None => Ok(None),
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(_) => bail!("scenario expected field {key} must be a string"),
            }
        };
        let status = optional_string("status")?;
        if let Some(status) = &status {
            ensure!(
                is_known_status(status),
                "unknown scenario expected status: {status}"
            );
        }
        let exit_code = match object.get("exit_code") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(value) => {
                let code = value
                    .as_i64()
                    .context("scenario expected field exit_code must be an integer or null")?;
                let code =
                    i32::try_from(code).context("scenario expected exit_code is out of range")?;
                Some(Some(code))
            }
        };
        let stdout = optional_string("stdout")?;
        let stderr = optional_string("stderr")?;
        let stdout_sha256 = optional_string("stdout_sha256")?;
        let stderr_sha256 = optional_string("stderr_sha256")?;
        for (label, digest) in [
            ("stdout_sha256", &stdout_sha256),
            ("stderr_sha256", &stderr_sha256),
        ] {
            if let Some(digest) = digest {
                validate_sha256_field(label, digest)?;
            }
        }
        let expectation = Self {
            status,
            exit_code,
            stdout,
            stderr,
            stdout_sha256,
            stderr_sha256,
        };
        let has_field = expectation.status.is_some()
            || expectation.exit_code.is_some()
            || expectation.stdout.is_some()
            || expectation.stderr.is_some()
            || expectation.stdout_sha256.is_some()
            || expectation.stderr_sha256.is_some();
        ensure!(
            has_field,
            "scenario expected object must contain at least one field"
        );
        Ok(expectation)
    }

    pub fn from_observation(observation: &ScenarioObservation) -> Self {
        Self {
            status: Some(observation.status.clone()),
            exit_code: Some(observation.exit_code),
            stdout: Some(observation.stdout.clone()),
            stderr: Some(observation.stderr.clone()),
            stdout_sha256: Some(observation.stdout_sha256.clone()),
            stderr_sha256: Some(observation.stderr_sha256.clone()),
        }
    }
}

/// One scenario case definition (canonicalized to a resolved `argv`).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioCase {
    pub name: String,
    pub argv: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_allowlist: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<ScenarioExpectation>,
}

/// A scenario document loadable from JSON and reloadable after recording.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioDocument {
    pub schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    pub cases: Vec<ScenarioCase>,
}

fn parse_string_array(value: &Value, label: &str) -> Result<Vec<String>> {
    let items = value
        .as_array()
        .with_context(|| format!("{label} must be an array of strings"))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .with_context(|| format!("{label} entries must be strings"))?;
        ensure!(!text.is_empty(), "{label} entries must not be empty");
        out.push(text.to_owned());
    }
    Ok(out)
}

fn parse_case_argv(object: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    let argv_field = object.get("argv");
    let command_field = object.get("command");
    let args_field = object.get("args");
    if let Some(argv) = argv_field {
        ensure!(
            command_field.is_none() && args_field.is_none(),
            "scenario case {name}: use argv, or command with args (not both)"
        );
        let argv = parse_string_array(argv, &format!("scenario case {name} argv"))?;
        ensure!(!argv.is_empty(), "scenario case {name}: argv must not be empty");
        return Ok(argv);
    }
    match command_field {
        Some(command) => {
            let command = match command {
                Value::String(text) if !text.is_empty() => text.clone(),
                _ => bail!("scenario case {name}: command must be a non-empty string"),
            };
            let mut argv = vec![command];
            if let Some(args) = args_field {
                argv.extend(parse_string_array(
                    args,
                    &format!("scenario case {name} args"),
                )?);
            }
            Ok(argv)
        }
        None => {
            let args = args_field
                .with_context(|| format!("scenario case {name}: missing argv (or command+args)"))?;
            let argv = parse_string_array(args, &format!("scenario case {name} args"))?;
            ensure!(!argv.is_empty(), "scenario case {name}: args must not be empty");
            Ok(argv)
        }
    }
}

fn parse_scenario_case(value: &Value, index: usize) -> Result<ScenarioCase> {
    let object = value
        .as_object()
        .with_context(|| format!("scenario case #{} must be an object", index + 1))?;
    for key in object.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "name"
                    | "argv"
                    | "command"
                    | "args"
                    | "stdin"
                    | "input"
                    | "timeout"
                    | "cwd"
                    | "env"
                    | "env_allowlist"
                    | "expected"
            ),
            "unknown scenario case field: {key}"
        );
    }
    let name = match object.get("name") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        Some(_) => bail!("scenario case #{} name must be a non-empty string", index + 1),
        None => bail!("scenario case #{} is missing name", index + 1),
    };
    let argv = parse_case_argv(object, &name)?;
    let stdin = match (object.get("stdin"), object.get("input")) {
        (Some(_), Some(_)) => bail!("scenario case {name}: use stdin or input, not both"),
        (Some(Value::String(text)), None) | (None, Some(Value::String(text))) => {
            Some(text.clone())
        }
        (Some(Value::Null), None) | (None, Some(Value::Null)) => None,
        (Some(value), None) | (None, Some(value)) => {
            Some(serde_json::to_string(value).context("serialize scenario input")?)
        }
        (None, None) => None,
    };
    let timeout = match object.get("timeout") {
        None => None,
        Some(value) => Some(parse_timeout(
            value,
            &format!("scenario case {name} timeout"),
        )?),
    };
    let cwd = match object.get("cwd") {
        None => None,
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
        Some(_) => bail!("scenario case {name}: cwd must be a non-empty string"),
    };
    let env = match object.get("env") {
        None => BTreeMap::new(),
        Some(Value::Object(map)) => {
            let mut env = BTreeMap::new();
            for (key, value) in map {
                ensure!(
                    !key.is_empty(),
                    "scenario case {name}: env variable names must not be empty"
                );
                let text = value.as_str().with_context(|| {
                    format!("scenario case {name}: env value for {key} must be a string")
                })?;
                env.insert(key.clone(), text.to_owned());
            }
            env
        }
        Some(_) => bail!("scenario case {name}: env must be an object of string values"),
    };
    let env_allowlist = match object.get("env_allowlist") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let items = value.as_array().with_context(|| {
                format!("scenario case {name}: env_allowlist must be an array of strings")
            })?;
            let mut allowlist = Vec::with_capacity(items.len());
            let mut seen = BTreeSet::new();
            for item in items {
                let var = item.as_str().with_context(|| {
                    format!("scenario case {name}: env_allowlist entries must be strings")
                })?;
                ensure!(
                    !var.is_empty() && !var.contains('\0') && !var.contains('='),
                    "scenario case {name}: invalid env_allowlist entry: {var}"
                );
                ensure!(
                    seen.insert(var.to_owned()),
                    "scenario case {name}: duplicate env_allowlist entry: {var}"
                );
                allowlist.push(var.to_owned());
            }
            Some(allowlist)
        }
    };
    let expected = match object.get("expected") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            ScenarioExpectation::from_value(value)
                .with_context(|| format!("scenario case {name}: invalid expected"))?,
        ),
    };
    Ok(ScenarioCase {
        name,
        argv,
        stdin,
        timeout,
        cwd,
        env,
        env_allowlist,
        expected,
    })
}

fn parse_scenario_document(
    name: Option<String>,
    cwd: Option<String>,
    timeout: Option<f64>,
    items: &[Value],
) -> Result<ScenarioDocument> {
    let mut seen = BTreeSet::new();
    let mut cases = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let case = parse_scenario_case(item, index)?;
        ensure!(
            seen.insert(case.name.clone()),
            "duplicate scenario case name: {}",
            case.name
        );
        cases.push(case);
    }
    Ok(ScenarioDocument {
        schema_version: SCENARIO_SCHEMA_VERSION,
        name,
        cwd,
        timeout,
        cases,
    })
}

/// Parse a scenario document from an already-decoded JSON value.
pub fn parse_scenarios(value: &Value) -> Result<ScenarioDocument> {
    match value {
        Value::Array(items) => parse_scenario_document(None, None, None, items),
        Value::Object(object) => {
            for key in object.keys() {
                ensure!(
                    matches!(
                        key.as_str(),
                        "schema_version" | "name" | "cwd" | "timeout" | "cases"
                    ),
                    "unknown scenario document field: {key}"
                );
            }
            if let Some(schema) = object.get("schema_version") {
                ensure!(
                    schema.as_u64() == Some(SCENARIO_SCHEMA_VERSION as u64),
                    "scenario schema_version must be {SCENARIO_SCHEMA_VERSION}"
                );
            }
            let name = optional_nonempty_string(object, "name", "scenario document field name")?;
            let cwd = optional_nonempty_string(object, "cwd", "scenario document field cwd")?;
            let timeout = match object.get("timeout") {
                None => None,
                Some(value) => Some(parse_timeout(value, "scenario document timeout")?),
            };
            let cases = object
                .get("cases")
                .context("scenario document is missing cases")?;
            let items = cases
                .as_array()
                .context("scenario document field cases must be an array")?;
            parse_scenario_document(name, cwd, timeout, items)
        }
        _ => bail!(
            "scenario document must be a JSON array of cases or an object with a cases array"
        ),
    }
}

/// Parse a scenario document from JSON text.
pub fn parse_scenarios_str(text: &str) -> Result<ScenarioDocument> {
    let value: Value = serde_json::from_str(text).context("scenario document is not valid JSON")?;
    parse_scenarios(&value)
}

/// Load and validate a scenario JSON file.
pub fn load_scenarios_file(path: &Path) -> Result<ScenarioDocument> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("Cannot read scenario file {}", path.display()))?;
    parse_scenarios_str(&text).with_context(|| format!("Invalid scenario file {}", path.display()))
}

/// Observed result of one scenario case execution.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioObservation {
    pub status: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    pub duration_seconds: f64,
}

/// Execute one scenario case through `verification::run_command` with bounded output capture.
pub fn run_scenario_case(
    case: &ScenarioCase,
    default_cwd: Option<&str>,
    default_timeout: Option<f64>,
    base_dir: &Path,
) -> Result<ScenarioObservation> {
    ensure!(
        !case.argv.is_empty() && !case.argv[0].is_empty(),
        "scenario case {}: argv must not be empty",
        case.name
    );
    let timeout = case
        .timeout
        .or(default_timeout)
        .unwrap_or(DEFAULT_SCENARIO_TIMEOUT);
    validate_timeout(timeout, &format!("scenario case {} timeout", case.name))?;
    let cwd = match case.cwd.as_deref().or(default_cwd) {
        Some(path) if Path::new(path).is_absolute() => PathBuf::from(path),
        Some(path) => base_dir.join(path),
        None => base_dir.to_path_buf(),
    };
    let mut options = RunOptions::new(&cwd);
    options.stdin = case
        .stdin
        .as_ref()
        .map(|text| text.as_bytes().to_vec());
    options.timeout = Duration::from_secs_f64(timeout);
    options.compare = Compare::Output;
    if let Some(allowlist) = &case.env_allowlist {
        options.env_allowlist = Some(allowlist.clone());
    }
    for (name, value) in &case.env {
        options.env.insert(name.clone(), value.clone());
    }
    let result = verification::run_command(&case.argv, &options);
    Ok(ScenarioObservation {
        status: result.status.as_str().to_owned(),
        exit_code: result.exit_code,
        stdout: result.stdout.text().into_owned(),
        stderr: result.stderr.text().into_owned(),
        stdout_sha256: result.stdout.sha256.clone(),
        stderr_sha256: result.stderr.sha256.clone(),
        duration_seconds: result.duration_seconds,
    })
}

/// Record observed outputs as `expected` blocks for every case in the document.
///
/// Case `expected` blocks are replaced; the returned document is itself a valid scenario file.
pub fn record_scenarios(document: &ScenarioDocument, base_dir: &Path) -> Result<ScenarioDocument> {
    let mut recorded = document.clone();
    recorded.schema_version = SCENARIO_SCHEMA_VERSION;
    for case in &mut recorded.cases {
        let observation = run_scenario_case(
            case,
            document.cwd.as_deref(),
            document.timeout,
            base_dir,
        )
        .with_context(|| format!("record scenario case {}", case.name))?;
        case.expected = Some(ScenarioExpectation::from_observation(&observation));
    }
    Ok(recorded)
}

/// Compare an observation against the expectation fields that are present.
pub fn compare_observation(
    expected: &ScenarioExpectation,
    observed: &ScenarioObservation,
) -> Vec<String> {
    let mut changed = Vec::new();
    if let Some(status) = &expected.status {
        if observed.status != *status {
            changed.push("status".to_owned());
        }
    }
    if let Some(exit_code) = expected.exit_code {
        if observed.exit_code != exit_code {
            changed.push("exit_code".to_owned());
        }
    }
    if let Some(stdout) = &expected.stdout {
        if observed.stdout != *stdout {
            changed.push("stdout".to_owned());
        }
    }
    if let Some(stderr) = &expected.stderr {
        if observed.stderr != *stderr {
            changed.push("stderr".to_owned());
        }
    }
    if let Some(stdout_sha256) = &expected.stdout_sha256 {
        if observed.stdout_sha256 != *stdout_sha256 {
            changed.push("stdout_sha256".to_owned());
        }
    }
    if let Some(stderr_sha256) = &expected.stderr_sha256 {
        if observed.stderr_sha256 != *stderr_sha256 {
            changed.push("stderr_sha256".to_owned());
        }
    }
    changed
}

/// Per-case scenario comparison report.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioCaseReport {
    pub name: String,
    pub passed: bool,
    pub status: String,
    pub expected: ScenarioExpectation,
    pub observed: ScenarioObservation,
    pub changed: Vec<String>,
}

/// Full scenario comparison report.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScenarioReport {
    pub schema_version: u32,
    pub operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub status: String,
    pub passed: bool,
    pub total: usize,
    pub passed_cases: usize,
    pub failed_cases: usize,
    pub cases: Vec<ScenarioCaseReport>,
}

/// Re-run every case of a recorded scenario document and compare against its `expected` block.
pub fn compare_scenarios(baseline: &ScenarioDocument, base_dir: &Path) -> Result<ScenarioReport> {
    let mut reports = Vec::with_capacity(baseline.cases.len());
    let mut passed_cases = 0usize;
    let mut failed_cases = 0usize;
    for case in &baseline.cases {
        let expected = case.expected.as_ref().with_context(|| {
            format!(
                "scenario case {} has no recorded expected output; record the scenario first",
                case.name
            )
        })?;
        let observed = run_scenario_case(
            case,
            baseline.cwd.as_deref(),
            baseline.timeout,
            base_dir,
        )
        .with_context(|| format!("run scenario case {}", case.name))?;
        let changed = compare_observation(expected, &observed);
        let passed = changed.is_empty();
        if passed {
            passed_cases += 1;
        } else {
            failed_cases += 1;
        }
        reports.push(ScenarioCaseReport {
            name: case.name.clone(),
            passed,
            status: if passed { "passed" } else { "regressed" }.to_owned(),
            expected: expected.clone(),
            observed,
            changed,
        });
    }
    let passed = failed_cases == 0;
    Ok(ScenarioReport {
        schema_version: SCENARIO_SCHEMA_VERSION,
        operation: "scenario_compare".to_owned(),
        name: baseline.name.clone(),
        status: if passed { "passed" } else { "regressed" }.to_owned(),
        passed,
        total: baseline.cases.len(),
        passed_cases,
        failed_cases,
        cases: reports,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // -- JUnit tests --------------------------------------------------------

    #[test]
    fn parses_and_summarizes_junit_xml_cases() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="suite &amp; one" tests="4" failures="1" errors="1" skipped="1" time="1.5">
    <!-- a comment -->
    <testcase classname="mod::tests" name="passes &lt;ok&gt;" time="0.25"/>
    <testcase classname='mod::tests' name='fails'>
      <failure message="expected 1 &amp; got 2">assertion &quot;detail&quot;</failure>
    </testcase>
    <testcase classname="mod::tests" name="errors" time="1">
      <error message="boom"><![CDATA[raw <stack> & stuff]]></error>
    </testcase>
    <testcase classname="mod::tests" name="skips" time="0.1">
      <skipped message="not applicable"/>
    </testcase>
  </testsuite>
</testsuites>"#;
        let cases = parse_junit_xml(xml).expect("parse junit xml");
        assert_eq!(cases.len(), 4);
        assert_eq!(cases[0].suite.as_deref(), Some("suite & one"));
        assert_eq!(cases[0].classname, "mod::tests");
        assert_eq!(cases[0].name, "passes <ok>");
        assert_eq!(cases[0].outcome, CaseOutcome::Passed);
        assert_eq!(cases[0].time_seconds, Some(0.25));
        assert_eq!(cases[0].key(), "mod::tests::passes <ok>");
        assert!(cases[0].passed());
        assert_eq!(cases[1].outcome, CaseOutcome::Failed);
        assert_eq!(cases[1].message.as_deref(), Some("expected 1 & got 2"));
        assert_eq!(cases[1].detail.as_deref(), Some("assertion \"detail\""));
        assert_eq!(cases[2].outcome, CaseOutcome::Error);
        assert_eq!(cases[2].message.as_deref(), Some("boom"));
        assert_eq!(cases[2].detail.as_deref(), Some("raw <stack> & stuff"));
        assert_eq!(cases[3].outcome, CaseOutcome::Skipped);
        assert_eq!(cases[3].message.as_deref(), Some("not applicable"));
        assert_eq!(cases[3].time_seconds, Some(0.1));

        let summary = summarize_junit_cases(&cases);
        assert_eq!(summary.total, 4);
        assert_eq!(summary.passed, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.errored, 1);
        assert_eq!(summary.skipped, 1);
        assert!((summary.duration_seconds - 1.35).abs() < 1e-9);
        assert_eq!(summary.cases.len(), 4);
        assert_eq!(summary.cases[0].status, "passed");
        assert!(summary.cases[0].passed);
        assert_eq!(summary.cases[1].status, "failed");
        assert!(!summary.cases[1].passed);
        assert_eq!(summary.cases[2].status, "error");
        assert!(!summary.cases[2].passed);
        assert_eq!(summary.cases[3].status, "skipped");
        assert!(!summary.cases[3].passed);
        assert_eq!(summary.cases[0].suite.as_deref(), Some("suite & one"));

        // Self-closing failure child and a bare testcase outside a suite.
        let bare = parse_junit_xml(
            r#"<testcase classname="c" name="n"><failure message="bad"/></testcase>"#,
        )
        .expect("parse bare testcase");
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].outcome, CaseOutcome::Failed);
        assert_eq!(bare[0].message.as_deref(), Some("bad"));
        assert_eq!(bare[0].suite, None);
        assert_eq!(bare[0].key(), "c::n");
    }

    #[test]
    fn junit_write_parse_roundtrip_and_escaping() {
        let mut passed = JUnitCase::new("mod::tests", "passes <&> \"quoted\"", CaseOutcome::Passed);
        passed.time_seconds = Some(0.25);
        let mut failed = JUnitCase::new("mod::tests", "fails & more", CaseOutcome::Failed);
        failed.time_seconds = Some(1.5);
        failed.message = Some("expected <1> & got \"2\"\nline2".to_owned());
        failed.detail = Some("stack\n  at <foo> & bar".to_owned());
        let mut errored = JUnitCase::new("", "errors", CaseOutcome::Error);
        errored.message = Some("boom".to_owned());
        let mut skipped = JUnitCase::new("mod::tests", "skips", CaseOutcome::Skipped);
        skipped.time_seconds = Some(0.0);
        skipped.message = Some("not applicable".to_owned());
        skipped.detail = Some("reason & detail".to_owned());
        let cases = vec![passed, failed, errored, skipped];

        let xml = write_junit_xml("suite <&> \"name\"", &cases);
        assert!(xml.starts_with("<?xml version=\"1.0\""));
        assert!(xml.contains("tests=\"4\""));
        assert!(xml.contains("failures=\"1\""));
        assert!(xml.contains("errors=\"1\""));
        assert!(xml.contains("skipped=\"1\""));
        let parsed = parse_junit_xml(&xml).expect("parse written junit xml");
        assert_eq!(parsed.len(), 4);
        for (original, roundtrip) in cases.iter().zip(parsed.iter()) {
            assert_eq!(roundtrip.suite.as_deref(), Some("suite <&> \"name\""));
            assert_eq!(roundtrip.classname, original.classname);
            assert_eq!(roundtrip.name, original.name);
            assert_eq!(roundtrip.outcome, original.outcome);
            assert_eq!(roundtrip.time_seconds, original.time_seconds);
            assert_eq!(roundtrip.message, original.message);
            assert_eq!(roundtrip.detail, original.detail);
        }
        let original_summary = summarize_junit_cases(&cases);
        let roundtrip_summary = summarize_junit_cases(&parsed);
        assert_eq!(roundtrip_summary.total, original_summary.total);
        assert_eq!(roundtrip_summary.passed, original_summary.passed);
        assert_eq!(roundtrip_summary.failed, original_summary.failed);
        assert_eq!(roundtrip_summary.errored, original_summary.errored);
        assert_eq!(roundtrip_summary.skipped, original_summary.skipped);
        assert!((roundtrip_summary.duration_seconds - original_summary.duration_seconds).abs() < 1e-9);
    }

    #[test]
    fn junit_compare_against_baseline_classifies_changes() {
        let baseline = vec![
            JUnitCase::new("s", "stable", CaseOutcome::Passed),
            JUnitCase::new("s", "breaks", CaseOutcome::Passed),
            JUnitCase::new("s", "fixed", CaseOutcome::Failed),
            JUnitCase::new("s", "removed", CaseOutcome::Passed),
            JUnitCase::new("s", "skip_breaks", CaseOutcome::Passed),
        ];
        let current = vec![
            JUnitCase::new("s", "stable", CaseOutcome::Passed),
            JUnitCase::new("s", "breaks", CaseOutcome::Failed),
            JUnitCase::new("s", "fixed", CaseOutcome::Passed),
            JUnitCase::new("s", "skip_breaks", CaseOutcome::Skipped),
            JUnitCase::new("s", "new_pass", CaseOutcome::Passed),
        ];
        let comparison = compare_junit_baseline(&baseline, &current);
        assert!(!comparison.passed);
        assert_eq!(comparison.baseline_total, 5);
        assert_eq!(comparison.current_total, 5);
        assert_eq!(comparison.unchanged, 1);
        let regressed_keys: Vec<&str> = comparison
            .regressed
            .iter()
            .map(|delta| delta.key.as_str())
            .collect();
        assert_eq!(regressed_keys, vec!["s::breaks", "s::skip_breaks"]);
        assert_eq!(comparison.regressed[0].baseline, Some(CaseOutcome::Passed));
        assert_eq!(comparison.regressed[0].current, Some(CaseOutcome::Failed));
        assert_eq!(comparison.regressed[0].change, CaseChange::Regressed);
        assert_eq!(comparison.fixed.len(), 1);
        assert_eq!(comparison.fixed[0].key, "s::fixed");
        assert_eq!(comparison.fixed[0].baseline, Some(CaseOutcome::Failed));
        assert_eq!(comparison.fixed[0].current, Some(CaseOutcome::Passed));
        assert_eq!(comparison.missing.len(), 1);
        assert_eq!(comparison.missing[0].key, "s::removed");
        assert_eq!(comparison.missing[0].current, None);
        assert_eq!(comparison.new_cases.len(), 1);
        assert_eq!(comparison.new_cases[0].key, "s::new_pass");
        assert_eq!(comparison.new_cases[0].baseline, None);
        assert_eq!(comparison.new_cases[0].change, CaseChange::New);

        // Identical outcomes pass; a new passing case is allowed, a new failing case is not.
        let same = compare_junit_baseline(&baseline, &baseline);
        assert!(same.passed);
        assert!(
            same.regressed.is_empty()
                && same.missing.is_empty()
                && same.fixed.is_empty()
                && same.new_cases.is_empty()
        );
        let mut with_new_pass = baseline.clone();
        with_new_pass.push(JUnitCase::new("s", "extra", CaseOutcome::Passed));
        let allowed = compare_junit_baseline(&baseline, &with_new_pass);
        assert!(allowed.passed);
        assert_eq!(allowed.new_cases.len(), 1);
        let mut with_new_fail = baseline.clone();
        with_new_fail.push(JUnitCase::new("s", "extra", CaseOutcome::Failed));
        assert!(!compare_junit_baseline(&baseline, &with_new_fail).passed);

        // Malformed XML and invalid attributes are rejected.
        assert!(parse_junit_xml("<testsuite><testcase").is_err());
        assert!(
            parse_junit_xml("<testsuite><testcase classname=\"x\"/></testsuite>").is_err()
        );
        assert!(
            parse_junit_xml("<testsuite><testcase name=\"a\" time=\"nope\"/></testsuite>").is_err()
        );
        assert!(parse_junit_xml("<testcase name=\"a\"><failure>oops</testcase>").is_err());
        assert!(parse_junit_xml("").expect("empty document parses").is_empty());
    }

    // -- Scenario tests -----------------------------------------------------

    fn echo_argv(text: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), format!("echo {text}")]
        } else {
            vec!["sh".to_owned(), "-c".to_owned(), format!("echo {text}")]
        }
    }

    fn exit_argv(code: i32) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), format!("exit {code}")]
        } else {
            vec!["sh".to_owned(), "-c".to_owned(), format!("exit {code}")]
        }
    }

    fn stdin_argv() -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), "findstr \".\"".to_owned()]
        } else {
            vec!["sh".to_owned(), "-c".to_owned(), "cat".to_owned()]
        }
    }

    #[test]
    fn scenario_record_and_compare_roundtrip() {
        let base = std::env::temp_dir();
        let stdin_command = stdin_argv();
        let stdin_args: Vec<String> = stdin_command[1..].to_vec();
        let document_value = json!({
            "schema_version": 1,
            "name": "record-roundtrip",
            "cases": [
                {"name": "echo", "argv": echo_argv("hello"), "timeout": 30},
                {"name": "exit-zero", "args": exit_argv(0), "expected": null},
                {
                    "name": "stdin-string",
                    "command": stdin_command[0],
                    "args": stdin_args,
                    "input": "alpha\nbeta\n"
                },
                {
                    "name": "stdin-json",
                    "command": stdin_command[0],
                    "args": stdin_args,
                    "input": {"beta": 2}
                },
                {"name": "env-case", "args": echo_argv("env"), "env": {"SCENARIO_FLAG": "1"}}
            ]
        });
        let document = parse_scenarios(&document_value).expect("parse scenario");
        assert_eq!(document.cases.len(), 5);
        assert_eq!(document.cases[0].argv, echo_argv("hello"));
        assert_eq!(document.cases[1].argv, exit_argv(0));
        assert_eq!(document.cases[2].argv, stdin_argv());
        assert_eq!(document.cases[2].stdin.as_deref(), Some("alpha\nbeta\n"));
        assert_eq!(document.cases[3].stdin.as_deref(), Some("{\"beta\":2}"));
        assert_eq!(
            document.cases[4].env.get("SCENARIO_FLAG").map(String::as_str),
            Some("1")
        );

        let recorded = record_scenarios(&document, &base).expect("record scenarios");
        assert_eq!(recorded.cases.len(), 5);
        for case in &recorded.cases {
            assert!(
                case.expected.is_some(),
                "case {} has expected output",
                case.name
            );
        }
        let first = recorded.cases[0].expected.as_ref().expect("echo expected");
        assert_eq!(first.status.as_deref(), Some("passed"));
        assert_eq!(first.exit_code, Some(Some(0)));
        assert!(first.stdout.as_deref().expect("stdout").contains("hello"));
        assert_eq!(first.stdout_sha256.as_deref().map(str::len), Some(64));
        let zero = recorded.cases[1].expected.as_ref().expect("exit expected");
        assert_eq!(zero.exit_code, Some(Some(0)));
        assert_eq!(zero.status.as_deref(), Some("passed"));

        // Recorded output serializes to a reloadable scenario document.
        let recorded_value = serde_json::to_value(&recorded).expect("serialize recorded");
        assert_eq!(recorded_value["schema_version"], json!(1));
        let reloaded = parse_scenarios(&recorded_value).expect("reload recorded scenario");
        assert_eq!(reloaded, recorded);

        let report = compare_scenarios(&reloaded, &base).expect("compare recorded scenario");
        assert!(report.passed);
        assert_eq!(report.operation, "scenario_compare");
        assert_eq!(report.status, "passed");
        assert_eq!(report.name.as_deref(), Some("record-roundtrip"));
        assert_eq!(report.total, 5);
        assert_eq!(report.passed_cases, 5);
        assert_eq!(report.failed_cases, 0);
        assert!(report.cases.iter().all(|case| case.changed.is_empty()));
        assert!(report.cases.iter().all(|case| case.passed));
    }

    #[test]
    fn scenario_compare_reports_regressions_and_validates_documents() {
        let base = std::env::temp_dir();
        let document_value = json!({
            "schema_version": 1,
            "name": "regress",
            "cases": [
                {
                    "name": "wrong-stdout",
                    "argv": echo_argv("actual"),
                    "expected": {
                        "stdout": "expected\n",
                        "stdout_sha256": "0".repeat(64),
                        "status": "passed",
                        "exit_code": 2
                    }
                },
                {
                    "name": "wrong-exit",
                    "argv": exit_argv(1),
                    "expected": {"exit_code": 0}
                },
                {
                    "name": "wrong-status",
                    "argv": exit_argv(0),
                    "expected": {"status": "timed_out"}
                }
            ]
        });
        let document = parse_scenarios(&document_value).expect("parse regress scenario");
        let report = compare_scenarios(&document, &base).expect("compare scenario");
        assert!(!report.passed);
        assert_eq!(report.status, "regressed");
        assert_eq!(report.total, 3);
        assert_eq!(report.passed_cases, 0);
        assert_eq!(report.failed_cases, 3);
        let wrong_stdout = &report.cases[0];
        assert_eq!(wrong_stdout.name, "wrong-stdout");
        assert!(!wrong_stdout.passed);
        assert_eq!(wrong_stdout.status, "regressed");
        assert_eq!(
            wrong_stdout.changed,
            vec!["exit_code", "stdout", "stdout_sha256"]
        );
        let wrong_exit = &report.cases[1];
        assert_eq!(wrong_exit.changed, vec!["exit_code"]);
        let wrong_status = &report.cases[2];
        assert_eq!(wrong_status.changed, vec!["status"]);
        let serialized = serde_json::to_value(&report).expect("serialize scenario report");
        assert_eq!(serialized["operation"], json!("scenario_compare"));
        assert_eq!(serialized["cases"][0]["changed"][0], json!("exit_code"));

        // A case without expected output cannot be compared.
        let missing = parse_scenarios(&json!([
            {"name": "no-expected", "argv": echo_argv("x")}
        ]))
        .expect("parse missing expected scenario");
        let error = compare_scenarios(&missing, &base).expect_err("missing expected must fail");
        assert!(
            error
                .to_string()
                .contains("no recorded expected output"),
            "unexpected error: {error}"
        );

        // Null exit_code means "expect no exit code" and round-trips as Some(None).
        let expectation =
            ScenarioExpectation::from_value(&json!({"exit_code": null})).expect("null exit code");
        assert_eq!(expectation.exit_code, Some(None));
        let serialized_expectation =
            serde_json::to_value(&expectation).expect("serialize expectation");
        assert!(serialized_expectation.get("exit_code").is_some());
        assert_eq!(serialized_expectation["exit_code"], Value::Null);

        // Document/case validation errors.
        let bad_documents = [
            json!({"schema_version": 2, "cases": []}),
            json!({"schema_version": 1}),
            json!({"schema_version": 1, "cases": [], "extra": true}),
            json!([{"name": "dup", "argv": ["a"]}, {"name": "dup", "argv": ["b"]}]),
            json!([{"name": "x", "argv": []}]),
            json!([{"name": "x", "argv": ["a"], "args": ["b"]}]),
            json!([{"name": "x", "argv": ["a"], "command": "a"}]),
            json!([{"name": "x", "argv": ["a"], "stdin": "a", "input": "b"}]),
            json!([{"name": "x", "argv": ["a"], "timeout": 0}]),
            json!([{"name": "x", "argv": ["a"], "timeout": 4000}]),
            json!([{"name": "x", "argv": ["a"], "bogus": 1}]),
            json!([{"name": "x", "argv": ["a"], "expected": {}}]),
            json!([{"name": "x", "argv": ["a"], "expected": {"bogus": 1}}]),
            json!([{"name": "x", "argv": ["a"], "expected": {"status": "weird"}}]),
            json!([{"name": "x", "argv": ["a"], "expected": {"stdout_sha256": "abc"}}]),
            json!([{"name": "x", "argv": ["a"], "expected": {"exit_code": "0"}}]),
            json!([{"name": "x", "argv": ["a"], "expected": {"stdout": 1}}]),
            json!([{"name": "x", "argv": ["a"], "env": {"K": 1}}]),
            json!([{"name": "x", "command": "", "args": []}]),
            json!([{"name": "x"}]),
            json!([{"argv": ["a"]}]),
            json!("not a document"),
        ];
        for bad in bad_documents {
            assert!(
                parse_scenarios(&bad).is_err(),
                "expected scenario validation error for {bad}"
            );
        }
        assert!(parse_scenarios_str("not json").is_err());
        assert!(parse_scenarios(&json!({"schema_version": 1, "cases": []})).is_ok());
    }

    #[test]
    fn scenario_case_honors_env_allowlist_and_validates_entries() {
        assert!(
            parse_scenarios(&json!([{"name": "bad", "argv": ["a"], "env_allowlist": [""]}]))
                .is_err()
        );
        assert!(
            parse_scenarios(
                &json!([{"name": "dup", "argv": ["a"], "env_allowlist": ["FOO", "FOO"]}])
            )
            .is_err()
        );
        assert!(
            parse_scenarios(&json!([{"name": "eq", "argv": ["a"], "env_allowlist": ["A=B"]}]))
                .is_err()
        );

        let base = std::env::temp_dir();
        let probe_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        if std::env::var_os(probe_var).is_none() {
            return;
        }
        let argv = if cfg!(windows) {
            vec![
                "cmd".to_owned(),
                "/C".to_owned(),
                format!(
                    "if defined {probe_var} (echo LEAK) else (echo CLEAN:%SCENARIO_OVERRIDE%)"
                ),
            ]
        } else {
            vec![
                "sh".to_owned(),
                "-c".to_owned(),
                format!(
                    "if [ -n \"${{{probe_var}:-}}\" ]; then echo LEAK; else echo \"CLEAN:$SCENARIO_OVERRIDE\"; fi"
                ),
            ]
        };
        let allowlist = if cfg!(windows) {
            json!(["PATH", "SystemRoot", "COMSPEC", "WINDIR"])
        } else {
            json!(["PATH"])
        };
        let document = parse_scenarios(&json!([{
            "name": "allowlist-check",
            "argv": argv,
            "env_allowlist": allowlist,
            "env": {"SCENARIO_OVERRIDE": "ok"}
        }]))
        .expect("parse allowlist scenario");
        assert!(document.cases[0].env_allowlist.is_some());
        let observed = run_scenario_case(&document.cases[0], None, None, &base)
            .expect("run allowlist scenario case");
        assert_eq!(observed.status, "passed");
        assert!(
            observed.stdout.contains("CLEAN:ok"),
            "unexpected stdout: {:?}",
            observed.stdout
        );
    }
}
