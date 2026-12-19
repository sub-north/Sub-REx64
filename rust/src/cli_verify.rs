//! Native CLI wiring for the `baseline` and `verify` commands.
//!
//! `baseline` runs validated check definitions through the library verification core
//! (twice per check so the document records stability) and writes a self-contained,
//! deterministic JSON baseline document. `verify` loads that document, re-runs each
//! recorded check (preferring definitions from an optional `--checks` file when they
//! match by name), and compares exit status/exit code and, for output checks, the
//! baseline stdout SHA-256.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use sub_nano_rust::verification::{
    self, CheckDefinition, Compare, RunOptions, RunResult, RunStatus, StabilityReport,
};

/// Locate a `--flag value` or `--flag=value` option value.
fn option_value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix(&prefix) {
            return Some(value.to_string());
        }
    }
    None
}

/// First positional argument, skipping flags and the values of known value-taking flags.
fn positional_value(args: &[String], value_flags: &[&str]) -> Option<String> {
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if arg.starts_with('-') {
            if !arg.contains('=') && value_flags.contains(&arg.as_str()) {
                skip = true;
            }
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn resolve_root(path: &str) -> Result<PathBuf> {
    let raw = fs::canonicalize(path).with_context(|| format!("Path not found: {path}"))?;
    let text = raw.to_string_lossy();
    Ok(PathBuf::from(
        text.strip_prefix(r"\\?\").unwrap_or(&text),
    ))
}

/// Parse a checks JSON document: either a bare array or an object with a `checks` array.
pub(crate) fn parse_checks_document(value: &Value) -> Result<Vec<CheckDefinition>> {
    let array = if value.is_array() {
        value
    } else if let Some(object) = value.as_object() {
        object
            .get("checks")
            .context("checks JSON must be an array or an object with a \"checks\" array")?
    } else {
        bail!("checks JSON must be an array or an object with a \"checks\" array");
    };
    verification::parse_checks(array).map_err(|err| anyhow!("{err}"))
}

fn read_text_input(path: &str, root: &Path) -> Result<(PathBuf, String)> {
    let direct = PathBuf::from(path);
    let candidate = if direct.is_absolute() || direct.exists() {
        direct
    } else {
        let inside_root = root.join(&direct);
        if inside_root.exists() {
            inside_root
        } else {
            direct
        }
    };
    let text = fs::read_to_string(&candidate)
        .with_context(|| format!("Cannot read {}", candidate.display()))?;
    Ok((candidate, text))
}

fn read_checks_file(path: &str, root: &Path) -> Result<Vec<CheckDefinition>> {
    let (candidate, text) = read_text_input(path, root)?;
    let raw: Value = serde_json::from_str(&text)
        .with_context(|| format!("Invalid JSON in {}", candidate.display()))?;
    parse_checks_document(&raw)
}

/// Stable child environment defaults: keep an inherited PYTHONHASHSEED, otherwise fix it
/// at `0` as the original verifier does for Python checks.
fn stable_run_options(root: &Path) -> RunOptions {
    let mut options = RunOptions::new(root.to_path_buf());
    if std::env::var_os("PYTHONHASHSEED").is_none() {
        options = options.with_env("PYTHONHASHSEED", "0");
    }
    options
}

fn run_is_complete(result: &RunResult) -> bool {
    !result.output_truncated
        && !result.descendants_held_output
        && !matches!(
            result.status,
            RunStatus::OutputIncomplete | RunStatus::OutputLimitExceeded
        )
}

fn timing_json(stability: &StabilityReport) -> Value {
    let mut runs_seconds = Vec::with_capacity(stability.runs.max(1));
    runs_seconds.push(stability.first.duration_seconds);
    for repeat in &stability.repeats {
        runs_seconds.push(repeat.duration_seconds);
    }
    let total = (runs_seconds.iter().sum::<f64>() * 10_000.0).round() / 10_000.0;
    json!({
        "runs_seconds": runs_seconds,
        "total_seconds": total,
    })
}

const BASELINE_POLICY_FIELDS: [&str; 18] = [
    "compare",
    "stdin",
    "timeout",
    "inputs",
    "role",
    "capabilities",
    "test_nodes",
    "adapts",
    "runtime",
    "env_allowlist",
    "env",
    "gpus",
    "network",
    "sandbox",
    "scenario",
    "assets",
    "caches",
    "dependencies",
];

fn baseline_record(check: &CheckDefinition, stability: &StabilityReport, timings: Value) -> Value {
    let first = &stability.first;
    let stdin = match &check.stdin {
        Some(text) => json!(text),
        None => Value::Null,
    };
    let complete = run_is_complete(first);
    let mut record = Map::new();
    record.insert("name".to_string(), json!(check.name));
    record.insert("argv".to_string(), json!(check.argv));
    record.insert("compare".to_string(), json!(check.compare.as_str()));
    record.insert("stdin".to_string(), stdin);
    record.insert("timeout".to_string(), json!(check.timeout));
    if let Value::Object(serialized) =
        serde_json::to_value(check).expect("CheckDefinition is JSON-serializable")
    {
        for field in [
            "inputs",
            "role",
            "capabilities",
            "test_nodes",
            "adapts",
            "runtime",
            "env_allowlist",
            "env",
            "gpus",
            "network",
            "sandbox",
            "scenario",
            "assets",
            "caches",
            "dependencies",
        ] {
            if let Some(value) = serialized.get(field) {
                let skip_default = (field == "role" && value == "original")
                    || (field == "capabilities"
                        && value.as_array().is_some_and(Vec::is_empty));
                if !skip_default {
                    record.insert(field.to_string(), value.clone());
                }
            }
        }
    }
    record.insert("exit_code".to_string(), json!(first.exit_code));
    record.insert("status".to_string(), json!(first.status.as_str()));
    record.insert("stdout_sha256".to_string(), json!(first.stdout_sha256()));
    record.insert("stderr_sha256".to_string(), json!(first.stderr_sha256()));
    record.insert(
        "duration_seconds".to_string(),
        json!(first.duration_seconds),
    );
    record.insert("timings".to_string(), timings);
    record.insert("stability".to_string(), stability.to_json());
    record.insert("complete".to_string(), json!(complete));
    Value::Object(record)
}

/// Run each validated check twice and build the baseline document.
pub(crate) fn baseline_document(root: &Path, checks: &[CheckDefinition]) -> Result<Value> {
    let options = stable_run_options(root);
    let mut records = Vec::with_capacity(checks.len());
    let mut all_complete = true;
    for check in checks {
        let report =
            verification::run_repeated(check, &options, 2).map_err(|err| anyhow!("{err}"))?;
        let complete = run_is_complete(&report.first);
        all_complete &= complete;
        let timings = timing_json(&report);
        records.push(baseline_record(check, &report, timings));
    }
    let mut document = Map::new();
    document.insert("schema_version".to_string(), json!(1));
    document.insert("operation".to_string(), json!("check_baseline"));
    document.insert("root".to_string(), json!(root.to_string_lossy()));
    document.insert("complete".to_string(), json!(all_complete));
    document.insert("checks".to_string(), Value::Array(records));
    Ok(Value::Object(document))
}

pub fn baseline_command(args: &[String]) -> Result<()> {
    let path = positional_value(args, &["--checks", "--output"]).unwrap_or_else(|| ".".into());
    let root = resolve_root(&path)?;
    let checks_path = option_value(args, "--checks").context("--checks is required")?;
    let checks = read_checks_file(&checks_path, &root)?;
    let document = baseline_document(&root, &checks)?;
    let text = serde_json::to_string_pretty(&document)?;
    if let Some(output) = option_value(args, "--output") {
        fs::write(&output, format!("{text}\n"))
            .with_context(|| format!("Cannot write {output}"))?;
    }
    println!("{text}");
    Ok(())
}

fn check_from_baseline_record(record: &Value) -> Result<CheckDefinition> {
    let object = record
        .as_object()
        .context("each baseline check must be an object")?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .context("baseline check is missing name")?;
    let argv = object
        .get("argv")
        .filter(|value| !value.is_null())
        .cloned()
        .with_context(|| {
            format!("baseline check {name} is missing argv; pass --checks with its definitions")
        })?;
    let mut definition = Map::new();
    definition.insert("name".to_string(), json!(name));
    definition.insert("argv".to_string(), argv);
    for field in BASELINE_POLICY_FIELDS {
        if let Some(value) = object.get(field).filter(|value| !value.is_null()) {
            definition.insert(field.to_string(), value.clone());
        }
    }
    CheckDefinition::from_value(&Value::Object(definition))
        .map_err(|err| anyhow!("baseline check {name}: {err}"))
}

fn compare_check_result(
    record: &Value,
    check: &CheckDefinition,
    current: &RunResult,
) -> Result<Value> {
    let baseline_status = record
        .get("status")
        .and_then(Value::as_str)
        .context("baseline check is missing status")?;
    let baseline_exit_value = record.get("exit_code").cloned().unwrap_or(Value::Null);
    let baseline_exit_code = if baseline_exit_value.is_null() {
        None
    } else {
        let code = baseline_exit_value
            .as_i64()
            .context("baseline check exit_code must be an integer or null")?;
        Some(i32::try_from(code).context("baseline check exit_code is out of range")?)
    };
    let baseline_stdout = record
        .get("stdout_sha256")
        .and_then(Value::as_str)
        .map(str::to_string);
    let baseline_stderr = record
        .get("stderr_sha256")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut changed: Vec<String> = Vec::new();
    if current.status.as_str() != baseline_status {
        changed.push("status".to_string());
    }
    if current.exit_code != baseline_exit_code {
        changed.push("exit_code".to_string());
    }
    if check.compare == Compare::Output && baseline_stdout.as_deref() != Some(current.stdout_sha256())
    {
        changed.push("stdout".to_string());
    }
    let passed = changed.is_empty();
    let status = if passed { "passed" } else { "regressed" };

    let mut entry = Map::new();
    entry.insert("name".to_string(), json!(check.name));
    entry.insert("compare".to_string(), json!(check.compare.as_str()));
    entry.insert("status".to_string(), json!(status));
    entry.insert("passed".to_string(), json!(passed));
    entry.insert(
        "baseline".to_string(),
        json!({
            "status": baseline_status,
            "exit_code": baseline_exit_code,
            "stdout_sha256": baseline_stdout,
            "stderr_sha256": baseline_stderr,
        }),
    );
    entry.insert(
        "current".to_string(),
        json!({
            "status": current.status.as_str(),
            "exit_code": current.exit_code,
            "stdout_sha256": current.stdout_sha256(),
            "stderr_sha256": current.stderr_sha256(),
            "duration_seconds": current.duration_seconds,
        }),
    );
    entry.insert("changed".to_string(), json!(changed));
    entry.insert(
        "duration_seconds".to_string(),
        json!(current.duration_seconds),
    );
    Ok(Value::Object(entry))
}

fn baseline_records(baseline: &Value) -> Result<&Vec<Value>> {
    let schema = baseline
        .get("schema_version")
        .and_then(Value::as_i64)
        .context("Baseline is missing schema_version")?;
    if schema != 1 {
        bail!("Unsupported baseline schema_version: {schema}");
    }
    let operation = baseline
        .get("operation")
        .and_then(Value::as_str)
        .context("Baseline is missing operation")?;
    if operation != "check_baseline" {
        bail!("Expected a check_baseline document, found operation: {operation}");
    }
    let checks = baseline
        .get("checks")
        .and_then(Value::as_array)
        .context("Baseline is missing checks")?;
    if checks.is_empty() {
        bail!("Baseline checks must be nonempty");
    }
    Ok(checks)
}

/// Re-run every baseline check in `root`, preferring supplied validated definitions by name,
/// and build the verify report.
pub(crate) fn verify_document(
    root: &Path,
    baseline: &Value,
    overrides: &[CheckDefinition],
) -> Result<Value> {
    let records = baseline_records(baseline)?;
    let override_map: HashMap<&str, &CheckDefinition> = overrides
        .iter()
        .map(|check| (check.name.as_str(), check))
        .collect();
    let options = stable_run_options(root);
    let mut entries = Vec::with_capacity(records.len());
    let mut all_passed = true;
    for record in records {
        let name = record
            .get("name")
            .and_then(Value::as_str)
            .context("baseline check is missing name")?;
        let check = match override_map.get(name) {
            Some(found) => (*found).clone(),
            None => check_from_baseline_record(record)?,
        };
        let current = verification::run_check(&check, &options);
        let entry = compare_check_result(record, &check, &current)?;
        if entry.get("status").and_then(Value::as_str) != Some("passed") {
            all_passed = false;
        }
        entries.push(entry);
    }
    let status = if all_passed { "passed" } else { "regressed" };
    let mut document = Map::new();
    document.insert("schema_version".to_string(), json!(1));
    document.insert("operation".to_string(), json!("check_verify"));
    document.insert("root".to_string(), json!(root.to_string_lossy()));
    document.insert("status".to_string(), json!(status));
    document.insert("complete".to_string(), json!(true));
    document.insert("checks".to_string(), Value::Array(entries));
    Ok(Value::Object(document))
}

pub fn verify_command(args: &[String]) -> Result<()> {
    let path = positional_value(args, &["--baseline", "--checks"]).unwrap_or_else(|| ".".into());
    let root = resolve_root(&path)?;
    let baseline_path = option_value(args, "--baseline").context("--baseline is required")?;
    let (baseline_file, baseline_text) = read_text_input(&baseline_path, &root)?;
    let baseline: Value = serde_json::from_str(&baseline_text)
        .with_context(|| format!("Invalid JSON in {}", baseline_file.display()))?;
    let overrides = match option_value(args, "--checks") {
        Some(checks_path) => read_checks_file(&checks_path, &root)?,
        None => Vec::new(),
    };
    let document = verify_document(&root, &baseline, &overrides)?;
    let text = serde_json::to_string_pretty(&document)?;
    println!("{text}");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    if document.get("status").and_then(Value::as_str) == Some("regressed") {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "subnano-cli-verify-{label}-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("create temp test directory");
        directory
    }

    fn shell_argv(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_string(), "/C".to_string(), script.to_string()]
        } else {
            vec!["sh".to_string(), "-c".to_string(), script.to_string()]
        }
    }

    fn check_value(name: &str, script: &str, compare: &str) -> Value {
        json!({
            "name": name,
            "argv": shell_argv(script),
            "compare": compare,
            "timeout": 30,
        })
    }

    #[test]
    fn parse_checks_document_accepts_array_and_object() {
        let array = json!([check_value("echo", "echo hello", "output")]);
        let from_array = parse_checks_document(&array).expect("array checks parse");
        assert_eq!(from_array.len(), 1);
        assert_eq!(from_array[0].name, "echo");
        assert_eq!(from_array[0].compare, Compare::Output);

        let wrapped = json!({"schema_version": 1, "checks": [check_value("echo", "echo hello", "output")]});
        let from_object = parse_checks_document(&wrapped).expect("object checks parse");
        assert_eq!(from_object.len(), 1);
        assert_eq!(from_object[0].name, "echo");

        assert!(parse_checks_document(&json!([])).is_err());
        assert!(parse_checks_document(&json!({"other": []})).is_err());
    }

    #[test]
    fn baseline_and_verify_roundtrip_passes() {
        let root = temp_dir("roundtrip");
        let checks = parse_checks_document(&json!([
            check_value("echo", "echo hello", "output"),
            check_value("exit-zero", "exit 0", "exit"),
        ]))
        .expect("checks parse");
        let baseline = baseline_document(&root, &checks).expect("baseline");
        assert_eq!(baseline["schema_version"], json!(1));
        assert_eq!(baseline["operation"], json!("check_baseline"));
        assert_eq!(baseline["complete"], json!(true));
        assert_eq!(
            baseline["root"],
            json!(root.to_string_lossy().as_ref().to_string())
        );
        let records = baseline["checks"].as_array().expect("checks array");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["name"], json!("echo"));
        assert_eq!(records[0]["compare"], json!("output"));
        assert_eq!(records[0]["stdin"], Value::Null);
        assert_eq!(records[0]["timeout"], json!(30.0));
        assert_eq!(records[0]["status"], json!("passed"));
        assert_eq!(records[0]["exit_code"], json!(0));
        assert_eq!(records[0]["complete"], json!(true));
        assert_eq!(records[0]["stability"]["runs"], json!(2));
        assert_eq!(records[0]["stability"]["exit_stable"], json!(true));
        assert_eq!(records[0]["stability"]["output_stable"], json!(true));
        assert!(records[0]["stdout_sha256"].as_str().unwrap().len() == 64);
        assert!(records[0]["argv"].is_array());
        assert!(records[0]["timings"]["runs_seconds"].is_array());

        // Round-trip through serialized JSON and verify using only the baseline records.
        let serialized = serde_json::to_string(&baseline).expect("serialize baseline");
        let parsed: Value = serde_json::from_str(&serialized).expect("parse baseline");
        let report = verify_document(&root, &parsed, &[]).expect("verify");
        assert_eq!(report["operation"], json!("check_verify"));
        assert_eq!(report["status"], json!("passed"));
        let entries = report["checks"].as_array().expect("verify checks");
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry["status"] == json!("passed")));
    }

    #[test]
    fn verify_reports_regressed_output_and_exit() {
        let root = temp_dir("regress");
        let baseline_echo = baseline_document(
            &root,
            &parse_checks_document(&json!([check_value("echo", "echo hello", "output")]))
                .expect("checks parse"),
        )
        .expect("baseline echo");
        let changed_echo = parse_checks_document(&json!([check_value(
            "echo",
            "echo goodbye",
            "output"
        )]))
        .expect("override parse");
        let report = verify_document(&root, &baseline_echo, &changed_echo).expect("verify echo");
        assert_eq!(report["status"], json!("regressed"));
        let entry = &report["checks"][0];
        assert_eq!(entry["status"], json!("regressed"));
        assert_eq!(entry["passed"], json!(false));
        assert_eq!(entry["changed"], json!(["stdout"]));

        let baseline_exit = baseline_document(
            &root,
            &parse_checks_document(&json!([check_value("exit", "exit 0", "exit")]))
                .expect("checks parse"),
        )
        .expect("baseline exit");
        let changed_exit = parse_checks_document(&json!([check_value("exit", "exit 1", "exit")]))
            .expect("override parse");
        let report = verify_document(&root, &baseline_exit, &changed_exit).expect("verify exit");
        assert_eq!(report["status"], json!("regressed"));
        let entry = &report["checks"][0];
        assert_eq!(entry["status"], json!("regressed"));
        assert!(
            entry["changed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "exit_code")
        );
    }

    #[test]
    fn verify_uses_supplied_checks_definition() {
        let root = temp_dir("override");
        let baseline = baseline_document(
            &root,
            &parse_checks_document(&json!([check_value("echo", "echo hello", "output")]))
                .expect("checks parse"),
        )
        .expect("baseline");
        let same = parse_checks_document(&json!([check_value("echo", "echo hello", "output")]))
            .expect("override parse");
        let report = verify_document(&root, &baseline, &same).expect("verify");
        assert_eq!(report["status"], json!("passed"));
    }

    #[test]
    fn verify_rejects_invalid_document() {
        let root = temp_dir("invalid");
        let error = verify_document(&root, &json!({"schema_version": 2}), &[])
            .expect_err("wrong schema must fail");
        assert!(error.to_string().contains("Unsupported baseline"));
        let wrong_operation = json!({
            "schema_version": 1,
            "operation": "something_else",
            "checks": [check_value("echo", "echo hello", "output")],
        });
        let error = verify_document(&root, &wrong_operation, &[])
            .expect_err("wrong operation must fail");
        assert!(error.to_string().contains("check_baseline"));
    }

    #[test]
    fn baseline_record_and_check_roundtrip_preserves_all_policy_fields() {
        let root = temp_dir("policy-roundtrip");
        let assets_dir = root.join("assets");
        let caches_dir = root.join("caches");
        let deps_dir = root.join("deps");
        fs::create_dir_all(&assets_dir).expect("assets dir");
        fs::create_dir_all(&caches_dir).expect("caches dir");
        fs::create_dir_all(&deps_dir).expect("deps dir");

        let full_check = CheckDefinition::from_value(&json!({
            "name": "full-policy",
            "argv": ["python", "tests/scenario_demo.py"],
            "compare": "output",
            "stdin": "hello\n",
            "timeout": 45.0,
            "inputs": ["src/app.py"],
            "role": "adapted",
            "capabilities": ["core"],
            "test_nodes": ["tests/scenario_demo.py::test_ok"],
            "adapts": "orig-check",
            "runtime": {
                "python": true,
                "modules": ["pkg"],
                "allowed_roots": ["src"],
                "forbid_native_modules": ["pkg.native"]
            },
            "env_allowlist": ["PATH", "LANG"],
            "env": {"FOO": "bar"},
            "gpus": 2,
            "network": false,
            "sandbox": "none",
            "scenario": true,
            "assets": [assets_dir.to_string_lossy()],
            "caches": [caches_dir.to_string_lossy()],
            "dependencies": [
                {"path": "web/node_modules", "directory": deps_dir.to_string_lossy()}
            ]
        }))
        .expect("valid full policy check");

        let make_run = || RunResult {
            status: RunStatus::Passed,
            exit_code: Some(0),
            duration_seconds: 0.01,
            output_truncated: false,
            descendants_held_output: false,
            stdout: verification::StreamCapture::new(b"ok\n".to_vec()),
            stderr: verification::StreamCapture::new(Vec::new()),
            error: None,
            enforcement_notices: Vec::new(),
        };
        let stability = StabilityReport {
            runs: 1,
            exit_stable: true,
            output_stable: true,
            first: make_run(),
            repeat: make_run(),
            repeats: Vec::new(),
        };
        let record = baseline_record(&full_check, &stability, json!({"runs_seconds": [0.01], "total_seconds": 0.01}));
        let restored = check_from_baseline_record(&record).expect("roundtrip restore");
        assert_eq!(restored, full_check);

        // Ensure every single policy field is present on the serialized baseline record.
        for field in [
            "inputs",
            "role",
            "capabilities",
            "test_nodes",
            "adapts",
            "runtime",
            "env_allowlist",
            "env",
            "gpus",
            "network",
            "sandbox",
            "scenario",
            "assets",
            "caches",
            "dependencies",
        ] {
            assert!(
                record.get(field).is_some(),
                "baseline record dropped policy field `{field}`"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}
