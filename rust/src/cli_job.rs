//! Native CLI wiring for the job runtime (`job-init`, `job-state`, `job-step`, `job-run`,
//! `job-journal`, `job-artifact`, `job-set-checks`, `job-candidate`) and the live review
//! controller (`review-init`, `review-status`, `review-submit`, `review-step`, `review-run`,
//! `review-cancel`, `review-hold`, `review-resume`, `review-cleanup`, `review-events`).
//!
//! These commands mirror the original Nanolize job concepts with the native Rust
//! `job_runtime` and `live_runtime` cores: a job directory holding `config.json`, `state.json`,
//! `operations.jsonl`, `artifacts/`, `worktree/`, and `original-worktree/`; a review directory
//! holding `review.json`, `state.json`, `events.jsonl`, and `jobs/<job_id>/`.
//!
//! Commands (all print one JSON object to stdout; `--json` is accepted on every command and is
//! the default output mode):
//! - `job-init <job-dir> [--job-id ID] [--name NAME] [--root DIR] [--base-commit SHA]
//!   [--branch NAME] [--strategy NAME] [--max-attempts N] [--checks CHECKS.json] [--repeat N]
//!   [--json]` — create the native job store (config, state, worktree directories) and record
//!   the first journal session. With `--checks`, the validated check definitions are persisted
//!   in `config.json` and executed for real during the verifying stage by `job-step`/`job-run`.
//! - `job-state <job-dir> [--json]` — print config, state, workspace paths/branches, directory
//!   status, and terminal flag.
//! - `job-step <job-dir> [--json]` — advance one deterministic `JobRunner::step` and print the
//!   step report, updated state, and `blocker` (`null` when the step advanced).
//! - `job-run <job-dir> --steps N [--json]` — run between 1 and 1000 bounded steps, stopping at
//!   the first non-advancing step, and print the reports, updated state, and blocker.
//! - `job-journal <job-dir> [--json]` — print leniently read journal records and operations.
//! - `job-artifact <job-dir> --put <kind> --file <path> | --get <artifact-id> [--sha256 DIGEST]
//!   [--json]` — put a JSON artifact through `JobStore::put_artifact` (SHA-256 recorded in the
//!   journal) or get it back through `JobStore::read_artifact`. `--get` verifies against the
//!   reference recorded in the journal, or against `--sha256` when supplied. Artifact puts and
//!   gets are appended to the operation journal.
//! - `job-set-checks <job-dir> --checks <checks.json> [--repeat N] [--json]` — attach or replace
//!   checks on an active job.
//! - `job-candidate <job-dir> --candidate <id> --commit <sha> [--json]` — record a candidate for
//!   the job so verification can begin.
//! - `review-init <review-dir> (--plan <plan.json> | --manifest <manifest.json>)
//!   [--retain PERCENT] [--checks <checks.json>] [--repeat N]
//!   [--runner-argv <json-array> | --runner-spec <spec.json>] [--runner-cwd REL]
//!   [--runner-timeout SECONDS] [--source-root DIR] [--json]` — create a review directory and
//!   persist its frozen manifest digest, checks and optional explicit-argv agent runner.
//! - `review-status <review-dir> [--json]` — print the review status snapshot (status, stage,
//!   completed stages, check counts, artifacts, actions, cleanup, review/job state).
//! - `review-submit <review-dir> --selection <file-or-inline-json> [--json]` — validate the
//!   schema-3 selection against the review manifest and create (or return) its job.
//! - `review-step <review-dir> [--steps N] [--json]` — advance up to N bounded steps.
//! - `review-run <review-dir> --steps N [--json]` — run `run_until_blocked(N)`.
//! - `review-cancel <review-dir> [--reason TEXT] [--json]`, `review-hold`, `review-resume`,
//!   `review-cleanup` — hold/resume/cancel/cleanup state transitions with structured refusals.
//! - `review-events <review-dir> [--json]` — print the append-only review event log.
//!
//! Limits: no Python process is invoked, no shell is used for checks or runner argv, and no
//! destructive Git operation is performed. Step/run transitions are persisted to `state.json`
//! and the review event log; check and agent executions are also journaled with artifacts.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use sub_nano_rust::job_runtime::{
    ArtifactRef, JobConfig, JobRunner, JobStore, JobWorkspaces, MAX_CHECK_REPEATS,
    OperationRecord, OperationStatus, REQUESTS_DIR, atomic_write_json, branch_for_job,
};
use sub_nano_rust::live_runtime::{
    AgentRunnerSpec, JobController, ReviewConfig, ReviewService, ReviewStepReport, Selection,
    manifest_sha256, review_config_path, review_events_path, review_state_path,
};
use sub_nano_rust::verification::{self, CheckDefinition};

const MAX_STEPS: usize = 1000;

const USAGE_JOB_INIT: &str = "sub-nano-rust job-init <job-dir> [--job-id ID] [--name NAME] [--root DIR] [--base-commit SHA] [--branch NAME] [--strategy NAME] [--max-attempts N] [--checks <checks.json>] [--repeat N] [--json]";
const USAGE_JOB_STATE: &str = "sub-nano-rust job-state <job-dir> [--json]";
const USAGE_JOB_STEP: &str = "sub-nano-rust job-step <job-dir> [--json]";
const USAGE_JOB_RUN: &str = "sub-nano-rust job-run <job-dir> --steps N [--json]";
const USAGE_JOB_JOURNAL: &str = "sub-nano-rust job-journal <job-dir> [--json]";
const USAGE_JOB_ARTIFACT: &str = "sub-nano-rust job-artifact <job-dir> --put <kind> --file <path> | --get <artifact-id> [--sha256 <digest>] [--json]";
const USAGE_JOB_SET_CHECKS: &str = "sub-nano-rust job-set-checks <job-dir> --checks <checks.json> [--repeat N] [--json]";
const USAGE_JOB_CANDIDATE: &str = "sub-nano-rust job-candidate <job-dir> --candidate <id> --commit <sha> [--json]";
const USAGE_REVIEW_INIT: &str = "sub-nano-rust review-init <review-dir> (--plan <plan.json> | --manifest <manifest.json>) [--retain PERCENT] [--checks <checks.json>] [--repeat N] [--runner-argv <json-array> | --runner-spec <spec.json>] [--runner-cwd REL] [--runner-timeout SECONDS] [--source-root DIR] [--json]";
const USAGE_REVIEW_STATUS: &str = "sub-nano-rust review-status <review-dir> [--json]";
const USAGE_REVIEW_SUBMIT: &str = "sub-nano-rust review-submit <review-dir> --selection <file-or-inline-json> [--json]";
const USAGE_REVIEW_STEP: &str = "sub-nano-rust review-step <review-dir> [--steps N] [--json]";
const USAGE_REVIEW_RUN: &str = "sub-nano-rust review-run <review-dir> --steps N [--json]";
const USAGE_REVIEW_EVENTS: &str = "sub-nano-rust review-events <review-dir> [--json]";
const USAGE_REVIEW_CANCEL: &str = "sub-nano-rust review-cancel <review-dir> [--reason TEXT] [--json]";
const USAGE_REVIEW_HOLD: &str = "sub-nano-rust review-hold <review-dir> [--reason TEXT] [--json]";
const USAGE_REVIEW_RESUME: &str = "sub-nano-rust review-resume <review-dir> [--json]";
const USAGE_REVIEW_CLEANUP: &str = "sub-nano-rust review-cleanup <review-dir> [--json]";

struct ParsedArgs {
    positionals: Vec<String>,
    values: BTreeMap<String, String>,
}

impl ParsedArgs {
    fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }
}

fn parse_args(
    command: &str,
    usage: &str,
    args: &[String],
    value_flags: &[&str],
    bool_flags: &[&str],
) -> Result<ParsedArgs> {
    let mut positionals = Vec::new();
    let mut values = BTreeMap::new();
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if let Some(body) = arg.strip_prefix("--") {
            let (name, inline) = match body.split_once('=') {
                Some((flag, value)) => (format!("--{flag}"), Some(value.to_owned())),
                None => (arg.clone(), None),
            };
            if bool_flags.contains(&name.as_str()) {
                ensure!(
                    inline.is_none(),
                    "{name} does not take a value\nusage: {usage}"
                );
                index += 1;
                continue;
            }
            if value_flags.contains(&name.as_str()) {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        args.get(index)
                            .cloned()
                            .with_context(|| format!("{name} requires a value\nusage: {usage}"))?
                    }
                };
                ensure!(
                    !values.contains_key(&name),
                    "duplicate option {name}\nusage: {usage}"
                );
                values.insert(name, value);
                index += 1;
                continue;
            }
            bail!("unknown option for {command}: {arg}\nusage: {usage}");
        }
        if arg.starts_with('-') && arg != "-" {
            bail!("unknown option for {command}: {arg}\nusage: {usage}");
        }
        positionals.push(arg.clone());
        index += 1;
    }
    Ok(ParsedArgs {
        positionals,
        values,
    })
}

fn single_job_dir_arg(parsed: &ParsedArgs, usage: &str) -> Result<String> {
    match parsed.positionals.as_slice() {
        [only] => Ok(only.clone()),
        [] => bail!("missing <job-dir>\nusage: {usage}"),
        _ => bail!(
            "unexpected extra argument: {}\nusage: {usage}",
            parsed.positionals[1]
        ),
    }
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn resolve_job_dir(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.trim().is_empty(),
        "job directory path must not be empty"
    );
    let raw = fs::canonicalize(path).with_context(|| format!("Job directory not found: {path}"))?;
    let clean = strip_verbatim(raw);
    ensure!(clean.is_dir(), "Job path is not a directory: {path}");
    Ok(clean)
}

fn resolve_init_job_dir(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.trim().is_empty(),
        "job directory path must not be empty"
    );
    let raw = PathBuf::from(path);
    if raw.exists() {
        let clean = strip_verbatim(
            fs::canonicalize(&raw)
                .with_context(|| format!("Cannot resolve job directory: {path}"))?,
        );
        ensure!(
            clean.is_dir(),
            "Job path exists and is not a directory: {path}"
        );
        Ok(clean)
    } else {
        let absolute = std::path::absolute(&raw)
            .with_context(|| format!("Cannot resolve job directory: {path}"))?;
        Ok(strip_verbatim(absolute))
    }
}

fn resolve_root(path: Option<&str>) -> Result<PathBuf> {
    match path {
        Some(path) => {
            ensure!(!path.trim().is_empty(), "--root must not be empty");
            let raw = PathBuf::from(path);
            if raw.exists() {
                let clean = strip_verbatim(
                    fs::canonicalize(&raw).with_context(|| format!("Cannot resolve root: {path}"))?,
                );
                ensure!(clean.is_dir(), "--root is not a directory: {path}");
                Ok(clean)
            } else {
                Ok(strip_verbatim(
                    std::path::absolute(&raw)
                        .with_context(|| format!("Cannot resolve root: {path}"))?,
                ))
            }
        }
        None => {
            let cwd = std::env::current_dir().context("cannot read current directory")?;
            Ok(strip_verbatim(cwd))
        }
    }
}

fn derive_job_id(job_dir: &Path) -> String {
    let raw = job_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mapped: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_matches('-');
    let id: String = trimmed.chars().take(64).collect();
    if id.is_empty() {
        "job".to_owned()
    } else {
        id
    }
}

fn parse_max_attempts(raw: Option<&str>) -> Result<Option<u32>> {
    match raw {
        None => Ok(None),
        Some(text) => {
            let value = text
                .parse::<u32>()
                .with_context(|| format!("invalid --max-attempts value: {text}"))?;
            ensure!(
                (1..=10_000).contains(&value),
                "--max-attempts must be between 1 and 10000"
            );
            Ok(Some(value))
        }
    }
}

fn validate_sha256(digest: &str) -> Result<()> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "--sha256 must be a lowercase 64-character hex digest"
    );
    Ok(())
}

fn read_checks_file(path: &str) -> Result<Vec<CheckDefinition>> {
    ensure!(!path.trim().is_empty(), "--checks path must not be empty");
    let file = PathBuf::from(path);
    let raw = fs::canonicalize(&file).with_context(|| format!("Checks file not found: {path}"))?;
    let clean = strip_verbatim(raw);
    ensure!(clean.is_file(), "Checks path is not a file: {path}");
    let text = fs::read_to_string(&clean)
        .with_context(|| format!("Cannot read checks file {path}"))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("Checks file must be JSON: {path}"))?;
    verification::parse_checks(&value)
        .map_err(|error| anyhow!("Invalid checks file {path}: {error}"))
}

fn parse_check_repeats(raw: Option<&str>) -> Result<Option<u32>> {
    match raw {
        None => Ok(None),
        Some(text) => {
            let value = text
                .parse::<u32>()
                .with_context(|| format!("invalid --repeat value: {text}"))?;
            ensure!(
                (1..=MAX_CHECK_REPEATS).contains(&value),
                "--repeat must be between 1 and {MAX_CHECK_REPEATS}"
            );
            Ok(Some(value))
        }
    }
}

fn resolve_existing_file(path: &str, flag: &str) -> Result<PathBuf> {
    ensure!(!path.trim().is_empty(), "{flag} path must not be empty");
    let raw = fs::canonicalize(path).with_context(|| format!("{flag} file not found: {path}"))?;
    let clean = strip_verbatim(raw);
    ensure!(clean.is_file(), "{flag} path is not a file: {path}");
    Ok(clean)
}

fn resolve_existing_dir(path: &str, label: &str) -> Result<PathBuf> {
    ensure!(
        !path.trim().is_empty(),
        "{label} directory path must not be empty"
    );
    let raw = fs::canonicalize(path)
        .with_context(|| format!("{label} directory not found: {path}"))?;
    let clean = strip_verbatim(raw);
    ensure!(clean.is_dir(), "{label} path is not a directory: {path}");
    Ok(clean)
}

fn parse_retain_percent(raw: Option<&str>, default: f64) -> Result<f64> {
    let Some(text) = raw else {
        return Ok(default);
    };
    let value = text
        .parse::<f64>()
        .with_context(|| format!("invalid --retain value: {text}"))?;
    ensure!(
        value.is_finite() && (0.0..=100.0).contains(&value),
        "retain_percent must be a finite number between 0 and 100"
    );
    ensure!(
        value > 0.0,
        "A rewrite source target must be greater than 0 percent"
    );
    Ok(value)
}

fn parse_runner_timeout(raw: Option<&str>) -> Result<Option<f64>> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let value = text
        .parse::<f64>()
        .with_context(|| format!("invalid --runner-timeout value: {text}"))?;
    ensure!(
        value.is_finite() && value > 0.0 && value <= 3600.0,
        "runner timeout_seconds must be greater than 0 and at most 3600 seconds"
    );
    Ok(Some(value))
}

fn parse_runner_argv_json(raw: &str) -> Result<Vec<String>> {
    let value: Value = serde_json::from_str(raw)
        .context("--runner-argv must be a JSON array of strings")?;
    let items = value
        .as_array()
        .context("--runner-argv must be a JSON array of strings")?;
    let mut argv = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .context("--runner-argv must be a JSON array of strings")?;
        argv.push(text.to_owned());
    }
    ensure!(
        !argv.is_empty() && !argv[0].trim().is_empty(),
        "runner argv must be a non-empty argv list with a non-empty executable"
    );
    Ok(argv)
}

fn kind_from_artifact_id(id: &str) -> String {
    match id.rsplit_once('-') {
        Some((kind, suffix))
            if !kind.is_empty()
                && !suffix.is_empty()
                && suffix.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            kind.to_owned()
        }
        _ => "artifact".to_owned(),
    }
}

fn job_paths(store: &JobStore, workspaces: &JobWorkspaces) -> Value {
    json!({
        "config": path_string(&store.config_path()),
        "state": path_string(&store.state_path()),
        "journal": path_string(&store.journal_path()),
        "artifacts": path_string(&store.artifacts_dir()),
        "requests": path_string(&store.dir().join(REQUESTS_DIR)),
        "candidate_worktree": path_string(&workspaces.candidate_worktree()),
        "original_worktree": path_string(&workspaces.original_worktree()),
    })
}

fn ensure_initialized(store: &JobStore, job_dir: &Path) -> Result<()> {
    ensure!(
        store.config_path().exists(),
        "not an initialized job directory (run job-init first): {}",
        job_dir.display()
    );
    Ok(())
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn job_init_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "job-init",
        USAGE_JOB_INIT,
        args,
        &[
            "--job-id",
            "--name",
            "--root",
            "--base-commit",
            "--branch",
            "--strategy",
            "--max-attempts",
            "--checks",
            "--repeat",
        ],
        &["--json"],
    )?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_INIT)?;
    let job_dir = resolve_init_job_dir(&job_dir_arg)?;
    let job_id = match parsed.value("--job-id") {
        Some(id) => {
            ensure!(!id.trim().is_empty(), "--job-id must not be empty");
            id.to_owned()
        }
        None => derive_job_id(&job_dir),
    };
    let root = resolve_root(parsed.value("--root"))?;
    let branch = match parsed.value("--branch") {
        Some(branch) => {
            ensure!(!branch.trim().is_empty(), "--branch must not be empty");
            branch.to_owned()
        }
        None => branch_for_job(&job_id)?,
    };
    let base_commit = parsed
        .value("--base-commit")
        .unwrap_or("")
        .trim()
        .to_owned();
    let strategy = match parsed.value("--strategy") {
        Some(strategy) => {
            let trimmed = strategy.trim();
            ensure!(!trimmed.is_empty(), "--strategy must not be empty");
            trimmed.to_owned()
        }
        None => "fixed".to_owned(),
    };
    let max_attempts = parse_max_attempts(parsed.value("--max-attempts"))?.unwrap_or(1);
    let checks = match parsed.value("--checks") {
        Some(path) => read_checks_file(path)?,
        None => Vec::new(),
    };
    let repeat = parse_check_repeats(parsed.value("--repeat"))?;
    ensure!(
        repeat.is_none() || !checks.is_empty(),
        "--repeat requires --checks"
    );
    let check_repeats = repeat.unwrap_or(1);
    let name = match parsed.value("--name") {
        Some(name) => {
            let trimmed = name.trim();
            ensure!(!trimmed.is_empty(), "--name must not be empty");
            Some(trimmed.to_owned())
        }
        None => None,
    };

    let store = JobStore::new(&job_dir);
    ensure!(
        !store.state_path().exists() && !store.config_path().exists(),
        "job is already initialized: {}",
        job_dir.display()
    );
    let mut config = JobConfig::new(job_id, &root, &job_dir, branch, base_commit);
    config.strategy = strategy;
    config.max_attempts = max_attempts;
    config.check_repeats = check_repeats;
    config.checks = checks;
    if let Some(name) = &name {
        config.extra.insert("name".to_owned(), json!(name));
    }
    config.validate()?;
    let runner = JobRunner::initialize(store.clone(), &config)?;
    let workspaces = runner.workspaces()?;
    workspaces.create_directories()?;
    let workspace_status = workspaces.status()?;
    let session = store.journal().begin_session("job-init")?;
    let paths = job_paths(&store, &workspaces);
    let state = runner.state().clone();
    let checks_configured = config.checks.len();
    let check_repeats = config.check_repeats;
    Ok(json!({
        "schema_version": 1,
        "operation": "job_init",
        "status": "initialized",
        "job_dir": path_string(&job_dir),
        "name": name,
        "config": config,
        "state": state,
        "workspaces": workspaces,
        "workspace_status": workspace_status,
        "paths": paths,
        "session": session,
        "checks_configured": checks_configured,
        "check_repeats": check_repeats,
    }))
}

fn job_state_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args("job-state", USAGE_JOB_STATE, args, &[], &["--json"])?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_STATE)?;
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    let config = store
        .read_config()
        .with_context(|| format!("not an initialized job directory: {}", job_dir.display()))?;
    let state = store
        .read_state()
        .with_context(|| format!("job state is missing or unreadable: {}", job_dir.display()))?;
    let workspaces = JobWorkspaces::from_config(&config)?;
    let workspace_status = workspaces.status()?;
    let terminal = state.is_terminal();
    let paths = job_paths(&store, &workspaces);
    Ok(json!({
        "schema_version": 1,
        "operation": "job_state",
        "job_dir": path_string(&job_dir),
        "config": config,
        "state": state,
        "workspaces": workspaces,
        "workspace_status": workspace_status,
        "paths": paths,
        "terminal": terminal,
    }))
}

fn job_step_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args("job-step", USAGE_JOB_STEP, args, &[], &["--json"])?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_STEP)?;
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    let mut runner = JobRunner::load(store)?;
    let report = runner.step()?;
    let advanced = report.advanced;
    let blocker = if advanced {
        Value::Null
    } else {
        json!({"action": report.action, "reason": report.message.clone()})
    };
    let state = runner.state().clone();
    let terminal = state.is_terminal();
    Ok(json!({
        "schema_version": 1,
        "operation": "job_step",
        "job_dir": path_string(&job_dir),
        "report": report,
        "state": state,
        "advanced": advanced,
        "blocker": blocker,
        "terminal": terminal,
    }))
}

fn job_run_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "job-run",
        USAGE_JOB_RUN,
        args,
        &["--steps"],
        &["--json"],
    )?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_RUN)?;
    let raw_steps = parsed
        .value("--steps")
        .with_context(|| format!("--steps is required\nusage: {USAGE_JOB_RUN}"))?;
    let steps = raw_steps
        .parse::<usize>()
        .with_context(|| format!("invalid --steps value: {raw_steps}"))?;
    ensure!(
        (1..=MAX_STEPS).contains(&steps),
        "--steps must be between 1 and {MAX_STEPS}"
    );
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    let mut runner = JobRunner::load(store)?;
    let reports = runner.run_steps(steps)?;
    let advanced_count = reports.iter().filter(|report| report.advanced).count();
    let blocker = match reports.last() {
        Some(report) if !report.advanced => {
            json!({"action": report.action, "reason": report.message.clone()})
        }
        _ => Value::Null,
    };
    let steps_executed = reports.len();
    let state = runner.state().clone();
    let terminal = state.is_terminal();
    Ok(json!({
        "schema_version": 1,
        "operation": "job_run",
        "job_dir": path_string(&job_dir),
        "requested_steps": steps,
        "steps_executed": steps_executed,
        "advanced_count": advanced_count,
        "reports": reports,
        "state": state,
        "blocker": blocker,
        "terminal": terminal,
    }))
}

fn job_journal_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args("job-journal", USAGE_JOB_JOURNAL, args, &[], &["--json"])?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_JOURNAL)?;
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    ensure_initialized(&store, &job_dir)?;
    let journal = store.journal();
    let records = journal.read()?;
    let operations: Vec<OperationRecord> = records
        .iter()
        .filter_map(|record| record.as_operation().cloned())
        .collect();
    let record_count = records.len();
    let operation_count = operations.len();
    Ok(json!({
        "schema_version": 1,
        "operation": "job_journal",
        "job_dir": path_string(&job_dir),
        "journal_path": path_string(&store.journal_path()),
        "record_count": record_count,
        "operation_count": operation_count,
        "records": records,
        "operations": operations,
    }))
}

fn job_artifact_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "job-artifact",
        USAGE_JOB_ARTIFACT,
        args,
        &["--put", "--get", "--file", "--sha256"],
        &["--json"],
    )?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_ARTIFACT)?;
    let put_kind = parsed.value("--put");
    let get_id = parsed.value("--get");
    ensure!(
        put_kind.is_some() || get_id.is_some(),
        "job-artifact requires --put <kind> or --get <artifact-id>\nusage: {USAGE_JOB_ARTIFACT}"
    );
    ensure!(
        !(put_kind.is_some() && get_id.is_some()),
        "use either --put <kind> or --get <artifact-id>, not both\nusage: {USAGE_JOB_ARTIFACT}"
    );
    if let Some(kind) = put_kind {
        ensure!(
            parsed.value("--sha256").is_none(),
            "--sha256 is only valid with --get"
        );
        let kind = kind.trim();
        ensure!(!kind.is_empty(), "--put kind must not be empty");
        let file = parsed
            .value("--file")
            .context("--file <path> is required with --put")?;
        ensure!(!file.trim().is_empty(), "--file must not be empty");
        let job_dir = resolve_job_dir(&job_dir_arg)?;
        let store = JobStore::new(&job_dir);
        ensure_initialized(&store, &job_dir)?;
        let text = fs::read_to_string(file)
            .with_context(|| format!("Cannot read artifact input {file}"))?;
        let value: Value = serde_json::from_str(&text)
            .with_context(|| format!("Artifact input must be JSON: {file}"))?;
        let reference = store.put_artifact(kind, &value)?;
        let artifact_path = store.artifact_path(&reference)?;
        let mut operation = OperationRecord::new(
            "job_artifact_put",
            "cli",
            json!({"kind": kind, "file": file}),
        );
        operation.status = OperationStatus::Ok;
        operation.artifacts.push(reference.clone());
        operation.result = Some(serde_json::to_value(&reference)?);
        let appended = store.journal().append_operation(operation)?;
        return Ok(json!({
            "schema_version": 1,
            "operation": "job_artifact",
            "action": "put",
            "job_dir": path_string(&job_dir),
            "artifact": reference,
            "path": path_string(&artifact_path),
            "journal_operation_id": appended.id,
        }));
    }

    let id = get_id.unwrap_or_default().to_owned();
    ensure!(!id.trim().is_empty(), "--get artifact id must not be empty");
    ensure!(
        parsed.value("--file").is_none(),
        "--file is only valid with --put"
    );
    let provided_sha = parsed.value("--sha256").map(|sha| sha.trim().to_owned());
    if let Some(sha) = &provided_sha {
        validate_sha256(sha)?;
    }
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    ensure_initialized(&store, &job_dir)?;
    let journal = store.journal();
    let operations = journal.operations()?;
    let recorded = operations
        .iter()
        .rev()
        .flat_map(|operation| operation.artifacts.iter())
        .find(|reference| reference.id == id)
        .cloned();
    let reference = match (provided_sha, recorded) {
        (Some(sha), Some(recorded)) => ArtifactRef { sha256: sha, ..recorded },
        (Some(sha), None) => ArtifactRef {
            id: id.clone(),
            kind: kind_from_artifact_id(&id),
            sha256: sha,
        },
        (None, Some(recorded)) => recorded,
        (None, None) => bail!(
            "artifact {id} has no recorded reference in the job journal; pass --sha256 <digest> to verify an unrecorded artifact"
        ),
    };
    let content = store.read_artifact(&reference)?;
    let mut operation =
        OperationRecord::new("job_artifact_get", "cli", json!({"artifact_id": id}));
    operation.status = OperationStatus::Ok;
    operation.artifacts.push(reference.clone());
    operation.result = Some(json!({"artifact": reference.clone(), "sha256_verified": true}));
    let appended = journal.append_operation(operation)?;
    Ok(json!({
        "schema_version": 1,
        "operation": "job_artifact",
        "action": "get",
        "job_dir": path_string(&job_dir),
        "artifact": reference,
        "sha256_verified": true,
        "journal_operation_id": appended.id,
        "content": content,
    }))
}

fn job_set_checks_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "job-set-checks",
        USAGE_JOB_SET_CHECKS,
        args,
        &["--checks", "--repeat"],
        &["--json"],
    )?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_SET_CHECKS)?;
    let checks_path = parsed
        .value("--checks")
        .with_context(|| format!("--checks is required\nusage: {USAGE_JOB_SET_CHECKS}"))?;
    let checks = read_checks_file(checks_path)?;
    let repeat = parse_check_repeats(parsed.value("--repeat"))?;
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    ensure_initialized(&store, &job_dir)?;
    let mut runner = JobRunner::load(store.clone())?;
    runner.set_checks(checks.clone(), repeat)?;
    let repeats = runner.config().check_repeats;
    let names: Vec<String> = checks.iter().map(|check| check.name.clone()).collect();
    let mut operation = OperationRecord::new(
        "job_set_checks",
        "cli",
        json!({"checks": &names, "repeats": repeats}),
    );
    operation.status = OperationStatus::Ok;
    operation.result = Some(json!({
        "checks": &names,
        "count": names.len(),
        "repeats": repeats,
    }));
    let appended = store.journal().append_operation(operation)?;
    Ok(json!({
        "schema_version": 1,
        "operation": "job_set_checks",
        "job_dir": path_string(&job_dir),
        "checks": &names,
        "count": names.len(),
        "check_repeats": repeats,
        "config": runner.config(),
        "state": runner.state(),
        "journal_operation_id": appended.id,
    }))
}

fn job_candidate_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "job-candidate",
        USAGE_JOB_CANDIDATE,
        args,
        &["--candidate", "--commit"],
        &["--json"],
    )?;
    let job_dir_arg = single_job_dir_arg(&parsed, USAGE_JOB_CANDIDATE)?;
    let candidate = parsed
        .value("--candidate")
        .with_context(|| format!("--candidate is required\nusage: {USAGE_JOB_CANDIDATE}"))?
        .trim()
        .to_owned();
    let commit = parsed
        .value("--commit")
        .with_context(|| format!("--commit is required\nusage: {USAGE_JOB_CANDIDATE}"))?
        .trim()
        .to_owned();
    ensure!(!candidate.is_empty(), "--candidate must not be empty");
    ensure!(!commit.is_empty(), "--commit must not be empty");
    let job_dir = resolve_job_dir(&job_dir_arg)?;
    let store = JobStore::new(&job_dir);
    ensure_initialized(&store, &job_dir)?;
    let mut runner = JobRunner::load(store.clone())?;
    runner.record_candidate(&candidate, &commit)?;
    let mut operation = OperationRecord::new(
        "job_record_candidate",
        "cli",
        json!({"candidate": candidate, "commit": commit}),
    );
    operation.status = OperationStatus::Ok;
    operation.result = Some(json!({"candidate": candidate, "commit": commit}));
    let appended = store.journal().append_operation(operation)?;
    Ok(json!({
        "schema_version": 1,
        "operation": "job_candidate",
        "job_dir": path_string(&job_dir),
        "candidate": candidate,
        "commit": commit,
        "config": runner.config(),
        "state": runner.state(),
        "journal_operation_id": appended.id,
    }))
}

fn review_init_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "review-init",
        USAGE_REVIEW_INIT,
        args,
        &[
            "--plan",
            "--manifest",
            "--retain",
            "--checks",
            "--repeat",
            "--runner-argv",
            "--runner-cwd",
            "--runner-timeout",
            "--runner-spec",
            "--source-root",
        ],
        &["--json"],
    )?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_INIT)?;
    let review_dir = resolve_init_job_dir(&dir_arg)?;
    ensure!(
        !review_config_path(&review_dir).exists() && !review_state_path(&review_dir).exists(),
        "review is already initialized: {}",
        review_dir.display()
    );
    let plan_arg = parsed.value("--plan");
    let manifest_arg = parsed.value("--manifest");
    ensure!(
        plan_arg.is_some() || manifest_arg.is_some(),
        "--plan <plan.json> or --manifest <manifest.json> is required\nusage: {USAGE_REVIEW_INIT}"
    );
    ensure!(
        !(plan_arg.is_some() && manifest_arg.is_some()),
        "use either --plan or --manifest, not both\nusage: {USAGE_REVIEW_INIT}"
    );
    let manifest_snapshot: Value;
    let digest: String;
    let mut plan_path_out = None;
    let mut manifest_path_out = None;
    if let Some(plan_raw) = plan_arg {
        let plan_path = resolve_existing_file(plan_raw, "--plan")?;
        let text = fs::read_to_string(&plan_path)
            .with_context(|| format!("Cannot read plan {}", plan_path.display()))?;
        let plan: Value = serde_json::from_str(&text)
            .with_context(|| format!("Plan file must be JSON: {}", plan_path.display()))?;
        let object = plan
            .as_object()
            .context("Plan file must be a JSON object")?;
        let manifest = object
            .get("manifest")
            .context("Plan file is missing manifest")?;
        ensure!(manifest.is_object(), "Plan manifest must be a JSON object");
        let computed = manifest_sha256(manifest);
        if let Some(value) = object.get("manifest_sha256") {
            let given = value
                .as_str()
                .context("Plan manifest_sha256 must be a string")?;
            ensure!(
                given.len() == 64
                    && given
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
                "Plan manifest_sha256 must be a lowercase 64-character SHA-256 digest"
            );
            ensure!(
                given == computed,
                "Plan manifest_sha256 does not match its manifest"
            );
            digest = given.to_owned();
        } else {
            digest = computed;
        }
        manifest_snapshot = manifest.clone();
        plan_path_out = Some(plan_path);
    } else {
        let manifest_path = resolve_existing_file(manifest_arg.unwrap_or_default(), "--manifest")?;
        let text = fs::read_to_string(&manifest_path)
            .with_context(|| format!("Cannot read manifest {}", manifest_path.display()))?;
        let manifest: Value = serde_json::from_str(&text)
            .with_context(|| format!("Manifest file must be JSON: {}", manifest_path.display()))?;
        ensure!(manifest.is_object(), "Manifest file must be a JSON object");
        digest = manifest_sha256(&manifest);
        manifest_snapshot = manifest;
        manifest_path_out = Some(manifest_path);
    }
    let retain = parse_retain_percent(parsed.value("--retain"), 50.0)?;
    let checks = match parsed.value("--checks") {
        Some(path) => read_checks_file(path)?,
        None => Vec::new(),
    };
    let repeat = parse_check_repeats(parsed.value("--repeat"))?;
    ensure!(
        repeat.is_none() || !checks.is_empty(),
        "--repeat requires --checks"
    );
    let check_repeats = repeat.unwrap_or(1);
    let runner_spec_arg = parsed.value("--runner-spec");
    let runner_argv_arg = parsed.value("--runner-argv");
    let runner_cwd_arg = parsed.value("--runner-cwd");
    let runner_timeout_arg = parsed.value("--runner-timeout");
    ensure!(
        !(runner_spec_arg.is_some() && runner_argv_arg.is_some()),
        "use either --runner-spec or --runner-argv, not both"
    );
    let runner = if let Some(spec_raw) = runner_spec_arg {
        ensure!(
            runner_cwd_arg.is_none() && runner_timeout_arg.is_none(),
            "--runner-cwd and --runner-timeout are only valid with --runner-argv"
        );
        let path = resolve_existing_file(spec_raw, "--runner-spec")?;
        let text = fs::read_to_string(&path)
            .with_context(|| format!("Cannot read runner spec {}", path.display()))?;
        let spec: AgentRunnerSpec = serde_json::from_str(&text)
            .with_context(|| format!("Invalid runner spec JSON: {}", path.display()))?;
        spec.validate()?;
        Some(spec)
    } else if let Some(argv_raw) = runner_argv_arg {
        let argv = parse_runner_argv_json(argv_raw)?;
        let mut spec = AgentRunnerSpec::new(argv);
        if let Some(cwd) = runner_cwd_arg {
            ensure!(!cwd.trim().is_empty(), "--runner-cwd must not be empty");
            spec.cwd = Some(cwd.to_owned());
        }
        if let Some(timeout) = parse_runner_timeout(runner_timeout_arg)? {
            spec.timeout_seconds = timeout;
        }
        spec.validate()?;
        Some(spec)
    } else {
        ensure!(
            runner_cwd_arg.is_none() && runner_timeout_arg.is_none(),
            "--runner-cwd and --runner-timeout require --runner-argv"
        );
        None
    };
    let source_root = match parsed.value("--source-root") {
        Some(path) => Some(resolve_existing_dir(path, "--source-root")?),
        None => None,
    };
    let mut config = ReviewConfig::new(&review_dir, digest);
    config.plan_path = plan_path_out;
    config.manifest_path = manifest_path_out;
    config.source_root = source_root;
    config.retain_percent = retain;
    config.checks = checks;
    config.check_repeats = check_repeats;
    config.runner = runner;
    config.validate()?;
    let service = ReviewService::init(&review_dir, config.clone())?;
    let manifest_file = review_dir.join("manifest.json");
    atomic_write_json(&manifest_file, &manifest_snapshot)?;
    let state = service.state()?;
    Ok(json!({
        "schema_version": 1,
        "operation": "review_init",
        "status": "initialized",
        "review_dir": path_string(&review_dir),
        "manifest_sha256": config.manifest_sha256,
        "checks_configured": config.checks.len(),
        "check_repeats": config.check_repeats,
        "runner_configured": config.runner.is_some(),
        "config": &config,
        "state": state,
        "paths": {
            "review_config": path_string(&review_config_path(&review_dir)),
            "review_state": path_string(&review_state_path(&review_dir)),
            "events": path_string(&review_events_path(&review_dir)),
            "jobs": path_string(&service.jobs_dir()),
            "manifest": path_string(&manifest_file),
        },
    }))
}

fn review_status_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args("review-status", USAGE_REVIEW_STATUS, args, &[], &["--json"])?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_STATUS)?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    ReviewService::open(&dir)?.status_snapshot()
}

fn load_selection_arg(raw: &str) -> Result<Selection> {
    ensure!(!raw.trim().is_empty(), "--selection must not be empty");
    let trimmed = raw.trim();
    let text = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        trimmed.to_owned()
    } else {
        let path = resolve_existing_file(trimmed, "--selection")?;
        fs::read_to_string(&path)
            .with_context(|| format!("Cannot read selection file {}", path.display()))?
    };
    let value: Value = serde_json::from_str(&text).context("Selection must be valid JSON")?;
    Selection::from_value(&value)
}

fn review_submit_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "review-submit",
        USAGE_REVIEW_SUBMIT,
        args,
        &["--selection"],
        &["--json"],
    )?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_SUBMIT)?;
    let selection_arg = parsed
        .value("--selection")
        .with_context(|| format!("--selection is required\nusage: {USAGE_REVIEW_SUBMIT}"))?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    let service = ReviewService::open(&dir)?;
    let selection = load_selection_arg(selection_arg)?;
    let controller = service.submit(&selection)?;
    let job_snapshot = controller.snapshot()?;
    let state = service.state()?;
    Ok(json!({
        "schema_version": 1,
        "operation": "review_submit",
        "status": "accepted",
        "review_dir": path_string(service.dir()),
        "job_id": controller.config().job_id,
        "job_dir": path_string(controller.job_dir()),
        "selection": &selection,
        "job": job_snapshot,
        "state": state,
    }))
}

fn parse_review_steps(raw: Option<&str>, required: bool, usage: &str) -> Result<usize> {
    let Some(text) = raw else {
        if required {
            bail!("--steps is required\nusage: {usage}");
        }
        return Ok(1);
    };
    let steps = text
        .parse::<usize>()
        .with_context(|| format!("invalid --steps value: {text}"))?;
    ensure!(
        (1..=MAX_STEPS).contains(&steps),
        "--steps must be between 1 and {MAX_STEPS}"
    );
    Ok(steps)
}

fn review_step_output(
    operation: &str,
    service: &ReviewService,
    controller: &JobController,
    requested_steps: usize,
    reports: Vec<ReviewStepReport>,
) -> Result<Value> {
    let steps_executed = reports.len();
    let advanced_count = reports.iter().filter(|report| report.advanced).count();
    let last = reports.last().cloned();
    let blocker = match &last {
        Some(report) => match &report.blocker {
            Some(blocker) => serde_json::to_value(blocker)?,
            None => Value::Null,
        },
        None => Value::Null,
    };
    let terminal = controller.is_terminal();
    let snapshot = controller.snapshot()?;
    let state = service.state()?;
    Ok(json!({
        "schema_version": 1,
        "operation": operation,
        "review_dir": path_string(service.dir()),
        "requested_steps": requested_steps,
        "steps_executed": steps_executed,
        "advanced_count": advanced_count,
        "reports": &reports,
        "report": last,
        "blocker": blocker,
        "terminal": terminal,
        "snapshot": snapshot,
        "state": state,
    }))
}

fn review_step_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "review-step",
        USAGE_REVIEW_STEP,
        args,
        &["--steps"],
        &["--json"],
    )?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_STEP)?;
    let steps = parse_review_steps(parsed.value("--steps"), false, USAGE_REVIEW_STEP)?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    let service = ReviewService::open(&dir)?;
    let mut controller = service.current_job()?;
    let mut reports = Vec::new();
    for _ in 0..steps {
        let report = controller.step()?;
        let advanced = report.advanced;
        let terminal = report.status_after.is_terminal();
        reports.push(report);
        if !advanced || terminal {
            break;
        }
    }
    review_step_output("review_step", &service, &controller, steps, reports)
}

fn review_run_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args(
        "review-run",
        USAGE_REVIEW_RUN,
        args,
        &["--steps"],
        &["--json"],
    )?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_RUN)?;
    let steps = parse_review_steps(parsed.value("--steps"), true, USAGE_REVIEW_RUN)?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    let service = ReviewService::open(&dir)?;
    let mut controller = service.current_job()?;
    let reports = controller.run_until_blocked(steps)?;
    review_step_output("review_run", &service, &controller, steps, reports)
}

fn review_control_value(
    args: &[String],
    operation: &str,
    usage: &str,
    action: &str,
) -> Result<Value> {
    let value_flags: &[&str] = match action {
        "cancel" | "hold" => &["--reason"],
        _ => &[],
    };
    let parsed = parse_args(operation, usage, args, value_flags, &["--json"])?;
    let dir_arg = single_job_dir_arg(&parsed, usage)?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    let service = ReviewService::open(&dir)?;
    let mut controller = service.current_job()?;
    match action {
        "cancel" => controller.cancel(parsed.value("--reason"))?,
        "hold" => controller.hold(parsed.value("--reason"))?,
        "resume" => controller.resume()?,
        "cleanup" => controller.cleanup()?,
        _ => bail!("unknown review control action: {action}"),
    }
    let mut snapshot = service.status_snapshot()?;
    snapshot["operation"] = json!(operation);
    snapshot["job_snapshot"] = controller.snapshot()?;
    Ok(snapshot)
}

fn review_cancel_value(args: &[String]) -> Result<Value> {
    review_control_value(args, "review_cancel", USAGE_REVIEW_CANCEL, "cancel")
}

fn review_hold_value(args: &[String]) -> Result<Value> {
    review_control_value(args, "review_hold", USAGE_REVIEW_HOLD, "hold")
}

fn review_resume_value(args: &[String]) -> Result<Value> {
    review_control_value(args, "review_resume", USAGE_REVIEW_RESUME, "resume")
}

fn review_cleanup_value(args: &[String]) -> Result<Value> {
    review_control_value(args, "review_cleanup", USAGE_REVIEW_CLEANUP, "cleanup")
}

fn review_events_value(args: &[String]) -> Result<Value> {
    let parsed = parse_args("review-events", USAGE_REVIEW_EVENTS, args, &[], &["--json"])?;
    let dir_arg = single_job_dir_arg(&parsed, USAGE_REVIEW_EVENTS)?;
    let dir = resolve_existing_dir(&dir_arg, "Review")?;
    let service = ReviewService::open(&dir)?;
    let events = service.events()?;
    let count = events.len();
    Ok(json!({
        "schema_version": 1,
        "operation": "review_events",
        "review_dir": path_string(service.dir()),
        "events_path": path_string(&review_events_path(service.dir())),
        "count": count,
        "events": events,
    }))
}

pub fn job_init(args: &[String]) -> Result<()> {
    print_json(&job_init_value(args)?)
}

pub fn job_state(args: &[String]) -> Result<()> {
    print_json(&job_state_value(args)?)
}

pub fn job_step(args: &[String]) -> Result<()> {
    print_json(&job_step_value(args)?)
}

pub fn job_run(args: &[String]) -> Result<()> {
    print_json(&job_run_value(args)?)
}

pub fn job_journal(args: &[String]) -> Result<()> {
    print_json(&job_journal_value(args)?)
}

pub fn job_artifact(args: &[String]) -> Result<()> {
    print_json(&job_artifact_value(args)?)
}

pub fn job_set_checks(args: &[String]) -> Result<()> {
    print_json(&job_set_checks_value(args)?)
}

pub fn job_candidate(args: &[String]) -> Result<()> {
    print_json(&job_candidate_value(args)?)
}

pub fn review_init(args: &[String]) -> Result<()> {
    print_json(&review_init_value(args)?)
}

pub fn review_status(args: &[String]) -> Result<()> {
    print_json(&review_status_value(args)?)
}

pub fn review_submit(args: &[String]) -> Result<()> {
    print_json(&review_submit_value(args)?)
}

pub fn review_step(args: &[String]) -> Result<()> {
    print_json(&review_step_value(args)?)
}

pub fn review_run(args: &[String]) -> Result<()> {
    print_json(&review_run_value(args)?)
}

pub fn review_cancel(args: &[String]) -> Result<()> {
    print_json(&review_cancel_value(args)?)
}

pub fn review_hold(args: &[String]) -> Result<()> {
    print_json(&review_hold_value(args)?)
}

pub fn review_resume(args: &[String]) -> Result<()> {
    print_json(&review_resume_value(args)?)
}

pub fn review_cleanup(args: &[String]) -> Result<()> {
    print_json(&review_cleanup_value(args)?)
}

pub fn review_events(args: &[String]) -> Result<()> {
    print_json(&review_events_value(args)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "subnano-cli-job-{label}-{}-{nanos}-{counter}",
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

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn init_state_artifact_journal_step_flow() {
        let temp = TempDir::new("flow");
        let job_dir = temp.path.join("job-demo");
        let job_dir_text = path_string(&job_dir);

        let initialized = job_init_value(&strings(&[&job_dir_text, "--name", "Demo Job"]))
            .expect("job-init");
        assert_eq!(initialized["operation"], json!("job_init"));
        assert_eq!(initialized["status"], json!("initialized"));
        assert_eq!(initialized["name"], json!("Demo Job"));
        assert_eq!(initialized["config"]["job_id"], json!("job-demo"));
        assert_eq!(initialized["config"]["branch"], json!("codex/nanolize-job-demo"));
        assert_eq!(initialized["config"]["extra"]["name"], json!("Demo Job"));
        assert_eq!(initialized["config"]["strategy"], json!("fixed"));
        assert_eq!(initialized["config"]["max_attempts"], json!(1));
        assert_eq!(initialized["state"]["phase"], json!("queued"));
        assert_eq!(initialized["state"]["stage"], json!("freeze"));
        assert_eq!(initialized["state"]["step_count"], json!(0));
        assert_eq!(initialized["workspace_status"]["job_dir_exists"], json!(true));
        assert_eq!(initialized["workspace_status"]["original_exists"], json!(true));
        assert_eq!(initialized["workspace_status"]["candidate_exists"], json!(true));
        assert_eq!(initialized["session"], json!(1));
        assert!(initialized["paths"]["config"]
            .as_str()
            .unwrap()
            .ends_with("config.json"));
        assert!(initialized["paths"]["state"]
            .as_str()
            .unwrap()
            .ends_with("state.json"));
        assert!(initialized["paths"]["journal"]
            .as_str()
            .unwrap()
            .ends_with("operations.jsonl"));
        assert!(initialized["paths"]["candidate_worktree"]
            .as_str()
            .unwrap()
            .ends_with("worktree"));
        assert!(initialized["paths"]["original_worktree"]
            .as_str()
            .unwrap()
            .ends_with("original-worktree"));
        assert!(store_file(&job_dir, "config.json").is_file());
        assert!(store_file(&job_dir, "state.json").is_file());
        assert!(store_file(&job_dir, "operations.jsonl").is_file());
        assert!(store_file(&job_dir, "worktree").is_dir());
        assert!(store_file(&job_dir, "original-worktree").is_dir());

        // Re-initializing an existing job is refused.
        let error = job_init_value(&strings(&[&job_dir_text])).expect_err("re-init rejected");
        assert!(error.to_string().contains("already initialized"));

        let state = job_state_value(&strings(&[&job_dir_text, "--json"])).expect("job-state");
        assert_eq!(state["operation"], json!("job_state"));
        assert_eq!(state["config"]["job_id"], json!("job-demo"));
        assert_eq!(state["state"]["phase"], json!("queued"));
        assert_eq!(state["state"]["job_id"], json!("job-demo"));
        assert_eq!(state["terminal"], json!(false));
        assert_eq!(state["workspaces"]["candidate_branch"], json!("codex/nanolize-job-demo"));
        assert_eq!(
            state["workspaces"]["original_branch"],
            json!("nanolize-original-job-demo")
        );
        assert_eq!(state["workspace_status"]["candidate_exists"], json!(true));

        // Artifact put and get.
        let payload_path = temp.path.join("payload.json");
        fs::write(&payload_path, r#"{"checks": 2, "passed": true}"#).expect("write payload");
        let payload_text = path_string(&payload_path);
        let put = job_artifact_value(&strings(&[
            &job_dir_text,
            "--put",
            "verification",
            "--file",
            &payload_text,
            "--json",
        ]))
        .expect("artifact put");
        assert_eq!(put["operation"], json!("job_artifact"));
        assert_eq!(put["action"], json!("put"));
        assert_eq!(put["artifact"]["id"], json!("verification-1"));
        assert_eq!(put["artifact"]["kind"], json!("verification"));
        let recorded_sha = put["artifact"]["sha256"].as_str().expect("sha").to_owned();
        assert_eq!(recorded_sha.len(), 64);
        assert_eq!(put["journal_operation_id"], json!("op-2"));
        let artifact_path = PathBuf::from(put["path"].as_str().expect("artifact path"));
        assert!(artifact_path.is_file());
        assert!(!fs::read(&artifact_path).expect("artifact bytes").is_empty());

        let got = job_artifact_value(&strings(&[&job_dir_text, "--get", "verification-1"]))
            .expect("artifact get");
        assert_eq!(got["action"], json!("get"));
        assert_eq!(got["sha256_verified"], json!(true));
        assert_eq!(got["artifact"]["id"], json!("verification-1"));
        assert_eq!(got["artifact"]["sha256"], json!(recorded_sha));
        assert_eq!(got["content"], json!({"checks": 2, "passed": true}));
        assert_eq!(got["journal_operation_id"], json!("op-3"));

        // Explicit --sha256 also verifies, and an unrecorded artifact id can be requested with it.
        let got_explicit = job_artifact_value(&strings(&[
            &job_dir_text,
            "--get",
            "verification-1",
            "--sha256",
            &recorded_sha,
        ]))
        .expect("artifact get with explicit sha");
        assert_eq!(got_explicit["sha256_verified"], json!(true));
        assert_eq!(got_explicit["journal_operation_id"], json!("op-4"));
        let unrecorded_copy = store_file(&job_dir, "artifacts").join("orphan-9.json");
        let orphan_bytes = fs::read(&artifact_path).expect("read artifact");
        fs::write(&unrecorded_copy, &orphan_bytes).expect("write orphan artifact");
        let orphan_sha = sub_nano_rust::job_runtime::sha256_hex(&orphan_bytes);
        let orphan = job_artifact_value(&strings(&[
            &job_dir_text,
            "--get",
            "orphan-9",
            "--sha256",
            &orphan_sha,
        ]))
        .expect("unrecorded artifact with sha");
        assert_eq!(orphan["content"], json!({"checks": 2, "passed": true}));
        assert_eq!(orphan["artifact"]["kind"], json!("orphan"));
        let unknown_error =
            job_artifact_value(&strings(&[&job_dir_text, "--get", "missing-1"]))
                .expect_err("unknown artifact without sha");
        assert!(unknown_error.to_string().contains("no recorded reference"));
        let bad_sha = job_artifact_value(&strings(&[
            &job_dir_text,
            "--get",
            "verification-1",
            "--sha256",
            "abc",
        ]))
        .expect_err("invalid sha");
        assert!(bad_sha.to_string().contains("lowercase 64-character"));

        // Journal contains the session, puts, and gets.
        let journal = job_journal_value(&strings(&[&job_dir_text, "--json"])).expect("journal");
        assert_eq!(journal["operation"], json!("job_journal"));
        assert_eq!(journal["records"][0]["kind"], json!("session"));
        assert_eq!(journal["records"][0]["session"], json!(1));
        assert_eq!(journal["operations"][0]["tool"], json!("job_artifact_put"));
        assert_eq!(journal["operations"][0]["id"], json!("op-2"));
        assert_eq!(
            journal["operations"][0]["artifacts"][0]["id"],
            json!("verification-1")
        );
        assert_eq!(journal["operations"][1]["tool"], json!("job_artifact_get"));
        assert_eq!(journal["operation_count"], json!(4));
        assert_eq!(journal["record_count"], json!(5));

        // Deterministic step loop: two advancing steps then a deterministic blocker.
        let step1 = job_step_value(&strings(&[&job_dir_text, "--json"])).expect("step 1");
        assert_eq!(step1["operation"], json!("job_step"));
        assert_eq!(step1["report"]["action"], json!("begin_freeze"));
        assert_eq!(step1["report"]["phase_before"], json!("queued"));
        assert_eq!(step1["report"]["phase_after"], json!("freezing"));
        assert_eq!(step1["advanced"], json!(true));
        assert_eq!(step1["blocker"], Value::Null);
        assert_eq!(step1["state"]["phase"], json!("freezing"));
        assert_eq!(step1["state"]["step_count"], json!(1));

        let step2 = job_step_value(&strings(&[&job_dir_text])).expect("step 2");
        assert_eq!(step2["report"]["action"], json!("finish_freeze"));
        assert_eq!(step2["report"]["phase_after"], json!("rewriting"));
        assert_eq!(step2["state"]["stage"], json!("rewrite"));
        assert_eq!(step2["state"]["step_count"], json!(2));
        assert_eq!(step2["advanced"], json!(true));

        let step3 = job_step_value(&strings(&[&job_dir_text])).expect("step 3");
        assert_eq!(step3["report"]["action"], json!("await_candidate"));
        assert_eq!(step3["advanced"], json!(false));
        assert_eq!(step3["blocker"]["action"], json!("await_candidate"));
        assert!(!step3["blocker"]["reason"].as_str().unwrap().is_empty());
        assert_eq!(step3["state"]["phase"], json!("rewriting"));
        assert_eq!(step3["state"]["step_count"], json!(2));
        assert_eq!(step3["terminal"], json!(false));

        // Bounded run stops at the blocker and persists nothing new.
        let run = job_run_value(&strings(&[&job_dir_text, "--steps", "5", "--json"]))
            .expect("job-run");
        assert_eq!(run["operation"], json!("job_run"));
        assert_eq!(run["requested_steps"], json!(5));
        assert_eq!(run["steps_executed"], json!(1));
        assert_eq!(run["advanced_count"], json!(0));
        assert_eq!(run["reports"].as_array().unwrap().len(), 1);
        assert_eq!(run["reports"][0]["action"], json!("await_candidate"));
        assert_eq!(run["blocker"]["action"], json!("await_candidate"));
        assert_eq!(run["state"]["step_count"], json!(2));

        let state_after = job_state_value(&strings(&[&job_dir_text])).expect("job-state after");
        assert_eq!(state_after["state"]["phase"], json!("rewriting"));
        assert_eq!(state_after["state"]["step_count"], json!(2));
        assert_eq!(state_after["terminal"], json!(false));

        // Tampered artifact content fails SHA-256 verification through JobStore.
        let mut tampered = fs::read_to_string(&artifact_path).expect("artifact text");
        assert!(tampered.contains("true"));
        tampered = tampered.replacen("true", "false", 1);
        fs::write(&artifact_path, tampered).expect("tamper artifact");
        let tamper_error =
            job_artifact_value(&strings(&[&job_dir_text, "--get", "verification-1"]))
                .expect_err("tampered artifact rejected");
        assert!(
            tamper_error
                .to_string()
                .contains("Saved evidence artifact changed"),
            "unexpected error: {tamper_error}"
        );
    }

    fn store_file(job_dir: &Path, name: &str) -> PathBuf {
        job_dir.join(name)
    }

    #[test]
    fn init_options_and_job_id_derivation() {
        let temp = TempDir::new("options");
        let job_dir = temp.path.join("custom-job");
        let job_dir_text = path_string(&job_dir);
        let root_text = path_string(&temp.path);
        let initialized = job_init_value(&strings(&[
            &job_dir_text,
            "--job-id",
            "abc123",
            "--name",
            "Custom Job",
            "--root",
            &root_text,
            "--base-commit",
            "deadbeef",
            "--branch",
            "custom/branch",
            "--strategy",
            "controller",
            "--max-attempts",
            "3",
            "--json",
        ]))
        .expect("custom job-init");
        assert_eq!(initialized["config"]["job_id"], json!("abc123"));
        assert_eq!(initialized["config"]["branch"], json!("custom/branch"));
        assert_eq!(initialized["config"]["base_commit"], json!("deadbeef"));
        assert_eq!(initialized["config"]["strategy"], json!("controller"));
        assert_eq!(initialized["config"]["max_attempts"], json!(3));
        assert_eq!(initialized["config"]["extra"]["name"], json!("Custom Job"));
        assert_eq!(initialized["state"]["job_id"], json!("abc123"));
        assert_eq!(
            PathBuf::from(initialized["config"]["root"].as_str().expect("root")),
            strip_verbatim(fs::canonicalize(&temp.path).expect("canonical temp"))
        );
        assert_eq!(
            initialized["workspaces"]["original_branch"],
            json!("nanolize-original-abc123")
        );

        // Derived ids sanitize directory names into letters, digits, '_' or '-'.
        assert_eq!(derive_job_id(Path::new("dir/My Job!")), "My-Job");
        assert_eq!(derive_job_id(Path::new("dir/---")), "job");
        assert_eq!(derive_job_id(Path::new("plain_job-2")), "plain_job-2");
    }

    #[test]
    fn argument_validation_rejects_bad_usage() {
        let temp = TempDir::new("args");
        let job_dir = temp.path.join("jobs").join("bad");
        let job_dir_text = path_string(&job_dir);
        let missing_dir = path_string(&temp.path.join("does-not-exist"));

        let error = job_init_value(&[]).expect_err("missing job-dir");
        assert!(error.to_string().contains("missing <job-dir>"));
        let error = job_init_value(&strings(&[&job_dir_text, "--bogus"])).expect_err("unknown flag");
        assert!(error.to_string().contains("unknown option"));
        let error = job_init_value(&strings(&[&job_dir_text, "--json=1"])).expect_err("json value");
        assert!(error.to_string().contains("does not take a value"));
        let error =
            job_init_value(&strings(&[&job_dir_text, "--name"])).expect_err("missing value");
        assert!(error.to_string().contains("--name requires a value"));
        let error = job_init_value(&strings(&[&job_dir_text, "--max-attempts", "0"]))
            .expect_err("zero attempts");
        assert!(error.to_string().contains("between 1 and 10000"));
        let error = job_init_value(&strings(&[&job_dir_text, "--job-id", "bad/id"]))
            .expect_err("invalid job id");
        assert!(error.to_string().contains("job id must be"));
        let error = job_init_value(&strings(&[&job_dir_text, "--name", "   "]))
            .expect_err("empty name");
        assert!(error.to_string().contains("--name must not be empty"));
        assert!(!job_dir.exists(), "failed init must not create the job directory");

        let error = job_state_value(&[missing_dir.clone()]).expect_err("missing dir");
        assert!(error.to_string().contains("Job directory not found"));

        let error = job_run_value(&[job_dir_text.clone()]).expect_err("missing steps");
        assert!(error.to_string().contains("--steps is required"));
        let error = job_run_value(&strings(&[&job_dir_text, "--steps", "0"])).expect_err("zero steps");
        assert!(error.to_string().contains("between 1 and 1000"));
        let error = job_run_value(&strings(&[&job_dir_text, "--steps", "1001"]))
            .expect_err("too many steps");
        assert!(error.to_string().contains("between 1 and 1000"));
        let error = job_run_value(&strings(&[&job_dir_text, "--steps", "nope"]))
            .expect_err("invalid steps");
        assert!(error.to_string().contains("invalid --steps"));

        let error = job_artifact_value(&[job_dir_text.clone()]).expect_err("no artifact mode");
        assert!(error.to_string().contains("requires --put"));
        let error = job_artifact_value(&strings(&[
            &job_dir_text,
            "--put",
            "note",
            "--get",
            "note-1",
        ]))
        .expect_err("both modes");
        assert!(error.to_string().contains("not both"));
        let error = job_artifact_value(&strings(&[&job_dir_text, "--put", "note"]))
            .expect_err("missing file");
        assert!(error.to_string().contains("--file <path> is required"));

        // Operations on an uninitialized directory report a clean hint.
        let plain_dir = temp.path.join("plain");
        fs::create_dir_all(&plain_dir).expect("create plain dir");
        let plain_text = path_string(&plain_dir);
        let error = job_journal_value(&[plain_text.clone()]).expect_err("plain journal");
        assert!(error.to_string().contains("not an initialized job directory"));
        let error = job_artifact_value(&strings(&[&plain_text, "--get", "note-1"]))
            .expect_err("plain artifact");
        assert!(error.to_string().contains("not an initialized job directory"));
        let error = job_state_value(&[plain_text]).expect_err("plain state");
        assert!(error.to_string().contains("not an initialized job directory"));
    }

    fn test_shell_argv(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), script.to_owned()]
        } else {
            vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]
        }
    }

    fn write_checks_fixture(temp: &TempDir, file_name: &str, checks: Value) -> String {
        let path = temp.path.join(file_name);
        fs::write(&path, serde_json::to_vec_pretty(&checks).expect("checks json"))
            .expect("write checks fixture");
        path_string(&path)
    }

    fn check_fixture(name: &str, script: &str, compare: &str) -> Value {
        json!([{
            "name": name,
            "argv": test_shell_argv(script),
            "compare": compare,
            "sandbox": "none",
            "timeout": 15,
        }])
    }

    #[test]
    fn job_checks_execute_during_verify_and_fail_jobs() {
        let temp = TempDir::new("job-checks");
        let job_dir = temp.path.join("job-pass");
        let job_text = path_string(&job_dir);
        let checks_path = write_checks_fixture(
            &temp,
            "checks-pass.json",
            check_fixture("cli-check", "echo job-check-ok", "output"),
        );
        let initialized = job_init_value(&strings(&[
            &job_text,
            "--checks",
            &checks_path,
            "--repeat",
            "2",
            "--json",
        ]))
        .expect("job-init with checks");
        assert_eq!(initialized["checks_configured"], json!(1));
        assert_eq!(initialized["check_repeats"], json!(2));
        assert_eq!(initialized["config"]["check_repeats"], json!(2));
        assert_eq!(initialized["config"]["checks"][0]["name"], json!("cli-check"));
        assert_eq!(initialized["config"]["checks"][0]["argv"], json!(test_shell_argv("echo job-check-ok")));

        assert_eq!(
            job_step_value(&[job_text.clone()]).expect("step 1")["report"]["action"],
            json!("begin_freeze")
        );
        assert_eq!(
            job_step_value(&[job_text.clone()]).expect("step 2")["report"]["action"],
            json!("finish_freeze")
        );
        let blocked = job_step_value(&[job_text.clone()]).expect("step 3");
        assert_eq!(blocked["report"]["action"], json!("await_candidate"));
        assert_eq!(blocked["advanced"], json!(false));

        let candidate = job_candidate_value(&strings(&[
            &job_text,
            "--candidate",
            "cand-1",
            "--commit",
            "deadbeef",
        ]))
        .expect("record candidate");
        assert_eq!(candidate["operation"], json!("job_candidate"));
        assert_eq!(candidate["state"]["candidate"], json!("cand-1"));
        assert_eq!(candidate["state"]["candidate_commit"], json!("deadbeef"));

        let begin_verify = job_step_value(&[job_text.clone()]).expect("begin verify");
        assert_eq!(begin_verify["report"]["action"], json!("begin_verify"));
        assert_eq!(begin_verify["state"]["phase"], json!("verifying"));

        let ran = job_step_value(&[job_text.clone()]).expect("run checks");
        assert_eq!(ran["report"]["action"], json!("run_checks"));
        assert_eq!(ran["advanced"], json!(true));
        assert_eq!(ran["state"]["phase"], json!("verifying"));
        assert_eq!(ran["state"]["verification_passed"], json!(true));
        assert_eq!(ran["state"]["verification_summary"]["passed"], json!(true));
        assert_eq!(ran["state"]["verification_summary"]["total"], json!(1));
        assert_eq!(ran["state"]["verification_summary"]["passed_count"], json!(1));
        assert_eq!(ran["state"]["verification_summary"]["repeats"], json!(2));
        assert_eq!(ran["state"]["verification_summary"]["checks"][0]["exit_stable"], json!(true));
        assert_eq!(ran["state"]["verification_summary"]["checks"][0]["output_stable"], json!(true));
        assert!(ran["state"]["verification_summary"]["checks"][0].get("stdout").is_none());
        let artifact_id = ran["state"]["extra"]["verification_artifact"]["id"]
            .as_str()
            .expect("artifact id")
            .to_owned();
        assert!(artifact_id.starts_with("verification-"));

        let got = job_artifact_value(&strings(&[&job_text, "--get", &artifact_id]))
            .expect("read verification artifact");
        assert_eq!(got["content"]["passed"], json!(true));
        assert_eq!(got["content"]["repeats"], json!(2));
        assert!(got["content"]["checks"][0]["stdout"]
            .as_str()
            .expect("stdout")
            .contains("job-check-ok"));

        let journal = job_journal_value(&[job_text.clone()]).expect("journal");
        let tools: Vec<&str> = journal["operations"]
            .as_array()
            .expect("operations")
            .iter()
            .filter_map(|op| op["tool"].as_str())
            .collect();
        assert!(tools.contains(&"run_checks"));
        assert!(tools.contains(&"job_record_candidate"));
        let run_checks = journal["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|op| op["tool"] == "run_checks")
            .expect("run_checks op");
        assert_eq!(run_checks["status"], json!("ok"));
        assert_eq!(run_checks["params"]["repeats"], json!(2));
        assert_eq!(run_checks["artifacts"][0]["id"], json!(artifact_id));

        let finish_verify = job_step_value(&[job_text.clone()]).expect("finish verify");
        assert_eq!(finish_verify["report"]["action"], json!("finish_verify"));
        assert_eq!(finish_verify["state"]["phase"], json!("delivering"));
        let deliver = job_step_value(&[job_text.clone()]).expect("deliver");
        assert_eq!(deliver["report"]["action"], json!("finish_deliver"));
        assert_eq!(deliver["state"]["phase"], json!("succeeded"));
        assert_eq!(deliver["terminal"], json!(true));
        let terminal_step = job_step_value(&[job_text.clone()]).expect("terminal step");
        assert_eq!(terminal_step["report"]["action"], json!("done"));
        assert_eq!(terminal_step["advanced"], json!(false));

        // A failing check moves the job to the terminal failed phase.
        let fail_dir = temp.path.join("job-fail");
        let fail_text = path_string(&fail_dir);
        let fail_checks = write_checks_fixture(
            &temp,
            "checks-fail.json",
            check_fixture("failing-cli-check", "exit 4", "exit"),
        );
        job_init_value(&strings(&[&fail_text, "--checks", &fail_checks])).expect("init fail job");
        job_step_value(&[fail_text.clone()]).expect("fail step 1");
        job_step_value(&[fail_text.clone()]).expect("fail step 2");
        job_candidate_value(&strings(&[
            &fail_text,
            "--candidate",
            "cand-fail",
            "--commit",
            "cafebabe",
        ]))
        .expect("fail candidate");
        job_step_value(&[fail_text.clone()]).expect("fail begin verify");
        let failed_run = job_step_value(&[fail_text.clone()]).expect("fail run checks");
        assert_eq!(failed_run["report"]["action"], json!("run_checks"));
        assert_eq!(failed_run["state"]["phase"], json!("failed"));
        assert_eq!(failed_run["state"]["verification_passed"], json!(false));
        assert_eq!(failed_run["state"]["verification_summary"]["failed_count"], json!(1));
        assert_eq!(failed_run["terminal"], json!(true));
        assert!(failed_run["state"]["last_error"]
            .as_str()
            .expect("last error")
            .contains("failing-cli-check"));
        let fail_journal = job_journal_value(&[fail_text.clone()]).expect("fail journal");
        let failed_op = fail_journal["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|op| op["tool"] == "run_checks")
            .expect("failed run_checks op");
        assert_eq!(failed_op["status"], json!("blocked"));
        let failed_terminal = job_step_value(&[fail_text.clone()]).expect("terminal fail step");
        assert_eq!(failed_terminal["report"]["action"], json!("done"));
        assert_eq!(failed_terminal["blocker"]["reason"], json!("job is terminal"));

        // job-set-checks attaches checks to an initialized job and persists them in config.
        let set_dir = temp.path.join("job-set");
        let set_text = path_string(&set_dir);
        job_init_value(&[set_text.clone()]).expect("plain init");
        let set = job_set_checks_value(&strings(&[
            &set_text,
            "--checks",
            &checks_path,
            "--repeat",
            "2",
        ]))
        .expect("job-set-checks");
        assert_eq!(set["operation"], json!("job_set_checks"));
        assert_eq!(set["count"], json!(1));
        assert_eq!(set["check_repeats"], json!(2));
        assert_eq!(set["config"]["checks"][0]["name"], json!("cli-check"));
        let state = job_state_value(&[set_text.clone()]).expect("state after set checks");
        assert_eq!(state["config"]["checks"][0]["name"], json!("cli-check"));
        assert_eq!(state["config"]["check_repeats"], json!(2));
        let journal = job_journal_value(&[set_text.clone()]).expect("journal after set checks");
        assert!(journal["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|op| op["tool"] == "job_set_checks"));

        // Argument validation: missing checks, repeat without checks, malformed check file.
        let bad_checks_path = temp.path.join("checks-bad.json");
        fs::write(&bad_checks_path, r#"{"not":"a list"}"#).expect("bad checks");
        let bad_checks_text = path_string(&bad_checks_path);
        let error = job_init_value(&strings(&[
            &path_string(&temp.path.join("job-bad")),
            "--checks",
            &bad_checks_text,
        ]))
        .expect_err("bad checks file");
        assert!(error.to_string().contains("Invalid checks file"));
        let error = job_init_value(&strings(&[
            &path_string(&temp.path.join("job-repeat")),
            "--repeat",
            "2",
        ]))
        .expect_err("repeat without checks");
        assert!(error.to_string().contains("--repeat requires --checks"));
        let error = job_set_checks_value(&[set_text.clone()]).expect_err("missing --checks");
        assert!(error.to_string().contains("--checks is required"));
        let error = job_candidate_value(&[set_text]).expect_err("missing candidate args");
        assert!(error.to_string().contains("--candidate is required"));
    }

    #[test]
    fn review_cli_lifecycle_with_runner_and_checks() {
        let temp = TempDir::new("review-cli");
        let review_dir = temp.path.join("review");
        let review_text = path_string(&review_dir);
        let manifest = json!({
            "schema_version": 1,
            "name": "CLI demo",
            "capabilities": [],
            "checks": [],
        });
        let digest = sub_nano_rust::live_runtime::manifest_sha256(&manifest);
        let plan_path = temp.path.join("plan.json");
        fs::write(
            &plan_path,
            serde_json::to_vec_pretty(&json!({
                "schema_version": 1,
                "operation": "capability_plan",
                "manifest": manifest,
                "manifest_sha256": digest,
            }))
            .expect("plan json"),
        )
        .expect("write plan");
        let plan_text = path_string(&plan_path);
        let checks_path = write_checks_fixture(
            &temp,
            "review-checks.json",
            check_fixture("review-check", "echo review-check-ok", "output"),
        );
        let runner_json =
            serde_json::to_string(&test_shell_argv("echo cli-agent-ok")).expect("runner json");

        let init_error = review_init_value(&strings(&[&review_text]))
            .expect_err("missing plan/manifest");
        assert!(init_error.to_string().contains("is required"));
        let both_error = review_init_value(&strings(&[
            &review_text,
            "--plan",
            &plan_text,
            "--manifest",
            &plan_text,
        ]))
        .expect_err("both plan and manifest");
        assert!(both_error.to_string().contains("not both"));

        let initialized = review_init_value(&strings(&[
            &review_text,
            "--plan",
            &plan_text,
            "--checks",
            &checks_path,
            "--runner-argv",
            &runner_json,
            "--json",
        ]))
        .expect("review-init");
        assert_eq!(initialized["operation"], json!("review_init"));
        assert_eq!(initialized["status"], json!("initialized"));
        assert_eq!(initialized["manifest_sha256"], json!(digest));
        assert_eq!(initialized["checks_configured"], json!(1));
        assert_eq!(initialized["runner_configured"], json!(true));
        assert_eq!(initialized["config"]["checks"][0]["name"], json!("review-check"));
        assert_eq!(
            initialized["config"]["runner"]["argv"],
            json!(test_shell_argv("echo cli-agent-ok"))
        );
        assert_eq!(initialized["state"]["status"], json!("queued"));
        assert_eq!(initialized["state"]["stage"], json!("queued"));
        assert!(review_config_path(&review_dir).is_file());
        assert!(review_state_path(&review_dir).is_file());
        assert!(review_events_path(&review_dir).is_file());
        assert!(review_dir.join("manifest.json").is_file());
        let reinit_error = review_init_value(&strings(&[
            &review_text,
            "--plan",
            &plan_text,
        ]))
        .expect_err("re-init refused");
        assert!(reinit_error.to_string().contains("already initialized"));

        let status = review_status_value(&[review_text.clone()]).expect("review-status");
        assert_eq!(status["operation"], json!("review_status"));
        assert_eq!(status["status"], json!("queued"));
        assert_eq!(status["terminal"], json!(false));
        assert_eq!(status["checks"]["total"], json!(1));
        assert_eq!(status["checks"]["not_run"], json!(1));
        assert_eq!(status["actions"], json!(["step", "hold", "cancel"]));

        let selection_path = temp.path.join("selection.json");
        fs::write(
            &selection_path,
            serde_json::to_vec_pretty(&json!({
                "schema_version": 3,
                "manifest_sha256": digest,
                "retain_percent": 50.0,
                "locked": ["core"],
                "excluded": ["report"],
            }))
            .expect("selection json"),
        )
        .expect("write selection");
        let selection_text = path_string(&selection_path);
        let submitted = review_submit_value(&strings(&[
            &review_text,
            "--selection",
            &selection_text,
            "--json",
        ]))
        .expect("review-submit");
        assert_eq!(submitted["operation"], json!("review_submit"));
        assert_eq!(submitted["status"], json!("accepted"));
        let job_id = submitted["job_id"].as_str().expect("job id").to_owned();
        assert_eq!(job_id.len(), 32);
        assert_eq!(submitted["job"]["status"], json!("queued"));
        assert_eq!(submitted["state"]["job_id"], json!(job_id));
        assert_eq!(submitted["state"]["selection"]["locked"], json!(["core"]));
        assert_eq!(submitted["job"]["checks"]["not_run"], json!(1));

        let wrong_selection = json!({
            "schema_version": 3,
            "manifest_sha256": "b".repeat(64),
            "retain_percent": 50.0,
            "locked": [],
            "excluded": [],
        })
        .to_string();
        let wrong_error = review_submit_value(&strings(&[
            &review_text,
            "--selection",
            &wrong_selection,
        ]))
        .expect_err("manifest mismatch refused");
        assert!(wrong_error.to_string().contains("selection_manifest_mismatch"));
        assert_eq!(
            review_status_value(&[review_text.clone()]).expect("status after refusal")["job_id"],
            json!(job_id)
        );

        let first = review_step_value(&[review_text.clone()]).expect("review-step 1");
        assert_eq!(first["operation"], json!("review_step"));
        assert_eq!(first["reports"].as_array().unwrap().len(), 1);
        assert_eq!(first["report"]["action"], json!("prepare"));
        assert_eq!(first["report"]["status_after"], json!("preparing"));
        assert_eq!(first["advanced_count"], json!(1));
        assert_eq!(first["blocker"], Value::Null);

        let two = review_step_value(&strings(&[&review_text, "--steps", "2"]))
            .expect("review-step 2");
        assert_eq!(two["steps_executed"], json!(2));
        assert_eq!(two["advanced_count"], json!(2));
        assert_eq!(two["report"]["action"], json!("finish_freeze"));
        assert_eq!(two["report"]["status_after"], json!("rewriting"));

        let held = review_hold_value(&strings(&[&review_text, "--reason", "cli-hold"]))
            .expect("review-hold");
        assert_eq!(held["operation"], json!("review_hold"));
        assert_eq!(held["status"], json!("held"));
        assert_eq!(held["stage"], json!("rewriting"));
        assert_eq!(held["held"], json!(true));
        assert_eq!(held["hold_reason"], json!("cli-hold"));
        assert_eq!(held["actions"], json!(["resume", "cancel"]));
        let held_step = review_step_value(&[review_text.clone()]).expect("step while held");
        assert_eq!(held_step["report"]["action"], json!("held"));
        assert_eq!(held_step["advanced_count"], json!(0));
        assert_eq!(held_step["blocker"]["code"], json!("held"));
        assert_eq!(held_step["terminal"], json!(false));

        let resumed = review_resume_value(&[review_text.clone()]).expect("review-resume");
        assert_eq!(resumed["operation"], json!("review_resume"));
        assert_eq!(resumed["status"], json!("rewriting"));
        assert_eq!(resumed["held"], json!(false));
        assert_eq!(resumed["actions"], json!(["step", "hold", "cancel"]));

        let run = review_run_value(&strings(&[&review_text, "--steps", "20"]))
            .expect("review-run");
        assert_eq!(run["operation"], json!("review_run"));
        assert_eq!(run["requested_steps"], json!(20));
        assert_eq!(run["steps_executed"], json!(5));
        assert_eq!(run["advanced_count"], json!(5));
        let actions: Vec<&str> = run["reports"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|report| report["action"].as_str())
            .collect();
        assert_eq!(
            actions,
            vec![
                "agent_rewrite",
                "begin_verify",
                "run_checks",
                "finish_verify",
                "deliver",
            ]
        );
        assert_eq!(run["terminal"], json!(true));
        assert_eq!(run["report"]["status_after"], json!("delivered"));
        assert_eq!(run["blocker"], Value::Null);
        assert_eq!(run["snapshot"]["status"], json!("delivered"));
        assert_eq!(run["snapshot"]["checks"]["passed"], json!(1));
        assert_eq!(run["snapshot"]["checks"]["failed"], json!(0));
        assert_eq!(run["snapshot"]["artifacts"].as_array().unwrap().len(), 2);
        assert_eq!(run["snapshot"]["actions"], json!(["cleanup"]));
        assert_eq!(run["state"]["status"], json!("delivered"));
        assert_eq!(run["state"]["verification_passed"], json!(true));

        let final_status = review_status_value(&[review_text.clone()]).expect("final status");
        assert_eq!(final_status["status"], json!("delivered"));
        assert_eq!(final_status["stage"], json!("delivered"));
        assert_eq!(final_status["terminal"], json!(true));
        assert_eq!(final_status["checks"]["total"], json!(1));
        assert_eq!(final_status["checks"]["passed"], json!(1));
        assert_eq!(final_status["checks"]["failed"], json!(0));
        assert_eq!(final_status["checks"]["not_run"], json!(0));
        assert_eq!(final_status["artifacts"].as_array().unwrap().len(), 2);
        assert_eq!(final_status["actions"], json!(["cleanup"]));
        assert_eq!(final_status["job"]["phase"], json!("succeeded"));
        let completed: Vec<&str> = final_status["stages"]["completed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for stage in [
            "preparing",
            "freezing",
            "rewriting",
            "verifying",
            "delivering",
            "delivered",
        ] {
            assert!(completed.contains(&stage), "missing completed stage {stage}");
        }

        let events = review_events_value(&[review_text.clone()]).expect("review-events");
        assert_eq!(events["operation"], json!("review_events"));
        assert!(events["count"].as_u64().unwrap() >= 10);
        let kinds: Vec<&str> = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|event| event["kind"].as_str())
            .collect();
        for kind in [
            "review_created",
            "job_submitted",
            "stage_transition",
            "held",
            "resumed",
            "agent_invocation",
            "check_run",
            "delivered",
        ] {
            assert!(kinds.contains(&kind), "missing event kind {kind}: {kinds:?}");
        }
        let seqs: Vec<u64> = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|event| event["seq"].as_u64())
            .collect();
        assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

        let terminal_step = review_step_value(&[review_text.clone()]).expect("terminal step");
        assert_eq!(terminal_step["report"]["action"], json!("done"));
        assert_eq!(terminal_step["advanced_count"], json!(0));
        assert_eq!(terminal_step["blocker"]["code"], json!("terminal_state"));
        assert_eq!(terminal_step["terminal"], json!(true));

        let cancel_error =
            review_cancel_value(&[review_text.clone()]).expect_err("cancel delivered refused");
        assert!(cancel_error.to_string().contains("terminal_state"));
        let hold_error = review_hold_value(&[review_text.clone()]).expect_err("hold delivered refused");
        assert!(hold_error.to_string().contains("terminal_state"));

        let cleaned = review_cleanup_value(&[review_text.clone()]).expect("review-cleanup");
        assert_eq!(cleaned["operation"], json!("review_cleanup"));
        assert_eq!(cleaned["cleanup"]["state"], json!("released"));
        assert_eq!(cleaned["status"], json!("delivered"));
        assert_eq!(cleaned["terminal"], json!(true));
        assert_eq!(cleaned["actions"], json!([]));
        let cleanup_error =
            review_cleanup_value(&[review_text.clone()]).expect_err("second cleanup refused");
        assert!(cleanup_error.to_string().contains("already_cleaned"));
        let cleanup_event = review_events_value(&[review_text.clone()])
            .expect("events after cleanup");
        assert!(cleanup_event["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "cleanup"));

        // Missing directories and options report clean errors.
        let missing_text = path_string(&temp.path.join("no-such-review"));
        let missing_error = review_status_value(&[missing_text]).expect_err("missing review");
        assert!(missing_error.to_string().contains("Review directory not found"));
        let bad_steps =
            review_run_value(&strings(&[&review_text, "--steps", "0"])).expect_err("zero steps");
        assert!(bad_steps.to_string().contains("between 1 and 1000"));
        let missing_steps =
            review_run_value(&[review_text.clone()]).expect_err("missing steps");
        assert!(missing_steps.to_string().contains("--steps is required"));
    }
}
