//! Native core of Nanolize's verification execution engine.
//!
//! This module ports the pure check-definition contract from `verification._checks`
//! (together with the manifest check-metadata rules from `capabilities.py` for `role`,
//! `capabilities`, `test_nodes`, and `adapts`) and a bounded, shell-free check-command
//! execution primitive mirroring the observable parts of `verification._run_process`:
//! direct argv execution in a working tree, optional stdin, a finite timeout, environment
//! allowlist/overrides, captured stdout/stderr bytes with lengths and SHA-256 digests, a
//! shared output bound, and `timed_out`/`output_limit_exceeded`/`exit` classification.
//! It also provides `run_repeated`, which runs a check N times and reports exit/output
//! stability from the same status, exit code and stream hashes.
//!
//! Check-definition validation accepts and normalizes all optional fields from the original
//! contract: `runtime` (Python provenance guard declaration), `env_allowlist`, `env`, `gpus`,
//! `network`, `sandbox`, `scenario`, `assets`, `caches`, and `dependencies`, alongside the
//! manifest metadata fields `role`, `capabilities`, `test_nodes`, and `adapts`.
//!
//! Enforcement applied by `run_check` on this native host:
//! - `env` / `env_allowlist`: inherited environment filtered, check overrides applied, and
//!   verifier-internal variables removed even if a check tries to set them.
//! - `gpus`: a check requesting GPUs is refused with `execution_failed` when the host probe
//!   (nvidia-smi or `NANOLIZE_HOST_GPUS`) reports fewer GPUs than requested; no GPU device
//!   isolation is applied when it proceeds.
//! - `network: false`: refused with `execution_failed`; this native verifier has no OS network
//!   isolation namespace, so it will not claim unconfined execution has no network.
//! - `sandbox`: `"none"` runs directly. The default/requested `bwrap` sandbox is detected via
//!   PATH, but native bwrap wrapping is not implemented: by default the check runs directly
//!   with an explicit `enforcement_notices` entry, and `RunOptions::with_strict_sandbox(true)`
//!   refuses to run instead. No OS confinement is claimed.
//! - `dependencies`: entries are validated and their source directories copied into a private
//!   per-run temporary directory (`prepare_dependencies`) before execution; they are not bind
//!   mounted into the working tree (no sandbox layer yet). An invalid/missing source refuses
//!   execution with `execution_failed`.
//! - `runtime`: a preflight guard validates that `argv[0]` names a Python interpreter (and
//!   that a path-like interpreter exists as a file), scans the declared `allowed_roots`
//!   (lexically normalized, deduplicated, nested roots skipped, bounded to 20,000 files/depth 24,
//!   symlinks never followed) for native extension artifacts under `forbid_native_modules`,
//!   refuses execution when one is found, and records whether the declared modules were seen.
//!   There is no in-process import interception/sitecustomize hook.
//! - `assets` / `caches`: declared directories are validated before execution (must exist, be
//!   real directories and not symbolic links; invalid paths refuse with `execution_failed`);
//!   valid paths are recorded in `enforcement_notices` and not mounted into the working tree.
//! - `scenario`: shape is validated; when `RunOptions::scenario_file` is supplied, `run_check`
//!   executes `compare_scenario_document` (`runners::load_scenarios_file` +
//!   `runners::compare_scenarios`) and records pass/fail and JSON output. Otherwise it runs the
//!   command directly with output comparison and records an enforcement notice.
//! - `run_junit_check`: reads current and baseline JUnit XML files and wires
//!   `runners::parse_junit_xml`, `runners::summarize_junit_cases`, and
//!   `runners::compare_junit_baseline` into a structured JSON parity/regression report.
//!
//! Still to wire in later layers: manifest capability-id membership, filesystem validation
//! of `test_nodes` paths and inputs, compiled runners inside run_check, real
//! runtime provenance auditing (import interception), OS confinement/sandboxing, and
//! process-group/descendant tree termination.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub const MAX_CHECK_TIMEOUT: f64 = 3600.0;
pub const DEFAULT_CHECK_TIMEOUT: f64 = 30.0;
pub const MAX_STDIN_BYTES: usize = 1024 * 1024;
pub const EXIT_GRACE_SECONDS: f64 = 1.0;

/// The check fields this native core accepts. All other fields are refused.
pub const SUPPORTED_CHECK_FIELDS: [&str; 20] = [
    "name",
    "argv",
    "compare",
    "stdin",
    "timeout",
    "inputs",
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
    "role",
    "capabilities",
    "test_nodes",
    "adapts",
];

/// Maximum number of GPUs a single check may declare (`verification._checks`).
pub const MAX_CHECK_GPUS: u32 = 64;
/// Maximum number of `assets` or `caches` entries a check may declare.
pub const MAX_CHECK_DIRECTORIES: usize = 16;
/// Maximum number of `dependencies` entries a check may declare.
pub const MAX_CHECK_DEPENDENCIES: usize = 64;
/// Directory names an ecosystem install leaves; checks may declare them under `dependencies`.
pub const DEPENDENCY_DIRECTORIES: [&str; 1] = ["node_modules"];

/// Accepted `sandbox` modes from `check_sandbox.MODES`.
pub const SANDBOX_MODES: [&str; 2] = ["bwrap", "none"];

/// Verifier-internal environment variables that are never inherited by a check.
pub const VERIFIER_ENV_NAMES: [&str; 6] = [
    "NANOLIZE_RUNTIME",
    "NANOLIZE_SCHEDULER_ENVIRONMENT",
    "NANOLIZE_PRIVATE_PATHS",
    "NANOLIZE_PRIVATE_PATHS_JSON",
    "NANOLIZE_CHECK_SANDBOX",
    "NANOLIZE_CHECK_SIDE",
];

const CHECK_FIELDS_ERROR: &str = "each check needs name/argv and only supported check fields";
const ARGV_ERROR: &str = "argv must be a nonempty list of strings with a nonempty executable";
const NAME_ERROR: &str = "check names must be nonempty and unique";
const COMPARE_ERROR: &str = "compare must be 'exit' or 'output'";
const STDIN_ERROR: &str = "stdin must be text no larger than 1 MiB";
const INPUTS_ERROR: &str = "inputs must be a list of repository-local file or directory paths";
const ROLE_ERROR: &str = "Check role must be original, adapted or contract";
const ADAPTS_FIELD_ERROR: &str = "adapts must name an original check on an adapted check";
const ADAPTS_REFERENCE_ERROR: &str = "adapts must reference an original check name";
const CHECKS_LIST_ERROR: &str = "checks must be a nonempty explicit list";
const RUNTIME_FIELDS_ERROR: &str =
    "runtime needs only python/modules/allowed_roots/forbid_native_modules";
const RUNTIME_PYTHON_ERROR: &str = "runtime.python must be true for the Python provenance guard";
const RUNTIME_MODULES_EMPTY_ERROR: &str = "runtime.modules must name at least one target namespace";
const RUNTIME_ROOTS_ERROR: &str =
    "runtime.allowed_roots must be explicit absolute or repository-relative directories";
const RUNTIME_FORBID_ERROR: &str = "forbid_native_modules must belong to runtime.modules";
const ENV_ALLOWLIST_ERROR: &str = "env_allowlist must contain unique environment variable names";
const ENV_ERROR: &str = "env must map environment variable names to string values";
const GPUS_ERROR: &str = "gpus must be an integer from 0 to 64";
const NETWORK_ERROR: &str = "network must be true or false";
const SANDBOX_ERROR: &str = "sandbox must be one of bwrap, none";
const SCENARIO_ERROR: &str =
    "scenario is true on a compare=output check whose command ends with the scenario's .py file, or absent";
const SCENARIO_COMPILED_ERROR: &str = "scenario is true on a compare=output check whose compiled command is of kind scenario for one scenario file of its language (scenario_<name> with the language's suffix), the command's last word; or absent";
const ASSETS_ERROR: &str = "assets must be a list of at most 16 absolute directory paths";
const CACHES_ERROR: &str = "caches must be a list of at most 16 absolute directory paths";
const DEPENDENCIES_ERROR: &str = "dependencies must be a list of at most 64 distinct entries {path, directory}: a relative path that ends in the name of a directory an install leaves, and the absolute directory that holds its content";

/// A validation or usage error with a message matching the Python contract where applicable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    message: String,
}

impl CheckError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CheckError {}

fn timeout_error() -> CheckError {
    CheckError::new(format!(
        "timeout must be a finite number greater than zero and at most {} seconds",
        MAX_CHECK_TIMEOUT as u64
    ))
}

/// How a check is judged: by exit status alone or by exit status and complete output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Compare {
    #[default]
    Exit,
    Output,
}

impl Compare {
    pub fn as_str(self) -> &'static str {
        match self {
            Compare::Exit => "exit",
            Compare::Output => "output",
        }
    }

    pub fn parse(value: &Value) -> Result<Self, CheckError> {
        match value {
            Value::String(text) if text == "exit" => Ok(Compare::Exit),
            Value::String(text) if text == "output" => Ok(Compare::Output),
            _ => Err(CheckError::new(COMPARE_ERROR)),
        }
    }
}

impl fmt::Display for Compare {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Which role a manifest check has, matching `capabilities._normalize_manifest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckRole {
    #[default]
    Original,
    Adapted,
    Contract,
}

impl CheckRole {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckRole::Original => "original",
            CheckRole::Adapted => "adapted",
            CheckRole::Contract => "contract",
        }
    }

    pub fn parse(value: &Value) -> Result<Self, CheckError> {
        match value {
            Value::String(text) if text == "original" => Ok(CheckRole::Original),
            Value::String(text) if text == "adapted" => Ok(CheckRole::Adapted),
            Value::String(text) if text == "contract" => Ok(CheckRole::Contract),
            _ => Err(CheckError::new(ROLE_ERROR)),
        }
    }
}

impl fmt::Display for CheckRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A validated native check definition.
///
/// `inputs`, `test_nodes`, and `adapts` distinguish absent (`None`) from explicitly present
/// values, mirroring the Python parser's key-presence behavior. The optional execution
/// options are normalized like the Python `_checks` output: empty `assets`, `caches`, and
/// `dependencies` lists and `gpus: 0` are omitted, and the default `sandbox: "bwrap"` is
/// omitted while `"none"` is kept.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckDefinition {
    pub name: String,
    pub argv: Vec<String>,
    pub compare: Compare,
    pub timeout: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<String>>,
    pub role: CheckRole,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_nodes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapts: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeGuard>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_allowlist: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxMode>,
    #[serde(skip_serializing_if = "is_false")]
    pub scenario: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caches: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Vec<DependencyEntry>>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Normalized Python provenance-guard declaration (`runtime_guard.validate_runtime`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeGuard {
    pub python: bool,
    pub modules: Vec<String>,
    pub forbid_native_modules: Vec<String>,
    pub allowed_roots: Vec<String>,
}

/// One lent dependency directory entry (`dependencies.entries`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DependencyEntry {
    pub path: String,
    pub directory: String,
}

/// Confinement mode a check may declare (`check_sandbox.MODES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    Bwrap,
    None,
}

impl SandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SandboxMode::Bwrap => "bwrap",
            SandboxMode::None => "none",
        }
    }

    pub fn parse(value: &Value) -> Result<Self, CheckError> {
        match value {
            Value::String(text) if text == "bwrap" => Ok(SandboxMode::Bwrap),
            Value::String(text) if text == "none" => Ok(SandboxMode::None),
            _ => Err(CheckError::new(SANDBOX_ERROR)),
        }
    }
}

impl CheckDefinition {
    /// Parse and validate one check object. Cross-check references (`adapts` naming a role
    /// `original` check) need the whole list and are checked by `parse_checks`/`validate_checks`.
    pub fn from_value(value: &Value) -> Result<Self, CheckError> {
        parse_check_value(value)
    }

    pub fn timeout_duration(&self) -> Duration {
        Duration::from_secs_f64(self.timeout)
    }

    pub fn inputs(&self) -> &[String] {
        self.inputs.as_deref().unwrap_or(&[])
    }

    pub fn test_nodes(&self) -> Option<&[String]> {
        self.test_nodes.as_deref()
    }
}

/// Deserializing a single `CheckDefinition` from JSON runs the same validation as
/// `CheckDefinition::from_value`; use `parse_checks` for whole-list name/`adapts` checks.
impl<'de> Deserialize<'de> for CheckDefinition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        parse_check_value(&value).map_err(serde::de::Error::custom)
    }
}

fn parse_string_list(value: &Value, label: &str) -> Result<Vec<String>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(format!(
            "{label} must be a list of nonempty strings"
        )));
    };
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(text) if !text.is_empty() => result.push(text.clone()),
            _ => {
                return Err(CheckError::new(format!(
                    "{label} must be a list of nonempty strings"
                )));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for item in &result {
        if !seen.insert(item.as_str()) {
            return Err(CheckError::new(format!("{label} cannot contain duplicates")));
        }
    }
    Ok(result)
}

fn validate_string_list(items: &[String], label: &str) -> Result<(), CheckError> {
    if items.iter().any(String::is_empty) {
        return Err(CheckError::new(format!(
            "{label} must be a list of nonempty strings"
        )));
    }
    let mut seen = BTreeSet::new();
    for item in items {
        if !seen.insert(item.as_str()) {
            return Err(CheckError::new(format!("{label} cannot contain duplicates")));
        }
    }
    Ok(())
}

fn parse_timeout_value(value: &Value) -> Result<f64, CheckError> {
    let timeout = match value {
        Value::Number(number) => number.as_f64(),
        _ => None,
    };
    match timeout {
        Some(timeout) if timeout.is_finite() && timeout > 0.0 && timeout <= MAX_CHECK_TIMEOUT => {
            Ok(timeout)
        }
        _ => Err(timeout_error()),
    }
}

fn validate_timeout(timeout: f64) -> Result<(), CheckError> {
    if timeout.is_finite() && timeout > 0.0 && timeout <= MAX_CHECK_TIMEOUT {
        Ok(())
    } else {
        Err(timeout_error())
    }
}

fn parse_argv(value: Option<&Value>) -> Result<Vec<String>, CheckError> {
    let Some(Value::Array(items)) = value else {
        return Err(CheckError::new(ARGV_ERROR));
    };
    let mut argv = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(text) if !text.contains('\0') => argv.push(text.clone()),
            _ => return Err(CheckError::new(ARGV_ERROR)),
        }
    }
    if argv.is_empty() || argv[0].is_empty() {
        return Err(CheckError::new(ARGV_ERROR));
    }
    Ok(argv)
}

fn validate_argv(argv: &[String]) -> Result<(), CheckError> {
    if argv.is_empty()
        || argv[0].is_empty()
        || argv.iter().any(|argument| argument.contains('\0'))
    {
        return Err(CheckError::new(ARGV_ERROR));
    }
    Ok(())
}

fn parse_inputs(value: &Value) -> Result<Vec<String>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(INPUTS_ERROR));
    };
    let mut inputs = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(text) if !text.is_empty() && !text.contains('\0') => {
                inputs.push(text.clone());
            }
            _ => return Err(CheckError::new(INPUTS_ERROR)),
        }
    }
    Ok(inputs)
}

fn validate_inputs(inputs: &[String]) -> Result<(), CheckError> {
    if inputs
        .iter()
        .any(|input| input.is_empty() || input.contains('\0'))
    {
        return Err(CheckError::new(INPUTS_ERROR));
    }
    Ok(())
}

/// `runtime_guard.ENV_NAME`: `[A-Za-z_]\w*` (first character ASCII letter or underscore,
/// following characters Unicode word characters).
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|ch| ch.is_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

/// `runtime_guard.MODULE_NAME`: dot-separated `ENV_NAME` segments.
fn valid_module_name(name: &str) -> bool {
    !name.is_empty() && name.split('.').all(valid_env_name)
}

fn has_parent_component(path: &str) -> bool {
    if cfg!(windows) {
        path.split(['/', '\\']).any(|part| part == "..")
    } else {
        path.split('/').any(|part| part == "..")
    }
}

fn runtime_path_is_absolute(path: &str) -> bool {
    std::path::Path::new(path).is_absolute()
}

fn validate_runtime(value: &Value) -> Result<RuntimeGuard, CheckError> {
    let Some(object) = value.as_object() else {
        return Err(CheckError::new(RUNTIME_FIELDS_ERROR));
    };
    let allowed = ["python", "modules", "allowed_roots", "forbid_native_modules"];
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(CheckError::new(RUNTIME_FIELDS_ERROR));
    }
    if object.get("python") != Some(&Value::Bool(true)) {
        return Err(CheckError::new(RUNTIME_PYTHON_ERROR));
    }
    let parse_modules = |field: &str| -> Result<Vec<String>, CheckError> {
        let values = match object.get(field) {
            None => &Value::Array(Vec::new()),
            Some(value) => value,
        };
        let Some(items) = values.as_array() else {
            return Err(CheckError::new(format!(
                "runtime.{field} must contain unique dotted module names"
            )));
        };
        let mut modules = Vec::with_capacity(items.len());
        let mut seen = BTreeSet::new();
        for item in items {
            let name = match item {
                Value::String(name) if valid_module_name(name) => name,
                _ => {
                    return Err(CheckError::new(format!(
                        "runtime.{field} must contain unique dotted module names"
                    )));
                }
            };
            if !seen.insert(name.as_str()) {
                return Err(CheckError::new(format!(
                    "runtime.{field} must contain unique dotted module names"
                )));
            }
            modules.push(name.clone());
        }
        if field == "modules" && modules.is_empty() {
            return Err(CheckError::new(RUNTIME_MODULES_EMPTY_ERROR));
        }
        Ok(modules)
    };
    let modules = parse_modules("modules")?;
    let forbid_native_modules = parse_modules("forbid_native_modules")?;
    let roots = match object.get("allowed_roots") {
        None => vec![".".to_string()],
        Some(value) => {
            let valid = match value.as_array() {
                Some(items) if !items.is_empty() => items.iter().all(|item| match item {
                    Value::String(root) => {
                        !root.is_empty()
                            && !root.contains('\0')
                            && (runtime_path_is_absolute(root) || !has_parent_component(root))
                    }
                    _ => false,
                }),
                _ => false,
            };
            if !valid {
                return Err(CheckError::new(RUNTIME_ROOTS_ERROR));
            }
            value
                .as_array()
                .expect("validated root array")
                .iter()
                .map(|item| item.as_str().expect("validated root string").to_string())
                .collect()
        }
    };
    if forbid_native_modules.iter().any(|name| {
        !modules
            .iter()
            .any(|prefix| name == prefix || name.starts_with(&format!("{prefix}.")))
    }) {
        return Err(CheckError::new(RUNTIME_FORBID_ERROR));
    }
    Ok(RuntimeGuard {
        python: true,
        modules,
        forbid_native_modules,
        allowed_roots: roots,
    })
}

fn validate_runtime_guard(runtime: &RuntimeGuard) -> Result<(), CheckError> {
    if !runtime.python {
        return Err(CheckError::new(RUNTIME_PYTHON_ERROR));
    }
    if runtime.modules.is_empty() {
        return Err(CheckError::new(RUNTIME_MODULES_EMPTY_ERROR));
    }
    for (field, values) in [
        ("modules", &runtime.modules),
        ("forbid_native_modules", &runtime.forbid_native_modules),
    ] {
        let mut seen = BTreeSet::new();
        for name in values {
            if !valid_module_name(name) || !seen.insert(name.as_str()) {
                return Err(CheckError::new(format!(
                    "runtime.{field} must contain unique dotted module names"
                )));
            }
        }
    }
    if runtime.allowed_roots.is_empty()
        || runtime.allowed_roots.iter().any(|root| {
            root.is_empty()
                || root.contains('\0')
                || (!runtime_path_is_absolute(root) && has_parent_component(root))
        })
    {
        return Err(CheckError::new(RUNTIME_ROOTS_ERROR));
    }
    if runtime.forbid_native_modules.iter().any(|name| {
        !runtime
            .modules
            .iter()
            .any(|prefix| name == prefix || name.starts_with(&format!("{prefix}.")))
    }) {
        return Err(CheckError::new(RUNTIME_FORBID_ERROR));
    }
    Ok(())
}

fn parse_env_allowlist(value: &Value) -> Result<Vec<String>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(ENV_ALLOWLIST_ERROR));
    };
    let mut names = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for item in items {
        let name = match item {
            Value::String(name) if valid_env_name(name) => name,
            _ => return Err(CheckError::new(ENV_ALLOWLIST_ERROR)),
        };
        if !seen.insert(name.as_str()) {
            return Err(CheckError::new(ENV_ALLOWLIST_ERROR));
        }
        names.push(name.clone());
    }
    Ok(names)
}

fn validate_env_allowlist(names: &[String]) -> Result<(), CheckError> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !valid_env_name(name) || !seen.insert(name.as_str()) {
            return Err(CheckError::new(ENV_ALLOWLIST_ERROR));
        }
    }
    Ok(())
}

fn parse_env(value: &Value) -> Result<BTreeMap<String, String>, CheckError> {
    let Some(object) = value.as_object() else {
        return Err(CheckError::new(ENV_ERROR));
    };
    let mut env = BTreeMap::new();
    for (key, item) in object {
        let Value::String(text) = item else {
            return Err(CheckError::new(ENV_ERROR));
        };
        if !valid_env_name(key) || text.contains('\0') {
            return Err(CheckError::new(ENV_ERROR));
        }
        env.insert(key.clone(), text.clone());
    }
    Ok(env)
}

fn validate_env(env: &BTreeMap<String, String>) -> Result<(), CheckError> {
    for (key, value) in env {
        if !valid_env_name(key) || value.contains('\0') {
            return Err(CheckError::new(ENV_ERROR));
        }
    }
    Ok(())
}

/// Whether `value` is an absolute directory path already in normalized form, mirroring
/// `os.path.isabs(value)` and `os.path.normpath(value) == value` for the host OS.
fn is_normalized_absolute_directory(value: &str) -> bool {
    if value.is_empty() || value.contains('\0') {
        return false;
    }
    if cfg!(windows) {
        if value.contains('/') {
            return false;
        }
        let normalized_rest = |rest: &str, allow_root: bool| -> bool {
            if rest.is_empty() {
                return allow_root;
            }
            if rest.ends_with('\\') {
                return false;
            }
            rest.split('\\').all(|part| {
                !part.is_empty() && part != "." && part != ".."
            })
        };
        let bytes = value.as_bytes();
        if value.starts_with("\\\\") {
            // UNC path: exactly two leading separators and a nonempty server/share path.
            let rest = &value[2..];
            if rest.starts_with('\\') {
                return false;
            }
            return normalized_rest(rest, false);
        }
        if let Some(rest) = value.strip_prefix('\\') {
            return normalized_rest(rest, true);
        }
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return normalized_rest(&value[3..], true);
        }
        false
    } else {
        if !value.starts_with('/') {
            return false;
        }
        if value == "/" {
            return true;
        }
        let leading = value.bytes().take_while(|&byte| byte == b'/').count();
        if leading > 2 {
            return false;
        }
        if leading == 2 {
            // POSIX preserves exactly two leading slashes in normpath.
            let rest = &value[2..];
            if rest.starts_with('/') || rest.is_empty() {
                return false;
            }
        }
        let start = if leading == 2 { 2 } else { 1 };
        if value.ends_with('/') {
            return false;
        }
        value[start..].split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".."
        })
    }
}

fn os_sep() -> &'static str {
    if cfg!(windows) { "\\" } else { "/" }
}

fn parse_directory_list(value: &Value, error: &str) -> Result<Vec<String>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(error));
    };
    if items.len() > MAX_CHECK_DIRECTORIES {
        return Err(CheckError::new(error));
    }
    let mut paths = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(text) if is_normalized_absolute_directory(text) => {
                paths.push(text.clone())
            }
            _ => return Err(CheckError::new(error)),
        }
    }
    Ok(paths)
}

fn validate_directory_list(paths: &[String], error: &str) -> Result<(), CheckError> {
    if paths.len() > MAX_CHECK_DIRECTORIES
        || paths
            .iter()
            .any(|path| !is_normalized_absolute_directory(path))
    {
        return Err(CheckError::new(error));
    }
    Ok(())
}

fn valid_dependency_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains("//")
    {
        return false;
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == ".." || *part == ".git")
    {
        return false;
    }
    parts
        .last()
        .is_some_and(|last| DEPENDENCY_DIRECTORIES.contains(last))
}

fn parse_dependencies(value: &Value) -> Result<Vec<DependencyEntry>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(DEPENDENCIES_ERROR));
    };
    if items.len() > MAX_CHECK_DEPENDENCIES {
        return Err(CheckError::new(DEPENDENCIES_ERROR));
    }
    let mut entries: Vec<DependencyEntry> = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let (path, directory) = match item {
            Value::Object(object) => match (object.get("path"), object.get("directory")) {
                (Some(Value::String(path)), Some(Value::String(directory))) => {
                    (path.as_str(), directory.as_str())
                }
                _ => return Err(CheckError::new(DEPENDENCIES_ERROR)),
            },
            Value::Array(pair) if pair.len() == 2 => match (&pair[0], &pair[1]) {
                (Value::String(path), Value::String(directory)) => {
                    (path.as_str(), directory.as_str())
                }
                _ => return Err(CheckError::new(DEPENDENCIES_ERROR)),
            },
            _ => return Err(CheckError::new(DEPENDENCIES_ERROR)),
        };
        if path.is_empty()
            || directory.is_empty()
            || path.contains('\0')
            || directory.contains('\0')
            || !valid_dependency_path(path)
            || !is_normalized_absolute_directory(directory)
            || directory == os_sep()
            || !seen.insert(path.to_string())
        {
            return Err(CheckError::new(DEPENDENCIES_ERROR));
        }
        entries.push(DependencyEntry {
            path: path.to_string(),
            directory: directory.to_string(),
        });
    }
    Ok(entries)
}

fn validate_dependencies(entries: &[DependencyEntry]) -> Result<(), CheckError> {
    if entries.len() > MAX_CHECK_DEPENDENCIES {
        return Err(CheckError::new(DEPENDENCIES_ERROR));
    }
    let mut seen = BTreeSet::new();
    for entry in entries {
        if entry.path.is_empty()
            || entry.directory.is_empty()
            || entry.path.contains('\0')
            || entry.directory.contains('\0')
            || !valid_dependency_path(&entry.path)
            || !is_normalized_absolute_directory(&entry.directory)
            || entry.directory == os_sep()
            || !seen.insert(entry.path.as_str())
        {
            return Err(CheckError::new(DEPENDENCIES_ERROR));
        }
    }
    Ok(())
}

fn validate_scenario_value(
    value: &Value,
    compare: Compare,
    argv: &[String],
) -> Result<bool, CheckError> {
    if argv.first().map(String::as_str) == Some("nanolize-compiled") {
        return Err(CheckError::new(SCENARIO_COMPILED_ERROR));
    }
    let valid = *value == Value::Bool(true)
        && compare == Compare::Output
        && argv.len() >= 2
        && argv
            .last()
            .is_some_and(|last| last.ends_with(".py") && !last.starts_with('-'));
    if valid {
        Ok(true)
    } else {
        Err(CheckError::new(SCENARIO_ERROR))
    }
}

fn validate_scenario(check: &CheckDefinition) -> Result<(), CheckError> {
    if !check.scenario {
        return Ok(());
    }
    if check.compare != Compare::Output
        || check.argv.len() < 2
        || !check
            .argv
            .last()
            .is_some_and(|last| last.ends_with(".py") && !last.starts_with('-'))
    {
        return Err(CheckError::new(if check.argv.first().map(String::as_str)
            == Some("nanolize-compiled")
        {
            SCENARIO_COMPILED_ERROR
        } else {
            SCENARIO_ERROR
        }));
    }
    Ok(())
}

fn is_es_module_source(name: &str) -> bool {
    const DECLARATIONS: [&str; 3] = [".d.ts", ".d.mts", ".d.cts"];
    const SOURCES: [&str; 8] = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];
    if DECLARATIONS
        .iter()
        .any(|suffix| name.ends_with(suffix) && name.len() > suffix.len())
    {
        return false;
    }
    SOURCES
        .iter()
        .any(|suffix| name.ends_with(suffix) && name.len() > suffix.len())
}

fn is_designed_compiled_source(name: &str) -> bool {
    let prefixed = |prefix: &str, suffix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .is_some_and(|stem| !stem.is_empty())
    };
    for suffix in [".cpp", ".rs"] {
        if prefixed("test_", suffix) || prefixed("scenario_", suffix) || prefixed("bench_", suffix)
        {
            return true;
        }
    }
    if let Some(stem) = name.strip_suffix("_test.go") {
        if !stem.is_empty() {
            return true;
        }
    }
    prefixed("scenario_", ".go") || prefixed("bench_", ".go")
}

fn is_test_source(source: &str) -> bool {
    let name = source.rsplit('/').next().unwrap_or(source);
    if name.len() > ".py".len() && name.ends_with(".py") {
        return true;
    }
    if is_es_module_source(name) {
        return true;
    }
    is_designed_compiled_source(name)
}

/// Pure lexical half of `check_scope.node_source` (filesystem existence of the test path and
/// symlink checks need a repository root and remain for the scope/plan layer).
pub fn validate_node_id(node: &str) -> Result<(), CheckError> {
    if node.is_empty() || node.contains('\0') || node.contains('\\') {
        return Err(CheckError::new(
            "test_nodes must contain repository-local Python node IDs",
        ));
    }
    let source = node.split("::").next().unwrap_or("");
    let has_parent = source.split('/').any(|part| part == "..");
    let absolute = source.starts_with('/') || source.contains(':');
    if absolute || has_parent || !is_test_source(source) {
        return Err(CheckError::new(
            "test_nodes must remain inside the repository and name Python files, or TypeScript or JavaScript files",
        ));
    }
    if node.split("::").any(|part| part.is_empty()) {
        return Err(CheckError::new("test_nodes cannot have empty node selectors"));
    }
    Ok(())
}

fn parse_check_value(value: &Value) -> Result<CheckDefinition, CheckError> {
    let Some(object) = value.as_object() else {
        return Err(CheckError::new(CHECK_FIELDS_ERROR));
    };
    let mut unsupported: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !SUPPORTED_CHECK_FIELDS.contains(key))
        .collect();
    if !unsupported.is_empty() {
        unsupported.sort_unstable();
        return Err(CheckError::new(format!(
            "unsupported check field(s): {}; {CHECK_FIELDS_ERROR}",
            unsupported.join(", ")
        )));
    }
    let name = match object.get("name") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        _ => return Err(CheckError::new(NAME_ERROR)),
    };
    let argv = parse_argv(object.get("argv"))?;
    let compare = match object.get("compare") {
        None => Compare::Exit,
        Some(value) => Compare::parse(value)?,
    };
    let timeout = match object.get("timeout") {
        None => DEFAULT_CHECK_TIMEOUT,
        Some(value) => parse_timeout_value(value)?,
    };
    let scenario = match object.get("scenario") {
        None => false,
        Some(value) => validate_scenario_value(value, compare, &argv)?,
    };
    let stdin = match object.get("stdin") {
        None => None,
        Some(Value::String(text)) => {
            if text.len() > MAX_STDIN_BYTES {
                return Err(CheckError::new(STDIN_ERROR));
            }
            Some(text.clone())
        }
        Some(_) => return Err(CheckError::new(STDIN_ERROR)),
    };
    let inputs = match object.get("inputs") {
        None => None,
        Some(value) => Some(parse_inputs(value)?),
    };
    let runtime = match object.get("runtime") {
        None => None,
        Some(value) => Some(validate_runtime(value)?),
    };
    let env_allowlist = match object.get("env_allowlist") {
        None => None,
        Some(value) => Some(parse_env_allowlist(value)?),
    };
    let env = match object.get("env") {
        None => None,
        Some(value) => Some(parse_env(value)?),
    };
    let gpus = match object.get("gpus") {
        None => None,
        Some(value) => match value {
            Value::Number(number) => match number.as_i64() {
                Some(count) if (0..=i64::from(MAX_CHECK_GPUS)).contains(&count) => {
                    if count == 0 {
                        None
                    } else {
                        Some(count as u32)
                    }
                }
                _ => return Err(CheckError::new(GPUS_ERROR)),
            },
            _ => return Err(CheckError::new(GPUS_ERROR)),
        },
    };
    let network = match object.get("network") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => return Err(CheckError::new(NETWORK_ERROR)),
    };
    let sandbox = match object.get("sandbox") {
        None => None,
        Some(value) => match SandboxMode::parse(value)? {
            SandboxMode::None => Some(SandboxMode::None),
            SandboxMode::Bwrap => None,
        },
    };
    let assets = match object.get("assets") {
        None => None,
        Some(value) => {
            let paths = parse_directory_list(value, ASSETS_ERROR)?;
            if paths.is_empty() {
                None
            } else {
                Some(paths)
            }
        }
    };
    let caches = match object.get("caches") {
        None => None,
        Some(value) => {
            let paths = parse_directory_list(value, CACHES_ERROR)?;
            if paths.is_empty() {
                None
            } else {
                Some(paths)
            }
        }
    };
    let dependencies = match object.get("dependencies") {
        None => None,
        Some(value) => {
            let entries = parse_dependencies(value)?;
            if entries.is_empty() {
                None
            } else {
                Some(entries)
            }
        }
    };
    let role = match object.get("role") {
        None => CheckRole::Original,
        Some(value) => CheckRole::parse(value)?,
    };
    let capabilities = match object.get("capabilities") {
        None => Vec::new(),
        Some(value) => parse_string_list(value, "check capabilities")?,
    };
    let test_nodes = match object.get("test_nodes") {
        None => None,
        Some(value) => {
            let nodes = parse_string_list(value, "test_nodes")?;
            for node in &nodes {
                validate_node_id(node)?;
            }
            Some(nodes)
        }
    };
    let adapts = match object.get("adapts") {
        None => None,
        Some(Value::String(target)) if role == CheckRole::Adapted && !target.is_empty() => {
            Some(target.clone())
        }
        Some(_) => return Err(CheckError::new(ADAPTS_FIELD_ERROR)),
    };
    Ok(CheckDefinition {
        name,
        argv,
        compare,
        timeout,
        stdin,
        inputs,
        role,
        capabilities,
        test_nodes,
        adapts,
        runtime,
        env_allowlist,
        env,
        gpus,
        network,
        sandbox,
        scenario,
        assets,
        caches,
        dependencies,
    })
}

/// Validate a list of already-parsed checks, including unique names and `adapts` references.
///
/// This enforces the manifest-cleaning rules from `capabilities.py`: roles, capabilities,
/// test-node IDs (lexical half), and `adapts` pointing at an `original` check. The scope-audit
/// rule that an adapted check carry `test_nodes` and an `adapts` link, plus filesystem path
/// and capability-membership checks, need the plan/root and stay with the scope-audit layer.
pub fn validate_checks(checks: &[CheckDefinition]) -> Result<(), CheckError> {
    if checks.is_empty() {
        return Err(CheckError::new(CHECKS_LIST_ERROR));
    }
    let mut names = BTreeSet::new();
    for check in checks {
        if check.name.trim().is_empty() || !names.insert(check.name.as_str()) {
            return Err(CheckError::new(NAME_ERROR));
        }
        validate_argv(&check.argv)?;
        validate_timeout(check.timeout)?;
        if let Some(stdin) = &check.stdin {
            if stdin.len() > MAX_STDIN_BYTES {
                return Err(CheckError::new(STDIN_ERROR));
            }
        }
        if let Some(inputs) = &check.inputs {
            validate_inputs(inputs)?;
        }
        if let Some(runtime) = &check.runtime {
            validate_runtime_guard(runtime)?;
        }
        if let Some(allowlist) = &check.env_allowlist {
            validate_env_allowlist(allowlist)?;
        }
        if let Some(env) = &check.env {
            validate_env(env)?;
        }
        if let Some(gpus) = check.gpus {
            if gpus > MAX_CHECK_GPUS {
                return Err(CheckError::new(GPUS_ERROR));
            }
        }
        validate_scenario(check)?;
        if let Some(assets) = &check.assets {
            validate_directory_list(assets, ASSETS_ERROR)?;
        }
        if let Some(caches) = &check.caches {
            validate_directory_list(caches, CACHES_ERROR)?;
        }
        if let Some(dependencies) = &check.dependencies {
            validate_dependencies(dependencies)?;
        }
        validate_string_list(&check.capabilities, "check capabilities")?;
        if let Some(nodes) = &check.test_nodes {
            validate_string_list(nodes, "test_nodes")?;
            for node in nodes {
                validate_node_id(node)?;
            }
        }
        if let Some(target) = &check.adapts {
            if check.role != CheckRole::Adapted || target.is_empty() {
                return Err(CheckError::new(ADAPTS_FIELD_ERROR));
            }
        }
    }
    let originals: BTreeSet<&str> = checks
        .iter()
        .filter(|check| check.role == CheckRole::Original)
        .map(|check| check.name.as_str())
        .collect();
    for check in checks {
        if let Some(target) = &check.adapts {
            if !originals.contains(target.as_str()) {
                return Err(CheckError::new(ADAPTS_REFERENCE_ERROR));
            }
        }
    }
    Ok(())
}

/// Parse and validate a JSON array of check objects.
pub fn parse_checks(value: &Value) -> Result<Vec<CheckDefinition>, CheckError> {
    let Some(items) = value.as_array() else {
        return Err(CheckError::new(CHECKS_LIST_ERROR));
    };
    if items.is_empty() {
        return Err(CheckError::new(CHECKS_LIST_ERROR));
    }
    let mut checks = Vec::with_capacity(items.len());
    for item in items {
        checks.push(parse_check_value(item)?);
    }
    validate_checks(&checks)?;
    Ok(checks)
}

/// Parse a JSON document holding an array of check objects.
pub fn parse_checks_str(text: &str) -> Result<Vec<CheckDefinition>, CheckError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| CheckError::new(format!("invalid checks JSON: {error}")))?;
    parse_checks(&value)
}

/// Result status of one bounded command execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Passed,
    Failed,
    TimedOut,
    OutputLimitExceeded,
    ExecutionFailed,
    OutputIncomplete,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Passed => "passed",
            RunStatus::Failed => "failed",
            RunStatus::TimedOut => "timed_out",
            RunStatus::OutputLimitExceeded => "output_limit_exceeded",
            RunStatus::ExecutionFailed => "execution_failed",
            RunStatus::OutputIncomplete => "output_incomplete",
        }
    }

    pub fn passed(self) -> bool {
        self == RunStatus::Passed
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Lower-case SHA-256 hex digest of arbitrary bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Bounded capture of one output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCapture {
    /// The kept bytes (bounded by the shared output limit).
    pub bytes: Vec<u8>,
    /// Bytes observed on the stream before stopping; equals `bytes.len()` when not truncated.
    pub observed_bytes: u64,
    /// SHA-256 of `bytes` (the kept bytes, matching the Python result's `*_sha256`).
    pub sha256: String,
}

impl StreamCapture {
    pub fn new(bytes: Vec<u8>) -> Self {
        let observed_bytes = bytes.len() as u64;
        Self::from_parts(bytes, observed_bytes)
    }

    fn from_parts(bytes: Vec<u8>, observed_bytes: u64) -> Self {
        let sha256 = sha256_hex(&bytes);
        Self {
            bytes,
            observed_bytes,
            sha256,
        }
    }

    pub fn empty() -> Self {
        Self::from_parts(Vec::new(), 0)
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Lossy UTF-8 text of the kept bytes, as the Python result stores `stdout`/`stderr`.
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.bytes)
    }
}

impl Default for StreamCapture {
    fn default() -> Self {
        Self::empty()
    }
}

/// Outcome of one command execution.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub duration_seconds: f64,
    pub output_truncated: bool,
    pub descendants_held_output: bool,
    pub stdout: StreamCapture,
    pub stderr: StreamCapture,
    pub error: Option<String>,
    /// Explicit notes about enforcement limits applied to this run (for example a sandbox
    /// fallback, dependency staging, or preflight runtime-guard notices). Empty when none.
    pub enforcement_notices: Vec<String>,
}

impl RunResult {
    pub fn stdout_sha256(&self) -> &str {
        &self.stdout.sha256
    }

    pub fn stderr_sha256(&self) -> &str {
        &self.stderr.sha256
    }

    /// Flat JSON result matching the verifier result fields (`_run_process`) without the
    /// still-unwired fields (hash seed, case reports, runtime audit, staging seconds, ...).
    pub fn to_json(&self, name: &str) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), json!(name));
        map.insert("exit_code".to_string(), json!(self.exit_code));
        map.insert("status".to_string(), json!(self.status.as_str()));
        map.insert("stdout".to_string(), json!(self.stdout.text()));
        map.insert("stderr".to_string(), json!(self.stderr.text()));
        map.insert("stdout_sha256".to_string(), json!(self.stdout.sha256));
        map.insert("stderr_sha256".to_string(), json!(self.stderr.sha256));
        map.insert("duration_seconds".to_string(), json!(self.duration_seconds));
        map.insert(
            "output_truncated".to_string(),
            json!(self.output_truncated),
        );
        if self.descendants_held_output {
            map.insert("descendants_held_output".to_string(), Value::Bool(true));
        }
        if let Some(error) = &self.error {
            map.insert("error".to_string(), json!(error));
        }
        if !self.enforcement_notices.is_empty() {
            map.insert(
                "enforcement_notices".to_string(),
                json!(self.enforcement_notices),
            );
        }
        Value::Object(map)
    }
}

/// Execution options for `run_command` and `run_check`.
///
/// `run_check` takes the command's own `argv`, `stdin`, `timeout`, and `compare` from the
/// validated check definition; the remaining fields (working directory, output bound,
/// environment policy, exit grace) come from these options.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub cwd: PathBuf,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub compare: Compare,
    pub output_limit: usize,
    /// `None` inherits the parent environment (minus verifier-internal variables); `Some`
    /// inherits only the named variables that exist in the parent environment.
    pub env_allowlist: Option<Vec<String>>,
    /// Environment overrides applied after the inherited/allowlisted environment.
    pub env: BTreeMap<String, String>,
    pub exit_grace: Duration,
    /// Host GPU count used for the `gpus` preflight. `None` probes `NANOLIZE_HOST_GPUS` and
    /// then `nvidia-smi`; tests and callers may supply a known count.
    pub available_gpus: Option<u32>,
    /// Whether bwrap confinement is available. `None` probes PATH for `bwrap`; callers/tests
    /// may override it.
    pub bwrap_available: Option<bool>,
    /// When true, a check requesting the default `bwrap` sandbox is refused with
    /// `execution_failed` instead of running directly with an enforcement notice.
    pub strict_sandbox: bool,
    /// Optional JSON scenario document path. When `Some` on a check with `scenario == true`,
    /// `run_check` executes `compare_scenario_document` against this file instead of running
    /// the check command directly.
    pub scenario_file: Option<PathBuf>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            stdin: None,
            timeout: Duration::from_secs_f64(DEFAULT_CHECK_TIMEOUT),
            compare: Compare::Exit,
            output_limit: MAX_OUTPUT_BYTES,
            env_allowlist: None,
            env: BTreeMap::new(),
            exit_grace: Duration::from_secs_f64(EXIT_GRACE_SECONDS),
            available_gpus: None,
            bwrap_available: None,
            strict_sandbox: false,
            scenario_file: None,
        }
    }
}

impl RunOptions {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            ..Self::default()
        }
    }

    pub fn with_stdin(mut self, stdin: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(stdin.into());
        self
    }

    pub fn with_stdin_text(mut self, stdin: impl Into<String>) -> Self {
        self.stdin = Some(stdin.into().into_bytes());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_compare(mut self, compare: Compare) -> Self {
        self.compare = compare;
        self
    }

    pub fn with_output_limit(mut self, output_limit: usize) -> Self {
        self.output_limit = output_limit;
        self
    }

    pub fn with_env_allowlist<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.env_allowlist = Some(names.into_iter().map(Into::into).collect());
        self
    }

    pub fn with_env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    pub fn with_exit_grace(mut self, exit_grace: Duration) -> Self {
        self.exit_grace = exit_grace;
        self
    }

    /// Supply a known host GPU count for `gpus` enforcement instead of probing the host.
    pub fn with_available_gpus(mut self, available_gpus: u32) -> Self {
        self.available_gpus = Some(available_gpus);
        self
    }

    /// Supply whether bwrap exists on the host instead of probing PATH.
    pub fn with_bwrap_available(mut self, bwrap_available: bool) -> Self {
        self.bwrap_available = Some(bwrap_available);
        self
    }

    /// Refuse checks requesting the default `bwrap` sandbox when confinement cannot be applied.
    pub fn with_strict_sandbox(mut self, strict_sandbox: bool) -> Self {
        self.strict_sandbox = strict_sandbox;
        self
    }

    /// Supply a recorded JSON scenario document path for `run_check` when `check.scenario == true`.
    pub fn with_scenario_file(mut self, scenario_file: impl Into<PathBuf>) -> Self {
        self.scenario_file = Some(scenario_file.into());
        self
    }
}

#[derive(Debug, Clone, Copy)]
enum StreamKind {
    Stdout,
    Stderr,
}

struct SharedCapture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_observed: u64,
    stderr_observed: u64,
    truncated: bool,
}

impl SharedCapture {
    fn new() -> Self {
        Self {
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_observed: 0,
            stderr_observed: 0,
            truncated: false,
        }
    }

    fn add_observed(&mut self, kind: StreamKind, count: u64) {
        match kind {
            StreamKind::Stdout => self.stdout_observed = self.stdout_observed.saturating_add(count),
            StreamKind::Stderr => self.stderr_observed = self.stderr_observed.saturating_add(count),
        }
    }

    fn extend(&mut self, kind: StreamKind, bytes: &[u8]) {
        match kind {
            StreamKind::Stdout => self.stdout.extend_from_slice(bytes),
            StreamKind::Stderr => self.stderr.extend_from_slice(bytes),
        }
    }
}

struct CaptureSnapshot {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_observed: u64,
    stderr_observed: u64,
    truncated: bool,
}

fn read_stream<R: Read>(
    mut stream: R,
    kind: StreamKind,
    shared: &Arc<Mutex<SharedCapture>>,
    oversized: &Arc<AtomicBool>,
    output_limit: usize,
    stop_on_overflow: bool,
) {
    let mut chunk = [0u8; 65536];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                let overflowed = {
                    let mut capture = match shared.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    capture.add_observed(kind, count as u64);
                    let kept = capture.stdout.len().saturating_add(capture.stderr.len());
                    let remaining = output_limit.saturating_sub(kept);
                    let take = count.min(remaining);
                    capture.extend(kind, &chunk[..take]);
                    if take < count {
                        capture.truncated = true;
                        stop_on_overflow
                    } else {
                        false
                    }
                };
                if overflowed {
                    oversized.store(true, Ordering::SeqCst);
                    // Closing this read end makes a still-writing process hit a broken pipe
                    // until the parent kills it; exit-only checks keep draining meanwhile.
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn round_seconds(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10_000.0).round() / 10_000.0
}

fn execution_failed_result(duration: Duration, message: String) -> RunResult {
    RunResult {
        status: RunStatus::ExecutionFailed,
        exit_code: None,
        duration_seconds: round_seconds(duration),
        output_truncated: false,
        descendants_held_output: false,
        stdout: StreamCapture::empty(),
        stderr: StreamCapture::empty(),
        error: Some(message),
        enforcement_notices: Vec::new(),
    }
}

/// A preflight refusal: the command was not spawned because an enforced constraint failed.
fn refusal_result(message: impl Into<String>) -> RunResult {
    execution_failed_result(Duration::ZERO, message.into())
}

/// Run an explicit argv directly (never through a shell) with bounded capture and timeout.
///
/// See `RunOptions` for the environment, stdin, timeout and output semantics. On timeout or
/// (for output checks) output overflow, the direct child process is killed; if descendants
/// keep its output pipes open, readers get `exit_grace` to finish and the result is returned
/// with `descendants_held_output` rather than waiting past the bound.
pub fn run_command(argv: &[String], options: &RunOptions) -> RunResult {
    if argv.is_empty() || argv[0].is_empty() {
        return execution_failed_result(Duration::ZERO, ARGV_ERROR.to_string());
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command.current_dir(&options.cwd);
    command.stdin(if options.stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    if let Some(allowlist) = &options.env_allowlist {
        command.env_clear();
        for name in allowlist {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    for (name, value) in &options.env {
        command.env(name, value);
    }
    // Verifier-internal variables are never inherited and cannot be set by a check's env.
    for name in VERIFIER_ENV_NAMES {
        command.env_remove(name);
    }

    let started = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return execution_failed_result(
                started.elapsed(),
                format!("{:?}: {error}", error.kind()),
            );
        }
    };
    let deadline = started + options.timeout;
    let stop_on_overflow = options.compare == Compare::Output;

    let shared = Arc::new(Mutex::new(SharedCapture::new()));
    let oversized = Arc::new(AtomicBool::new(false));

    let stdout_thread = {
        let stream = match child.stdout.take() {
            Some(stream) => stream,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return execution_failed_result(
                    started.elapsed(),
                    "stdout pipe was not captured".to_string(),
                );
            }
        };
        let state = Arc::clone(&shared);
        let flag = Arc::clone(&oversized);
        let limit = options.output_limit;
        thread::spawn(move || {
            read_stream(
                stream,
                StreamKind::Stdout,
                &state,
                &flag,
                limit,
                stop_on_overflow,
            );
        })
    };
    let stderr_thread = {
        let stream = match child.stderr.take() {
            Some(stream) => stream,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return execution_failed_result(
                    started.elapsed(),
                    "stderr pipe was not captured".to_string(),
                );
            }
        };
        let state = Arc::clone(&shared);
        let flag = Arc::clone(&oversized);
        let limit = options.output_limit;
        thread::spawn(move || {
            read_stream(
                stream,
                StreamKind::Stderr,
                &state,
                &flag,
                limit,
                stop_on_overflow,
            );
        })
    };
    let stdin_thread: Option<JoinHandle<()>> = match (&options.stdin, child.stdin.take()) {
        (Some(data), Some(mut sink)) => {
            let data = data.clone();
            Some(thread::spawn(move || {
                let _ = sink.write_all(&data);
                let _ = sink.flush();
            }))
        }
        _ => None,
    };

    let mut exit_status: Option<ExitStatus> = None;
    let mut exited_at: Option<Instant> = None;
    let mut timed_out = false;
    let mut wait_error: Option<String> = None;
    let mut descendants_held_output = false;

    loop {
        if oversized.load(Ordering::SeqCst) {
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_status = Some(status);
                exited_at = Some(Instant::now());
                break;
            }
            Ok(None) => {}
            Err(error) => {
                wait_error = Some(format!("{:?}: {error}", error.kind()));
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(Duration::from_millis(5).min(remaining));
    }

    let exited_early = exited_at.is_some();
    if !exited_early && wait_error.is_none() {
        let _ = child.kill();
        match child.wait() {
            Ok(status) => exit_status = Some(status),
            Err(error) => wait_error = Some(format!("{:?}: {error}", error.kind())),
        }
    }

    let readers_until = if let Some(at) = exited_at {
        if timed_out || wait_error.is_some() {
            Instant::now() + options.exit_grace
        } else {
            let now = Instant::now();
            (at + options.exit_grace).min(deadline.max(now))
        }
    } else {
        Instant::now() + options.exit_grace
    };
    loop {
        if stdout_thread.is_finished() && stderr_thread.is_finished() {
            break;
        }
        let now = Instant::now();
        if now >= readers_until {
            descendants_held_output = true;
            break;
        }
        thread::sleep(Duration::from_millis(5).min(readers_until - now));
    }

    let readers_done = stdout_thread.is_finished() && stderr_thread.is_finished();
    if readers_done {
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
    } else {
        // Descendants still hold an output pipe. Returning keeps the check bounded; the
        // reader threads detach and only finish once those descendants close the pipe.
        drop(stdout_thread);
        drop(stderr_thread);
    }
    if let Some(handle) = stdin_thread {
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            drop(handle);
        }
    }

    let snapshot = {
        let capture = match shared.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        CaptureSnapshot {
            stdout: capture.stdout.clone(),
            stderr: capture.stderr.clone(),
            stdout_observed: capture.stdout_observed,
            stderr_observed: capture.stderr_observed,
            truncated: capture.truncated,
        }
    };
    let duration = round_seconds(started.elapsed());
    let status = if wait_error.is_some() {
        RunStatus::ExecutionFailed
    } else if timed_out {
        RunStatus::TimedOut
    } else if options.compare == Compare::Output && snapshot.truncated {
        RunStatus::OutputLimitExceeded
    } else {
        match exit_status.and_then(|status| status.code()) {
            Some(0) => {
                if descendants_held_output && options.compare == Compare::Output {
                    RunStatus::OutputIncomplete
                } else {
                    RunStatus::Passed
                }
            }
            _ => RunStatus::Failed,
        }
    };
    let exit_code = if wait_error.is_some() {
        None
    } else {
        exit_status.and_then(|status| status.code())
    };
    RunResult {
        status,
        exit_code,
        duration_seconds: duration,
        output_truncated: snapshot.truncated,
        descendants_held_output,
        stdout: StreamCapture::from_parts(snapshot.stdout, snapshot.stdout_observed),
        stderr: StreamCapture::from_parts(snapshot.stderr, snapshot.stderr_observed),
        error: wait_error,
        enforcement_notices: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Enforcement helpers: host probes, dependency lending, runtime guard preflight
// ---------------------------------------------------------------------------

/// Result of probing host GPUs for a `gpus` check declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostGpuInfo {
    pub count: u32,
    pub devices: Vec<String>,
    /// How the count was obtained (`environment:NANOLIZE_HOST_GPUS`, `nvidia-smi`, or why it
    /// could not be probed).
    pub probe: String,
}

/// Parse `NANOLIZE_HOST_GPUS` when an operator wants to override device detection.
fn env_gpu_override() -> Option<u32> {
    let value = std::env::var("NANOLIZE_HOST_GPUS").ok()?;
    value.trim().parse::<u32>().ok()
}

/// Run a small bounded probe command and return its stdout when it exits successfully in time.
fn probe_command_output(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    if buffer.len() < 64 * 1024 {
                        let take = count.min(64 * 1024 - buffer.len());
                        buffer.extend_from_slice(&chunk[..take]);
                    }
                    if buffer.len() >= 64 * 1024 {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        buffer
    });
    let deadline = Instant::now() + timeout;
    let mut success = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                success = status.success();
                break;
            }
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let data = reader.join().unwrap_or_default();
    if success {
        Some(String::from_utf8_lossy(&data).into_owned())
    } else {
        None
    }
}

/// Probe the host GPU inventory. Honors `NANOLIZE_HOST_GPUS` when it parses as an unsigned
/// integer; otherwise asks `nvidia-smi` (bounded to 5 seconds) and reports device names.
/// A failed probe means zero available NVIDIA GPUs; non-NVIDIA accelerators are not probed.
pub fn detect_host_gpus() -> HostGpuInfo {
    if let Some(count) = env_gpu_override() {
        return HostGpuInfo {
            count,
            devices: Vec::new(),
            probe: "environment:NANOLIZE_HOST_GPUS".to_string(),
        };
    }
    let args = ["--query-gpu=name", "--format=csv,noheader"];
    let output = probe_command_output("nvidia-smi", &args, Duration::from_secs(5))
        .or_else(|| probe_command_output("nvidia-smi.exe", &args, Duration::from_secs(5)));
    match output {
        Some(text) => {
            let devices: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
            HostGpuInfo {
                count: devices.len() as u32,
                devices,
                probe: "nvidia-smi".to_string(),
            }
        }
        None => HostGpuInfo {
            count: 0,
            devices: Vec::new(),
            probe: "nvidia-smi unavailable".to_string(),
        },
    }
}

/// Locate a `bwrap` executable on PATH, if any. Native wrapping is not implemented yet; this
/// probe only distinguishes an unavailable sandbox from an unimplemented one.
pub fn detect_bwrap() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for name in if cfg!(windows) {
            ["bwrap.exe", "bwrap"].as_slice()
        } else {
            ["bwrap"].as_slice()
        } {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// One dependency directory copied into the per-run staging root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LentDependency {
    /// Repository-relative path the check expects the directory at (for example `node_modules`).
    pub path: String,
    /// Absolute source directory from `DependencyEntry.directory`.
    pub source: PathBuf,
    /// Copied directory inside the private staging root.
    pub staged: PathBuf,
}

/// Per-run private copy of a check's lent dependency directories. Dropping it removes the
/// staging root. This validates and copies; it does not bind-mount into a working tree.
#[derive(Debug)]
pub struct LentDependencies {
    root: PathBuf,
    entries: Vec<LentDependency>,
}

impl LentDependencies {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entries(&self) -> &[LentDependency] {
        &self.entries
    }
}

impl Drop for LentDependencies {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

static DEPENDENCY_LEND_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_LEND_ENTRIES: usize = 200_000;
const MAX_LEND_DEPTH: usize = 64;

fn copy_dependency_tree(
    source: &Path,
    target: &Path,
    depth: usize,
    count: &mut usize,
) -> Result<(), CheckError> {
    if depth > MAX_LEND_DEPTH {
        return Err(CheckError::new(format!(
            "dependency directory is nested too deeply: {}",
            source.display()
        )));
    }
    let meta = std::fs::symlink_metadata(source).map_err(|error| {
        CheckError::new(format!(
            "Cannot read dependency directory {}: {error}",
            source.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(CheckError::new(format!(
            "dependency directory contains a symbolic link: {}",
            source.display()
        )));
    }
    if meta.is_dir() {
        std::fs::create_dir_all(target).map_err(|error| {
            CheckError::new(format!(
                "Cannot create staged dependency directory {}: {error}",
                target.display()
            ))
        })?;
        let entries = std::fs::read_dir(source).map_err(|error| {
            CheckError::new(format!(
                "Cannot read dependency directory {}: {error}",
                source.display()
            ))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                CheckError::new(format!(
                    "Cannot read dependency directory {}: {error}",
                    source.display()
                ))
            })?;
            *count += 1;
            if *count > MAX_LEND_ENTRIES {
                return Err(CheckError::new(format!(
                    "dependency directory holds more than {MAX_LEND_ENTRIES} entries: {}",
                    source.display()
                )));
            }
            copy_dependency_tree(
                &entry.path(),
                &target.join(entry.file_name()),
                depth + 1,
                count,
            )?;
        }
    } else if meta.is_file() {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                CheckError::new(format!(
                    "Cannot create staged dependency directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        std::fs::copy(source, target).map_err(|error| {
            CheckError::new(format!(
                "Cannot copy dependency file {}: {error}",
                source.display()
            ))
        })?;
    } else {
        return Err(CheckError::new(format!(
            "dependency directory contains an unsupported file type: {}",
            source.display()
        )));
    }
    Ok(())
}

/// Validate `dependencies` entries and copy each source directory into a unique private
/// temporary staging directory (`<temp>/subnano-deps-<pid>-<nanos>-<n>/<entry.path>`).
///
/// Errors when an entry is malformed, its source is missing/not a directory/is a symlink, or
/// a nested symlink, unsupported file type, depth limit, or entry-count limit is hit. The
/// staging directory is removed when the returned guard is dropped.
pub fn prepare_dependencies(entries: &[DependencyEntry]) -> Result<LentDependencies, CheckError> {
    validate_dependencies(entries)?;
    if entries.is_empty() {
        return Err(CheckError::new(
            "dependencies must contain at least one entry to prepare",
        ));
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = DEPENDENCY_LEND_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "subnano-deps-{}-{nanos}-{sequence}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).map_err(|error| {
        CheckError::new(format!(
            "Cannot create dependency staging directory {}: {error}",
            root.display()
        ))
    })?;
    let prepared: Result<Vec<LentDependency>, CheckError> = (|| {
        let mut lent = Vec::with_capacity(entries.len());
        let mut count = 0usize;
        for entry in entries {
            let source = PathBuf::from(&entry.directory);
            let meta = std::fs::symlink_metadata(&source).map_err(|_| {
                CheckError::new(format!(
                    "dependency directory does not exist or is not a directory: {}",
                    entry.directory
                ))
            })?;
            if meta.file_type().is_symlink() {
                return Err(CheckError::new(format!(
                    "dependency directory must not be a symbolic link: {}",
                    entry.directory
                )));
            }
            if !meta.is_dir() {
                return Err(CheckError::new(format!(
                    "dependency directory does not exist or is not a directory: {}",
                    entry.directory
                )));
            }
            let mut staged = root.clone();
            for segment in entry.path.split('/') {
                if segment.is_empty() || segment == "." || segment == ".." || segment == ".git" {
                    return Err(CheckError::new(format!(
                        "dependencies entry path is not safe: {}",
                        entry.path
                    )));
                }
                staged.push(segment);
            }
            copy_dependency_tree(&source, &staged, 0, &mut count)?;
            lent.push(LentDependency {
                path: entry.path.clone(),
                source,
                staged,
            });
        }
        Ok(lent)
    })();
    match prepared {
        Ok(lent) => Ok(LentDependencies { root, entries: lent }),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&root);
            Err(error)
        }
    }
}

/// Whether `program` names a Python interpreter command: `py`, or `python` optionally followed
/// by a version (`python3`, `python3.11`), case-insensitively, with an optional `.exe` suffix.
pub fn is_python_interpreter(program: &str) -> bool {
    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if name == "py" {
        return true;
    }
    match name.strip_prefix("python") {
        Some(rest) => {
            rest.is_empty()
                || (rest
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ch == '.')
                    && !rest.ends_with('.'))
        }
        None => false,
    }
}

/// Result of the preflight runtime provenance guard scan (no in-process import interception).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeAuditReport {
    pub interpreter: String,
    pub files_scanned: u64,
    pub modules_present: BTreeMap<String, bool>,
    pub forbidden_found: Vec<String>,
    pub limited: bool,
    pub notices: Vec<String>,
}

const MAX_RUNTIME_SCAN_FILES: usize = 20_000;
const MAX_RUNTIME_SCAN_DEPTH: usize = 24;

struct RuntimeScanState<'a> {
    modules: &'a [String],
    modules_present: BTreeMap<String, bool>,
    forbidden: &'a [String],
    forbidden_found: Vec<String>,
    files_scanned: u64,
    limited: bool,
    notices: Vec<String>,
}

impl RuntimeScanState<'_> {
    fn mark_modules(&mut self, relative: &str) {
        for module in self.modules {
            let module_path = module.replace('.', "/");
            if relative == format!("{module_path}.py")
                || relative.starts_with(&format!("{module_path}/"))
            {
                if let Some(flag) = self.modules_present.get_mut(module) {
                    *flag = true;
                }
            }
        }
    }

    fn check_native_extension(&mut self, relative: &str) {
        let mut parts: Vec<&str> = relative.split('/').collect();
        let Some(file) = parts.pop() else {
            return;
        };
        let stem = if let Some(stem) = file.strip_suffix(".pyd") {
            stem
        } else if let Some(stem) = file.strip_suffix(".so") {
            stem
        } else {
            return;
        };
        let base = stem.split('.').next().unwrap_or("");
        if base.is_empty() {
            return;
        }
        if base != "__init__" {
            parts.push(base);
        }
        if parts.is_empty() {
            return;
        }
        let dotted = parts.join(".");
        for forbidden in self.forbidden {
            if dotted == *forbidden || dotted.starts_with(&format!("{forbidden}.")) {
                let entry = format!("{relative} ({dotted})");
                if !self.forbidden_found.contains(&entry) {
                    self.forbidden_found.push(entry);
                }
            }
        }
    }

    fn walk(&mut self, directory: &Path, prefix: &str, depth: usize) -> Result<(), CheckError> {
        if depth > MAX_RUNTIME_SCAN_DEPTH {
            if !self.limited {
                self.limited = true;
                self.notices.push(format!(
                    "runtime guard scan stopped at depth limit {MAX_RUNTIME_SCAN_DEPTH}"
                ));
            }
            return Ok(());
        }
        let entries = std::fs::read_dir(directory).map_err(|error| {
            CheckError::new(format!(
                "Cannot scan runtime allowed root directory {}: {error}",
                directory.display()
            ))
        })?;
        for entry in entries {
            if self.limited {
                return Ok(());
            }
            let entry = entry.map_err(|error| {
                CheckError::new(format!(
                    "Cannot scan runtime allowed root directory {}: {error}",
                    directory.display()
                ))
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let meta = std::fs::symlink_metadata(entry.path()).map_err(|error| {
                CheckError::new(format!(
                    "Cannot inspect runtime guard entry {}: {error}",
                    entry.path().display()
                ))
            })?;
            if meta.file_type().is_symlink() {
                self.notices.push(format!(
                    "runtime guard scan skipped symbolic link: {relative}"
                ));
                continue;
            }
            if meta.is_dir() {
                self.walk(&entry.path(), &relative, depth + 1)?;
            } else if meta.is_file() {
                self.files_scanned += 1;
                if self.files_scanned as usize > MAX_RUNTIME_SCAN_FILES {
                    self.limited = true;
                    self.notices.push(format!(
                        "runtime guard scan truncated after {MAX_RUNTIME_SCAN_FILES} files"
                    ));
                    return Ok(());
                }
                self.mark_modules(&relative);
                self.check_native_extension(&relative);
            }
        }
        Ok(())
    }
}

fn interpreter_has_path_component(program: &str) -> bool {
    program.contains('/') || program.contains('\\') || Path::new(program).is_absolute()
}

fn validate_interpreter_path(program: &str, cwd: &Path) -> Result<(), CheckError> {
    if !interpreter_has_path_component(program) {
        return Ok(());
    }
    let candidate = if Path::new(program).is_absolute() {
        PathBuf::from(program)
    } else {
        cwd.join(program)
    };
    match std::fs::metadata(&candidate) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(CheckError::new(format!(
            "runtime guard Python interpreter is not a file: {program:?}"
        ))),
        Err(_) => Err(CheckError::new(format!(
            "runtime guard Python interpreter does not exist: {program:?}"
        ))),
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

/// Validate declared `assets` or `caches` directories for a check: each path must exist, be a
/// real directory and not be a symbolic link. No environment variable is read.
pub fn validate_declared_directories(paths: &[String], label: &str) -> Result<(), CheckError> {
    for path in paths {
        if path.is_empty() || path.contains('\0') {
            return Err(CheckError::new(format!(
                "{label} directory path is invalid: {path:?}"
            )));
        }
        let meta = std::fs::symlink_metadata(path).map_err(|_| {
            CheckError::new(format!(
                "{label} directory does not exist or is not accessible: {path}"
            ))
        })?;
        if meta.file_type().is_symlink() {
            return Err(CheckError::new(format!(
                "{label} directory must not be a symbolic link: {path}"
            )));
        }
        if !meta.is_dir() {
            return Err(CheckError::new(format!(
                "{label} directory does not exist or is not a directory: {path}"
            )));
        }
    }
    Ok(())
}

/// Preflight runtime provenance guard: check that the check's command is a Python interpreter
/// (and that a path-like interpreter exists as a file), then scan each declared allowed root
/// (normalized, deduplicated, bounded to 20,000 files and depth 24, symlinks skipped) for
/// native extension artifacts matching `forbid_native_modules` and record whether declared
/// modules appear as Python sources. This is a preflight filesystem check; it does not hook
/// Python's import machinery at runtime.
pub fn audit_runtime_guard(
    check: &CheckDefinition,
    runtime: &RuntimeGuard,
    cwd: &Path,
) -> Result<RuntimeAuditReport, CheckError> {
    validate_runtime_guard(runtime)?;
    let interpreter = check.argv.first().cloned().unwrap_or_default();
    if !is_python_interpreter(&interpreter) {
        return Err(CheckError::new(format!(
            "runtime guard requires a Python interpreter command, found {interpreter:?}"
        )));
    }
    validate_interpreter_path(&interpreter, cwd)?;
    let mut state = RuntimeScanState {
        modules: &runtime.modules,
        modules_present: runtime
            .modules
            .iter()
            .map(|module| (module.clone(), false))
            .collect(),
        forbidden: &runtime.forbid_native_modules,
        forbidden_found: Vec::new(),
        files_scanned: 0,
        limited: false,
        notices: Vec::new(),
    };
    let mut pending_roots: Vec<(PathBuf, PathBuf, String)> = Vec::new();
    let mut seen_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for root in &runtime.allowed_roots {
        let joined = if Path::new(root).is_absolute() {
            PathBuf::from(root)
        } else {
            cwd.join(root)
        };
        let candidate = normalize_lexical_path(&joined);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(CheckError::new(format!(
                    "runtime allowed_root must not be a symbolic link: {root}"
                )));
            }
            Ok(meta) if meta.is_dir() => {
                let identity =
                    std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
                if !seen_roots.insert(identity.clone()) {
                    state.notices.push(format!(
                        "runtime allowed_root listed more than once: {root}"
                    ));
                    continue;
                }
                pending_roots.push((candidate, identity, root.clone()));
            }
            _ => state.notices.push(format!(
                "runtime allowed_root is missing or not a directory: {root}"
            )),
        }
    }
    // Scan shallow roots first so a nested root is not counted twice regardless of input order.
    pending_roots.sort_by(|left, right| {
        left.1
            .components()
            .count()
            .cmp(&right.1.components().count())
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut roots: Vec<PathBuf> = Vec::with_capacity(pending_roots.len());
    let mut kept_identities: Vec<PathBuf> = Vec::with_capacity(pending_roots.len());
    for (candidate, identity, original) in pending_roots {
        let covered_by_existing = kept_identities.iter().any(|existing| {
            identity.starts_with(existing) || candidate.starts_with(existing)
        });
        if covered_by_existing {
            state.notices.push(format!(
                "runtime allowed_root is already covered by another root: {original}"
            ));
            continue;
        }
        kept_identities.push(identity);
        roots.push(candidate);
    }
    for root in &roots {
        state.walk(root, "", 0)?;
        if state.limited {
            break;
        }
    }
    let missing: Vec<&String> = state
        .modules_present
        .iter()
        .filter(|(_, present)| !**present)
        .map(|(module, _)| module)
        .collect();
    if !missing.is_empty() {
        state.notices.push(format!(
            "runtime guard scan did not find declared module(s) under allowed roots: {}",
            missing
                .iter()
                .map(|module| module.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(RuntimeAuditReport {
        interpreter,
        files_scanned: state.files_scanned,
        modules_present: state.modules_present,
        forbidden_found: state.forbidden_found,
        limited: state.limited,
        notices: state.notices,
    })
}

/// Run a validated check definition with its own argv, stdin, timeout, compare mode, and
/// check-level environment policy.
///
/// `options` supplies the working tree, output bound, environment policy, and exit grace;
/// its `stdin`, `timeout`, and `compare` fields are replaced by the check's validated values.
/// A check-level `env_allowlist` replaces `options.env_allowlist`, and a check-level `env`
/// is applied as overrides on top of `options.env` (check values win on collision).
///
/// Preflight enforcement (see module docs): `network: false` and insufficient `gpus` refuse
/// execution (`execution_failed`) before spawning; the default `bwrap` sandbox runs directly
/// with an `enforcement_notices` entry or refuses under `strict_sandbox`; `assets` and
/// `caches` directories are validated (missing/non-directory/symlink refuses) and valid paths
/// are recorded as notices without mounting; `scenario` records a direct-run notice;
/// `dependencies` are validated and copied to a private per-run staging directory; `runtime`
/// runs the Python interpreter-existence/forbidden-native preflight scan.
pub fn run_check(check: &CheckDefinition, options: &RunOptions) -> RunResult {
    if check.network == Some(false) {
        return refusal_result(
            "network: false requires OS network isolation, which this native verifier does not provide; refusing to run the check unconfined",
        );
    }
    if let Some(required) = check.gpus {
        let available = options
            .available_gpus
            .unwrap_or_else(|| detect_host_gpus().count);
        if required > available {
            return refusal_result(format!(
                "gpus: check requests {required} GPU(s), but this host provides {available}"
            ));
        }
    }
    let mut notices: Vec<String> = Vec::new();
    if let Some(required) = check.gpus.filter(|required| *required > 0) {
        let available = options
            .available_gpus
            .unwrap_or_else(|| detect_host_gpus().count);
        notices.push(format!(
            "gpus: check requests {required} GPU(s); host reports {available}; no GPU device isolation is applied"
        ));
    }
    if check.sandbox.is_none() {
        let bwrap_available = options
            .bwrap_available
            .unwrap_or_else(|| detect_bwrap().is_some());
        if options.strict_sandbox {
            let message = if bwrap_available {
                "sandbox: bwrap was requested but native bwrap confinement is not implemented; strict sandbox policy refuses to run the check unconfined"
            } else {
                "sandbox: bwrap was requested but bwrap is unavailable on this host; strict sandbox policy refuses to run the check unconfined"
            };
            return refusal_result(message);
        }
        notices.push(if bwrap_available {
            "sandbox: bwrap was requested but native bwrap confinement is not implemented; ran directly without OS confinement".to_string()
        } else {
            "sandbox: bwrap was requested but bwrap is unavailable on this host; ran directly without OS confinement".to_string()
        });
    }
    if let Some(assets) = &check.assets {
        match validate_declared_directories(assets, "assets") {
            Ok(()) => notices.push(format!(
                "assets: validated {} declared directory path(s); not mounted into the working tree",
                assets.len()
            )),
            Err(error) => return refusal_result(format!("assets: {}", error.message())),
        }
    }
    if let Some(caches) = &check.caches {
        match validate_declared_directories(caches, "caches") {
            Ok(()) => notices.push(format!(
                "caches: validated {} declared directory path(s); not mounted into the working tree",
                caches.len()
            )),
            Err(error) => return refusal_result(format!("caches: {}", error.message())),
        }
    }
    if check.scenario && options.scenario_file.is_none() {
        notices.push(
            "scenario: scenario metadata is validated but no separate scenario harness is applied; the command runs directly with output comparison"
                .to_string(),
        );
    }
    let _lending = match &check.dependencies {
        Some(entries) => match prepare_dependencies(entries) {
            Ok(lending) => {
                notices.push(format!(
                    "dependencies: staged {} lent {} in a private temporary directory; not mounted into the working tree",
                    lending.entries().len(),
                    if lending.entries().len() == 1 {
                        "directory"
                    } else {
                        "directories"
                    }
                ));
                Some(lending)
            }
            Err(error) => {
                return refusal_result(format!("dependencies: {}", error.message()));
            }
        },
        None => None,
    };
    if let Some(runtime) = &check.runtime {
        match audit_runtime_guard(check, runtime, &options.cwd) {
            Ok(report) => {
                if !report.forbidden_found.is_empty() {
                    return refusal_result(format!(
                        "runtime provenance guard refused: forbidden native module artifact(s) found: {}",
                        report.forbidden_found.join(", ")
                    ));
                }
                notices.extend(report.notices);
            }
            Err(error) => {
                return refusal_result(format!("runtime: {}", error.message()));
            }
        }
    }
    if check.scenario {
        if let Some(scenario_path) = &options.scenario_file {
            let started = Instant::now();
            match compare_scenario_document(scenario_path, &options.cwd) {
                Ok(report) => {
                    notices.push(format!(
                        "scenario: executed JSON scenario comparison against {} ({})",
                        scenario_path.display(),
                        report.status
                    ));
                    let payload = match serde_json::to_vec(&report) {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            let mut failed = refusal_result(format!(
                                "scenario: failed to serialize report: {error}"
                            ));
                            failed.enforcement_notices = notices;
                            return failed;
                        }
                    };
                    return RunResult {
                        status: if report.passed {
                            RunStatus::Passed
                        } else {
                            RunStatus::Failed
                        },
                        exit_code: Some(if report.passed { 0 } else { 1 }),
                        duration_seconds: round_seconds(started.elapsed()),
                        output_truncated: false,
                        descendants_held_output: false,
                        stdout: StreamCapture::new(payload),
                        stderr: StreamCapture::empty(),
                        error: if report.passed {
                            None
                        } else {
                            Some(format!(
                                "scenario: {}/{} case(s) regressed",
                                report.failed_cases, report.total
                            ))
                        },
                        enforcement_notices: notices,
                    };
                }
                Err(error) => {
                    let mut refused = refusal_result(format!("scenario: {}", error.message()));
                    refused.enforcement_notices = notices;
                    return refused;
                }
            }
        }
    }
    let mut resolved = options.clone();
    resolved.stdin = check
        .stdin
        .as_ref()
        .map(|text| text.as_bytes().to_vec());
    resolved.timeout = check.timeout_duration();
    resolved.compare = check.compare;
    if let Some(allowlist) = &check.env_allowlist {
        resolved.env_allowlist = Some(allowlist.clone());
    }
    if let Some(env) = &check.env {
        for (name, value) in env {
            resolved.env.insert(name.clone(), value.clone());
        }
    }
    let mut result = run_command(&check.argv, &resolved);
    result.enforcement_notices.extend(notices);
    result
}

/// Compare a recorded JSON scenario document through the native `crate::runners` scenario
/// runner (`load_scenarios_file` + `compare_scenarios`), returning its report or a validation/
/// execution error. When `RunOptions::scenario_file` is set on a check with `scenario == true`,
/// `run_check` delegates to this helper automatically.
pub fn compare_scenario_document(
    baseline_path: &Path,
    base_dir: &Path,
) -> Result<crate::runners::ScenarioReport, CheckError> {
    let document = crate::runners::load_scenarios_file(baseline_path)
        .map_err(|error| CheckError::new(format!("{error:#}")))?;
    crate::runners::compare_scenarios(&document, base_dir)
        .map_err(|error| CheckError::new(format!("{error:#}")))
}

/// Parse current and baseline JUnit XML files and compare case outcomes through the native
/// `crate::runners` JUnit helpers (`parse_junit_xml`, `summarize_junit_cases`, and
/// `compare_junit_baseline`), returning a structured JSON report.
pub fn run_junit_check(xml_path: &Path, baseline_xml_path: &Path) -> anyhow::Result<Value> {
    use anyhow::Context;

    let current_xml = std::fs::read_to_string(xml_path)
        .with_context(|| format!("reading JUnit XML report {}", xml_path.display()))?;
    let baseline_xml = std::fs::read_to_string(baseline_xml_path).with_context(|| {
        format!(
            "reading baseline JUnit XML report {}",
            baseline_xml_path.display()
        )
    })?;
    let current_cases = crate::runners::parse_junit_xml(&current_xml)
        .with_context(|| format!("parsing JUnit XML report {}", xml_path.display()))?;
    let baseline_cases = crate::runners::parse_junit_xml(&baseline_xml).with_context(|| {
        format!(
            "parsing baseline JUnit XML report {}",
            baseline_xml_path.display()
        )
    })?;
    let current_summary = crate::runners::summarize_junit_cases(&current_cases);
    let baseline_summary = crate::runners::summarize_junit_cases(&baseline_cases);
    let comparison = crate::runners::compare_junit_baseline(&baseline_cases, &current_cases);
    let status = if comparison.passed {
        "passed"
    } else {
        "regressed"
    };
    Ok(json!({
        "passed": comparison.passed,
        "status": status,
        "xml_path": xml_path.display().to_string(),
        "baseline_xml_path": baseline_xml_path.display().to_string(),
        "baseline_summary": baseline_summary,
        "current_summary": current_summary,
        "comparison": comparison,
    }))
}

/// One repeated run's record, mirroring `verification._repeat_record`.
#[derive(Debug, Clone, PartialEq)]
pub struct RepeatRecord {
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    pub duration_seconds: f64,
    /// What differed from the first run: `status`, `exit_code`, and for output checks
    /// `stdout`/`stderr`; empty when the observation matched.
    pub differs: Vec<String>,
}

impl RepeatRecord {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("status".to_string(), json!(self.status.as_str()));
        map.insert("exit_code".to_string(), json!(self.exit_code));
        map.insert("stdout_sha256".to_string(), json!(self.stdout_sha256));
        map.insert("stderr_sha256".to_string(), json!(self.stderr_sha256));
        map.insert("duration_seconds".to_string(), json!(self.duration_seconds));
        if !self.differs.is_empty() {
            map.insert("differs".to_string(), json!(self.differs));
        }
        Value::Object(map)
    }
}

/// What one repeated run is compared with the first by.
pub fn repeat_record(compare: Compare, first: &RunResult, repeat: &RunResult) -> RepeatRecord {
    let mut differs = Vec::new();
    if repeat.status != first.status {
        differs.push("status".to_string());
    }
    if repeat.exit_code != first.exit_code {
        differs.push("exit_code".to_string());
    }
    if compare == Compare::Output {
        if repeat.stdout.sha256 != first.stdout.sha256 {
            differs.push("stdout".to_string());
        }
        if repeat.stderr.sha256 != first.stderr.sha256 {
            differs.push("stderr".to_string());
        }
    }
    RepeatRecord {
        status: repeat.status,
        exit_code: repeat.exit_code,
        stdout_sha256: repeat.stdout.sha256.clone(),
        stderr_sha256: repeat.stderr.sha256.clone(),
        duration_seconds: repeat.duration_seconds,
        differs,
    }
}

/// Stability report mirroring `verification._repeat_stability`.
#[derive(Debug, Clone, PartialEq)]
pub struct StabilityReport {
    /// Total runs, including the first.
    pub runs: usize,
    pub exit_stable: bool,
    pub output_stable: bool,
    pub first: RunResult,
    /// The last run (the first run when `runs == 1`).
    pub repeat: RunResult,
    /// One record per repeated run, in order (`runs - 1` entries).
    pub repeats: Vec<RepeatRecord>,
}

impl StabilityReport {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("runs".to_string(), json!(self.runs));
        map.insert("exit_stable".to_string(), json!(self.exit_stable));
        map.insert("output_stable".to_string(), json!(self.output_stable));
        let mut repeat = Map::new();
        repeat.insert("status".to_string(), json!(self.repeat.status.as_str()));
        repeat.insert("exit_code".to_string(), json!(self.repeat.exit_code));
        repeat.insert(
            "stdout_sha256".to_string(),
            json!(self.repeat.stdout.sha256),
        );
        repeat.insert(
            "stderr_sha256".to_string(),
            json!(self.repeat.stderr.sha256),
        );
        repeat.insert(
            "duration_seconds".to_string(),
            json!(self.repeat.duration_seconds),
        );
        map.insert("repeat".to_string(), Value::Object(repeat));
        map.insert(
            "repeats".to_string(),
            Value::Array(self.repeats.iter().map(RepeatRecord::to_json).collect()),
        );
        Value::Object(map)
    }
}

/// Compare a first run with its repeated runs, mirroring the engine's stability rules:
/// exit stability compares status and exit code; output stability additionally requires equal
/// stdout/stderr SHA-256 digests for output checks (output of exit-only checks is ignored).
pub fn stability_report(
    compare: Compare,
    first: RunResult,
    repeats: Vec<RunResult>,
) -> StabilityReport {
    let runs = repeats.len() + 1;
    let exit_stable = repeats
        .iter()
        .all(|repeat| repeat.status == first.status && repeat.exit_code == first.exit_code);
    let output_stable = exit_stable
        && (compare != Compare::Output
            || repeats.iter().all(|repeat| {
                repeat.stdout.sha256 == first.stdout.sha256
                    && repeat.stderr.sha256 == first.stderr.sha256
            }));
    let records: Vec<RepeatRecord> = repeats
        .iter()
        .map(|repeat| repeat_record(compare, &first, repeat))
        .collect();
    let repeat = repeats.last().cloned().unwrap_or_else(|| first.clone());
    StabilityReport {
        runs,
        exit_stable,
        output_stable,
        first,
        repeat,
        repeats: records,
    }
}

/// Run a check `runs` times and report exit/output stability from the captured hashes.
pub fn run_repeated(
    check: &CheckDefinition,
    options: &RunOptions,
    runs: usize,
) -> Result<StabilityReport, CheckError> {
    if runs == 0 {
        return Err(CheckError::new("runs must be at least 1"));
    }
    let first = run_check(check, options);
    let mut repeats = Vec::with_capacity(runs.saturating_sub(1));
    for _ in 1..runs {
        repeats.push(run_check(check, options));
    }
    Ok(stability_report(check.compare, first, repeats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let sequence = TEMP_COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "subnano-verify-{label}-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create temp test directory");
        directory
    }

    fn shell_argv(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".to_string(), "/C".to_string(), script.to_string()]
        } else {
            vec!["sh".to_string(), "-c".to_string(), script.to_string()]
        }
    }

    fn parse_one(value: Value) -> CheckDefinition {
        CheckDefinition::from_value(&value).expect("valid check")
    }

    fn parse_error(value: Value) -> CheckError {
        parse_checks(&json!([value])).expect_err("invalid check must be rejected")
    }

    #[test]
    fn parses_minimal_check_with_defaults() {
        let check = parse_one(json!({"name": "unit", "argv": ["pytest"]}));
        assert_eq!(check.name, "unit");
        assert_eq!(check.argv, vec!["pytest".to_string()]);
        assert_eq!(check.compare, Compare::Exit);
        assert_eq!(check.timeout, 30.0);
        assert_eq!(check.role, CheckRole::Original);
        assert!(check.capabilities.is_empty());
        assert!(check.stdin.is_none());
        assert!(check.inputs.is_none());
        assert!(check.test_nodes.is_none());
        assert!(check.adapts.is_none());
        assert_eq!(check.inputs(), &[] as &[String]);
        assert_eq!(check.test_nodes(), None);

        // Later argv entries may be empty strings in the original contract; argv[0] may not.
        let empty_argument = parse_one(json!({"name": "empty-arg", "argv": ["echo", ""]}));
        assert_eq!(empty_argument.argv, vec!["echo".to_string(), String::new()]);

        // Single-check serde deserialization validates too.
        let deserialized: CheckDefinition =
            serde_json::from_value(json!({"name": "serde", "argv": ["true"]})).expect("serde check");
        assert_eq!(deserialized.name, "serde");
        assert!(serde_json::from_value::<CheckDefinition>(json!({"name": "serde", "argv": []}))
            .is_err());
    }

    #[test]
    fn parses_full_check_and_enforces_adapts_reference() {
        let checks = json!([
            {"name": "base", "argv": ["pytest", "tests/test_a.py"]},
            {
                "name": "full",
                "argv": ["pytest", "tests/test_b.py"],
                "compare": "output",
                "stdin": "input text\n",
                "timeout": 60,
                "inputs": ["tests/test_b.py", "src"],
                "role": "adapted",
                "capabilities": ["core", "cli"],
                "test_nodes": ["tests/test_b.py::test_x", "src/b.test.ts::suite > test"],
                "adapts": "base"
            },
            {
                "name": "contract-a",
                "argv": ["true"],
                "role": "contract",
                "capabilities": ["core"],
                "test_nodes": ["tests/test_a.py"]
            }
        ]);
        let parsed = parse_checks(&checks).expect("valid checks");
        assert_eq!(parsed.len(), 3);
        let full = &parsed[1];
        assert_eq!(full.compare, Compare::Output);
        assert_eq!(full.timeout, 60.0);
        assert_eq!(full.stdin.as_deref(), Some("input text\n"));
        assert_eq!(
            full.inputs.as_deref(),
            Some(&["tests/test_b.py".to_string(), "src".to_string()][..])
        );
        assert_eq!(full.role, CheckRole::Adapted);
        assert_eq!(full.capabilities, vec!["core".to_string(), "cli".to_string()]);
        assert_eq!(full.adapts.as_deref(), Some("base"));
        assert_eq!(parsed[2].role, CheckRole::Contract);

        // Round-trip through our serializer and back through validation.
        let serialized = serde_json::to_value(&parsed).expect("serialize checks");
        let reparsed = parse_checks(&serialized).expect("round-trip checks");
        assert_eq!(reparsed, parsed);

        // String entrypoint parses the same document.
        let from_str = parse_checks_str(&checks.to_string()).expect("parse checks string");
        assert_eq!(from_str, parsed);
        assert!(parse_checks_str("{not json").is_err());
    }

    #[test]
    fn rejects_malformed_check_lists_and_unsupported_fields() {
        for value in [json!([]), json!("not-a-list"), json!({}), json!(null)] {
            let error = parse_checks(&value).expect_err("non-list or empty checks rejected");
            assert_eq!(error.message(), "checks must be a nonempty explicit list");
        }
        assert_eq!(parse_error(json!("pytest")).message(), CHECK_FIELDS_ERROR);
        assert_eq!(parse_error(json!({"name": "case"})).message(), ARGV_ERROR);
        assert_eq!(
            parse_error(json!({"argv": ["true"]})).message(),
            NAME_ERROR
        );

        let unsupported = parse_error(json!({
            "name": "case",
            "argv": ["python", "-m", "unittest"],
            "shell": true,
            "mystery": true
        }));
        let message = unsupported.to_string();
        assert!(message.contains("unsupported check field(s)"), "{message}");
        assert!(message.contains("mystery, shell"), "{message}");
        assert!(message.contains(CHECK_FIELDS_ERROR), "{message}");

        // Fields from the full Python contract that this core does not claim yet are refused.
        for field in [
            "env",
            "env_allowlist",
            "gpus",
            "network",
            "sandbox",
            "scenario",
            "assets",
            "caches",
            "dependencies",
        ] {
            let mut check = json!({"name": "case", "argv": ["true"]});
            check[field] = json!(null);
            assert!(CheckDefinition::from_value(&check).is_err(), "{field} accepted");
        }
    }

    #[test]
    fn parses_and_normalizes_full_check_fields() {
        let directory = temp_dir("full-fields");
        let absolute = directory.to_string_lossy().into_owned();
        let checks = json!([
            {"name": "base", "argv": ["pytest", "tests/test_a.py"]},
            {
                "name": "full",
                "argv": ["pytest", "tests/test_b.py"],
                "compare": "output",
                "stdin": "input text\n",
                "timeout": 60,
                "inputs": ["tests/test_b.py", "src"],
                "runtime": {
                    "python": true,
                    "modules": ["pkg", "pkg.sub"],
                    "forbid_native_modules": ["pkg._native"],
                    "allowed_roots": [".", "src"]
                },
                "env_allowlist": ["PATH", "HOME"],
                "env": {"MODE": "fast", "PYTHONPATH": "src"},
                "gpus": 2,
                "network": false,
                "sandbox": "none",
                "assets": [absolute],
                "caches": [absolute],
                "dependencies": [{"path": "node_modules", "directory": absolute}],
                "role": "adapted",
                "capabilities": ["core"],
                "test_nodes": ["tests/test_b.py::test_x"],
                "adapts": "base"
            },
            {
                "name": "scenario",
                "argv": ["python", "tests/scenario_flow.py"],
                "compare": "output",
                "scenario": true
            },
            {
                "name": "defaults",
                "argv": ["true"],
                "gpus": 0,
                "sandbox": "bwrap",
                "assets": [],
                "caches": [],
                "dependencies": [],
                "env": {},
                "env_allowlist": []
            }
        ]);
        let parsed = parse_checks(&checks).expect("valid full-field checks");
        let full = &parsed[1];
        let runtime = full.runtime.as_ref().expect("runtime");
        assert!(runtime.python);
        assert_eq!(runtime.modules, vec!["pkg", "pkg.sub"]);
        assert_eq!(runtime.forbid_native_modules, vec!["pkg._native"]);
        assert_eq!(runtime.allowed_roots, vec![".", "src"]);
        assert_eq!(
            full.env_allowlist.as_deref(),
            Some(&["PATH".to_string(), "HOME".to_string()][..])
        );
        assert_eq!(
            full.env.as_ref().and_then(|env| env.get("MODE")).map(String::as_str),
            Some("fast")
        );
        assert_eq!(full.gpus, Some(2));
        assert_eq!(full.network, Some(false));
        assert_eq!(full.sandbox, Some(SandboxMode::None));
        assert_eq!(full.assets.as_deref(), Some(&[absolute.clone()][..]));
        assert_eq!(full.caches.as_deref(), Some(&[absolute.clone()][..]));
        assert_eq!(
            full.dependencies.as_ref().map(Vec::as_slice),
            Some(
                &[DependencyEntry {
                    path: "node_modules".to_string(),
                    directory: absolute.clone(),
                }][..]
            )
        );
        assert_eq!(
            parse_one(json!({
                "name": "roots-default",
                "argv": ["true"],
                "runtime": {"python": true, "modules": ["pkg"]}
            }))
            .runtime
            .expect("runtime")
            .allowed_roots,
            vec!["."]
        );

        assert!(parsed[2].scenario);
        assert_eq!(parsed[2].compare, Compare::Output);
        let defaults = &parsed[3];
        assert_eq!(defaults.gpus, None, "gpus 0 is omitted from normalized output");
        assert_eq!(defaults.sandbox, None, "default bwrap sandbox is omitted");
        assert!(defaults.assets.is_none());
        assert!(defaults.caches.is_none());
        assert!(defaults.dependencies.is_none());
        assert_eq!(defaults.env.as_ref().map(|env| env.len()), Some(0));
        assert_eq!(defaults.env_allowlist.as_deref(), Some(&[][..]));

        let serialized = serde_json::to_value(&parsed).expect("serialize full checks");
        let reparsed = parse_checks(&serialized).expect("round-trip full checks");
        assert_eq!(reparsed, parsed);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn rejects_malformed_optional_check_fields() {
        let directory = temp_dir("bad-fields");
        let absolute = directory.to_string_lossy().into_owned();
        let with = |field: &str, value: Value| {
            let mut check = json!({"name": "case", "argv": ["python", "tests/test_a.py"]});
            check[field] = value;
            parse_error(check).message().to_string()
        };

        assert_eq!(with("runtime", json!(null)), RUNTIME_FIELDS_ERROR);
        assert_eq!(with("runtime", json!([])), RUNTIME_FIELDS_ERROR);
        assert_eq!(
            with("runtime", json!({"python": false})),
            RUNTIME_PYTHON_ERROR
        );
        assert_eq!(
            with("runtime", json!({"python": true, "extra": true})),
            RUNTIME_FIELDS_ERROR
        );
        assert_eq!(
            with("runtime", json!({"python": true})),
            RUNTIME_MODULES_EMPTY_ERROR
        );
        assert_eq!(
            with("runtime", json!({"python": true, "modules": []})),
            RUNTIME_MODULES_EMPTY_ERROR
        );
        for modules in [
            json!("pkg"),
            json!([1]),
            json!([""]),
            json!(["bad-name"]),
            json!(["pkg..sub"]),
            json!(["pkg", "pkg"]),
            json!(["a-b"]),
        ] {
            assert_eq!(
                with("runtime", json!({"python": true, "modules": modules})),
                "runtime.modules must contain unique dotted module names"
            );
        }
        assert_eq!(
            with(
                "runtime",
                json!({"python": true, "modules": ["pkg"], "forbid_native_modules": ["other"]})
            ),
            RUNTIME_FORBID_ERROR
        );
        assert_eq!(
            with(
                "runtime",
                json!({"python": true, "modules": ["pkg"], "forbid_native_modules": ["pkg2"]})
            ),
            RUNTIME_FORBID_ERROR
        );
        for roots in [json!([]), json!("."), json!([1]), json!([""]), json!(["../outside"]), json!(["a/../b"])] {
            assert_eq!(
                with(
                    "runtime",
                    json!({"python": true, "modules": ["pkg"], "allowed_roots": roots})
                ),
                RUNTIME_ROOTS_ERROR
            );
        }
        assert!(parse_one(json!({
            "name": "ok-runtime",
            "argv": ["python", "tests/test_a.py"],
            "runtime": {
                "python": true,
                "modules": ["pkg"],
                "forbid_native_modules": ["pkg.sub"],
                "allowed_roots": [absolute, "."]
            }
        }))
        .runtime
        .is_some());

        for allowlist in [
            json!(null),
            json!("PATH"),
            json!(["PATH", "PATH"]),
            json!([""]),
            json!(["BAD-NAME"]),
            json!(["1ABC"]),
            json!([1]),
        ] {
            assert_eq!(with("env_allowlist", allowlist), ENV_ALLOWLIST_ERROR);
        }
        for env in [
            json!(null),
            json!([]),
            json!({"BAD-NAME": "x"}),
            json!({"OK": 1}),
            json!({"OK": null}),
            json!({"OK": "bad\0value"}),
            json!({"": "x"}),
        ] {
            assert_eq!(with("env", env), ENV_ERROR);
        }
        for gpus in [
            json!(null),
            json!(true),
            json!(-1),
            json!(65),
            json!(1.5),
            json!("2"),
            json!([]),
        ] {
            assert_eq!(with("gpus", gpus), GPUS_ERROR);
        }
        for network in [json!(null), json!(0), json!("true"), json!([])] {
            assert_eq!(with("network", network), NETWORK_ERROR);
        }
        for sandbox in [json!(null), json!("seccomp"), json!(true), json!(1)] {
            assert_eq!(with("sandbox", sandbox), SANDBOX_ERROR);
        }
        for (compare, argv, field) in [
            (json!("exit"), json!(["python", "tests/scenario_x.py"]), json!(true)),
            (json!("output"), json!(["python", "tests/run.txt"]), json!(true)),
            (json!("output"), json!(["python", "-m", "pytest"]), json!(true)),
            (json!("output"), json!(["python", "tests/scenario_x.py"]), json!(false)),
            (json!("output"), json!(["python", "tests/scenario_x.py"]), json!("yes")),
            (json!("output"), json!(["nanolize-compiled", "scenario_x"]), json!(true)),
        ] {
            let mut check = json!({
                "name": "case",
                "argv": argv,
                "compare": compare,
                "scenario": field
            });
            let error = parse_error(check.clone());
            if argv == json!(["nanolize-compiled", "scenario_x"]) {
                assert_eq!(error.message(), SCENARIO_COMPILED_ERROR);
            } else {
                assert_eq!(error.message(), SCENARIO_ERROR);
            }
            check["scenario"] = json!(true);
            let _ = check;
        }

        for (field, value, message) in [
            ("assets", json!(null), ASSETS_ERROR),
            ("assets", json!("C:\\assets"), ASSETS_ERROR),
            ("assets", json!(["relative/path"]), ASSETS_ERROR),
            ("assets", json!([""]), ASSETS_ERROR),
            ("assets", json!([1]), ASSETS_ERROR),
            (
                "assets",
                Value::Array((0..17).map(|_| json!(absolute)).collect()),
                ASSETS_ERROR,
            ),
            ("caches", json!(null), CACHES_ERROR),
            ("caches", json!(["relative"]), CACHES_ERROR),
            ("caches", json!([format!("{absolute}/")]), CACHES_ERROR),
            (
                "caches",
                json!([format!("{absolute}{}.", std::path::MAIN_SEPARATOR)]),
                CACHES_ERROR,
            ),
        ] {
            assert_eq!(with(field, value), message);
        }
        let mut trailing = absolute.clone();
        trailing.push(std::path::MAIN_SEPARATOR);
        assert_eq!(with("caches", json!([trailing])), CACHES_ERROR);
        let mut parent = absolute.clone();
        parent.push(std::path::MAIN_SEPARATOR);
        parent.push_str("..");
        parent.push(std::path::MAIN_SEPARATOR);
        parent.push_str("other");
        assert_eq!(with("assets", json!([parent])), ASSETS_ERROR);

        for dependencies in [
            json!(null),
            json!("node_modules"),
            json!([{"path": "node_modules"}]),
            json!([{"path": "/node_modules", "directory": absolute}]),
            json!([{"path": "../node_modules", "directory": absolute}]),
            json!([{"path": "modules", "directory": absolute}]),
            json!([{"path": "node_modules", "directory": "relative"}]),
            json!([{"path": "node_modules", "directory": format!("{absolute}/")}]),
            json!([{"path": "node_modules", "directory": os_sep()}]),
            json!([
                {"path": "node_modules", "directory": absolute},
                {"path": "node_modules", "directory": absolute}
            ]),
            json!([
                {"path": "node_modules", "directory": absolute},
                {"path": "bad", "directory": absolute}
            ]),
            json!([{"path": "node_modules", "directory": "bad\0dir"}]),
            json!([1, 2]),
            Value::Array(
                (0..65)
                    .map(|index| json!({
                        "path": format!("{index}/node_modules"),
                        "directory": absolute
                    }))
                    .collect()
            ),
        ] {
            assert_eq!(with("dependencies", dependencies), DEPENDENCIES_ERROR);
        }
        // Pair form is accepted by dependencies.entries and normalized to an object.
        let pairs = parse_one(json!({
            "name": "pairs",
            "argv": ["true"],
            "dependencies": [["app/node_modules", absolute]]
        }));
        assert_eq!(
            pairs.dependencies.as_deref(),
            Some(
                &[DependencyEntry {
                    path: "app/node_modules".to_string(),
                    directory: absolute,
                }][..]
            )
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn run_check_applies_check_env_and_env_allowlist() {
        let directory = temp_dir("check-env");
        let echo_override = if cfg!(windows) {
            "echo %SUBNANO_CHECK_ENV%"
        } else {
            "echo \"$SUBNANO_CHECK_ENV\""
        };
        let check = parse_one(json!({
            "name": "env-override",
            "argv": shell_argv(echo_override),
            "compare": "output",
            "timeout": 10,
            "env_allowlist": [],
            "env": {"SUBNANO_CHECK_ENV": "from-check"}
        }));
        let result = run_check(&check, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert_eq!(result.stdout.text().trim(), "from-check");

        // An inherited variable on the allowlist reaches the child; an empty allowlist
        // keeps it out (the check-level allowlist replaces the options allowlist).
        let echo_path = if cfg!(windows) {
            "echo %PATH%"
        } else {
            "echo \"$PATH\""
        };
        let inherited = parse_one(json!({
            "name": "env-allow",
            "argv": shell_argv(echo_path),
            "compare": "output",
            "timeout": 10,
            "env_allowlist": ["PATH"]
        }));
        let inherited_result = run_check(
            &inherited,
            &RunOptions::new(&directory).with_env("UNEXPECTED_MARKER", "ignored"),
        );
        assert_eq!(inherited_result.status, RunStatus::Passed);
        let inherited_text = inherited_result.stdout.text().trim().to_string();
        assert!(!inherited_text.contains("UNEXPECTED_MARKER"));
        if cfg!(windows) {
            assert!(
                inherited_text.contains('\\') || inherited_text.contains(';'),
                "PATH should be inherited: {inherited_text:?}"
            );
        } else {
            assert!(inherited_text.contains('/'), "PATH should be inherited: {inherited_text:?}");
        }

        let blocked = parse_one(json!({
            "name": "env-block",
            "argv": shell_argv(echo_path),
            "compare": "output",
            "timeout": 10,
            "env_allowlist": []
        }));
        let blocked_result = run_check(
            &blocked,
            &RunOptions::new(&directory).with_env("PATH", absolute_marker(&directory)),
        );
        // Check-level env wins over the options env; the check does not declare PATH so
        // the options override still applies in this core's RunOptions merge semantics.
        assert_eq!(blocked_result.status, RunStatus::Passed);
        assert_eq!(
            blocked_result.stdout.text().trim(),
            absolute_marker(&directory)
        );
        let strict = parse_one(json!({
            "name": "env-block-parent",
            "argv": shell_argv(if cfg!(windows) { "echo %PATH%" } else { "echo \"$PATH\"" }),
            "compare": "output",
            "timeout": 10,
            "env_allowlist": []
        }));
        let strict_result = run_check(
            &strict,
            &RunOptions::new(&directory)
                .with_env_allowlist(Vec::<String>::new())
                .with_env("SUBNANO_ONLY", "set"),
        );
        assert_eq!(strict_result.status, RunStatus::Passed);
        let strict_text = strict_result.stdout.text().trim().to_string();
        assert!(!strict_text.contains("Users") || cfg!(not(windows)));
        let _ = std::fs::remove_dir_all(&directory);
    }

    fn absolute_marker(directory: &std::path::Path) -> String {
        format!("marker-{}", directory.file_name().unwrap().to_string_lossy())
    }

    #[test]
    fn rejects_invalid_names_and_duplicates() {
        for name in [json!(""), json!("   "), json!(7), json!(null)] {
            let error = parse_error(json!({"name": name, "argv": ["true"]}));
            assert_eq!(error.message(), NAME_ERROR);
        }
        assert_eq!(
            parse_error(json!({"name": "case"})).message(),
            ARGV_ERROR
        );
        let duplicate = parse_checks(&json!([
            {"name": "same", "argv": ["true"]},
            {"name": "same", "argv": ["false"]}
        ]))
        .expect_err("duplicate names rejected");
        assert_eq!(duplicate.message(), NAME_ERROR);
    }

    #[test]
    fn rejects_invalid_argv() {
        for argv in [
            json!("pytest"),
            json!([]),
            json!([""]),
            json!([1]),
            json!(["echo", null]),
            json!(["echo", "bad\0arg"]),
            json!([null]),
        ] {
            let error = parse_error(json!({"name": "case", "argv": argv}));
            assert_eq!(error.message(), ARGV_ERROR);
        }
    }

    #[test]
    fn validates_compare_and_timeout_bounds() {
        for compare in [json!("custom"), json!([]), json!(null), json!(1), json!(true)] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "compare": compare}));
            assert_eq!(error.message(), COMPARE_ERROR);
        }
        assert_eq!(
            parse_one(json!({"name": "a", "argv": ["true"], "compare": "output"})).compare,
            Compare::Output
        );
        for timeout in [
            json!(0),
            json!(-1),
            json!(3601),
            json!(1e300),
            json!(true),
            json!("30"),
            json!(null),
            json!([]),
        ] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "timeout": timeout}));
            assert_eq!(
                error.message(),
                "timeout must be a finite number greater than zero and at most 3600 seconds"
            );
        }
        assert_eq!(
            parse_one(json!({"name": "max", "argv": ["true"], "timeout": 3600})).timeout,
            3600.0
        );
        assert_eq!(
            parse_one(json!({"name": "fraction", "argv": ["true"], "timeout": 0.25})).timeout,
            0.25
        );
    }

    #[test]
    fn validates_stdin_limit_and_type() {
        for stdin in [json!(null), json!(["text"]), json!(5)] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "stdin": stdin}));
            assert_eq!(error.message(), STDIN_ERROR);
        }
        let bounded = "x".repeat(MAX_STDIN_BYTES);
        let check = parse_one(json!({"name": "max", "argv": ["true"], "stdin": bounded}));
        assert_eq!(check.stdin.as_deref().map(str::len), Some(MAX_STDIN_BYTES));

        let over = "x".repeat(MAX_STDIN_BYTES + 1);
        let error = parse_error(json!({"name": "over", "argv": ["true"], "stdin": over}));
        assert_eq!(error.message(), STDIN_ERROR);
    }

    #[test]
    fn validates_inputs_capabilities_and_role() {
        for inputs in [
            json!(null),
            json!("src"),
            json!([1]),
            json!([""]),
            json!(["bad\0path"]),
        ] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "inputs": inputs}));
            assert_eq!(error.message(), INPUTS_ERROR);
        }
        assert_eq!(
            parse_one(json!({"name": "a", "argv": ["true"], "inputs": []})).inputs,
            Some(Vec::new())
        );
        assert_eq!(
            parse_one(json!({"name": "b", "argv": ["true"], "inputs": ["src", "tests/test_a.py"]}))
                .inputs
                .as_deref(),
            Some(&["src".to_string(), "tests/test_a.py".to_string()][..])
        );

        for capabilities in [
            json!(null),
            json!("core"),
            json!([1]),
            json!([""]),
            json!(["core", "core"]),
        ] {
            let error = parse_error(
                json!({"name": "case", "argv": ["true"], "capabilities": capabilities}),
            );
            let message = error.to_string();
            assert!(
                message.starts_with("check capabilities "),
                "unexpected message: {message}"
            );
        }

        for role in [json!("other"), json!(null), json!(1), json!(true), json!([])] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "role": role}));
            assert_eq!(error.message(), ROLE_ERROR);
        }
        assert_eq!(
            parse_one(json!({"name": "a", "argv": ["true"], "role": "contract"})).role,
            CheckRole::Contract
        );
        assert_eq!(
            parse_one(json!({"name": "b", "argv": ["true"], "role": "adapted"})).role,
            CheckRole::Adapted
        );
    }

    #[test]
    fn validates_test_nodes_lexically() {
        for test_nodes in [
            json!(null),
            json!("tests/test_a.py"),
            json!([1]),
            json!([""]),
            json!(["tests/test_a.py", "tests/test_a.py"]),
        ] {
            let error = parse_error(json!({"name": "case", "argv": ["true"], "test_nodes": test_nodes}));
            assert!(
                error.to_string().starts_with("test_nodes "),
                "unexpected message: {error}"
            );
        }
        for node in [
            "tests/test_a.py::",
            "tests/test_a.py::::test_x",
            "../outside.py::test_x",
            "tests\\test_a.py::test_x",
            "/abs/test_a.py::test_x",
            "C:/repo/test_a.py::test_x",
            "tests/readme.txt::test_x",
            "tests/test_a.py\0::x",
        ] {
            let error = parse_checks(&json!([
                {"name": "case", "argv": ["true"], "test_nodes": [node]}
            ]))
            .expect_err("invalid node id rejected");
            let message = error.to_string();
            assert!(
                message.contains("test_nodes"),
                "{node}: unexpected message {message}"
            );
        }
        let check = parse_one(json!({
            "name": "case",
            "argv": ["true"],
            "test_nodes": [
                "tests/test_a.py",
                "tests/test_a.py::test_x",
                "src/a.test.ts::suite > test",
                "tests/test_x.cpp::case",
                "tests/scenario_x.rs::case",
                "tests/x_test.go::TestX"
            ]
        }));
        assert_eq!(check.test_nodes.as_ref().map(Vec::len), Some(6));
    }

    #[test]
    fn validates_adapts_rules() {
        // Field-level: adapts only on adapted checks and naming the original to adapt.
        for (role, adapts) in [
            ("original", json!("base")),
            ("contract", json!("base")),
            ("adapted", json!("")),
            ("adapted", json!(null)),
            ("adapted", json!(5)),
            ("original", json!("")),
        ] {
            let error = parse_error(json!({
                "name": "case",
                "argv": ["true"],
                "role": role,
                "adapts": adapts
            }));
            assert_eq!(error.message(), ADAPTS_FIELD_ERROR);
        }

        // Reference-level: adapts must name a role "original" check, never missing/contract/adapted.
        for target in ["missing", "contract-check", "adapted-check"] {
            let error = parse_checks(&json!([
                {"name": "contract-check", "argv": ["true"], "role": "contract"},
                {"name": "adapted-check", "argv": ["true"], "role": "adapted", "adapts": "base"},
                {"name": "base", "argv": ["true"]},
                {"name": "case", "argv": ["true"], "role": "adapted", "adapts": target}
            ]))
            .expect_err("adapts to non-original rejected");
            assert_eq!(error.message(), ADAPTS_REFERENCE_ERROR);
        }

        let valid = parse_checks(&json!([
            {"name": "base", "argv": ["true"]},
            {"name": "adapted-check", "argv": ["true"], "role": "adapted", "adapts": "base"}
        ]))
        .expect("valid adapted check");
        assert_eq!(valid[1].adapts.as_deref(), Some("base"));
    }

    #[test]
    fn runs_harmless_commands_and_captures_hashes() {
        let ok = parse_one(json!({"name": "ok", "argv": shell_argv("exit 0")}));
        let result = run_check(&ok, &RunOptions::default());
        assert_eq!(result.status, RunStatus::Passed);
        assert_eq!(result.exit_code, Some(0));
        assert!(result.error.is_none());
        assert!(!result.output_truncated);
        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
        assert_eq!(result.stdout.sha256, sha256_hex(b""));
        assert_eq!(
            result.stdout.sha256,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(result.stderr.sha256, result.stdout.sha256);
        assert!(result.duration_seconds >= 0.0);
        assert_eq!(result.stdout.text(), "");
        assert_eq!(result.stdout.observed_bytes, 0);

        let failing = parse_one(json!({"name": "fail", "argv": shell_argv("exit 7")}));
        let failed = run_check(&failing, &RunOptions::default());
        assert_eq!(failed.status, RunStatus::Failed);
        assert_eq!(failed.exit_code, Some(7));
        assert!(failed.error.is_none());

        let hello = parse_one(json!({
            "name": "hello",
            "argv": shell_argv("echo hello"),
            "compare": "output"
        }));
        let printed = run_check(&hello, &RunOptions::default());
        assert_eq!(printed.status, RunStatus::Passed);
        assert_eq!(printed.exit_code, Some(0));
        assert_eq!(printed.stdout.text().trim(), "hello");
        assert!(printed.stderr.is_empty());
        assert_eq!(printed.stdout.bytes.len(), printed.stdout.len());
        assert_eq!(printed.stdout.observed_bytes, printed.stdout.bytes.len() as u64);
        assert_eq!(printed.stdout.sha256, sha256_hex(&printed.stdout.bytes));
        assert_eq!(printed.stdout.sha256, printed.stdout_sha256());
        assert_eq!(printed.stderr.sha256, sha256_hex(b""));
        if cfg!(windows) {
            assert_eq!(printed.stdout.bytes, b"hello\r\n");
            assert_eq!(
                printed.stdout.sha256,
                sha256_hex(b"hello\r\n"),
                "Windows echo must hash the exact captured bytes"
            );
        }

        let value = printed.to_json("hello");
        assert_eq!(value["name"], "hello");
        assert_eq!(value["status"], "passed");
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["stdout"], "hello\r\n");
        assert_eq!(value["stdout_sha256"], printed.stdout.sha256.as_str());
        assert_eq!(value["output_truncated"], false);
        assert!(value.get("descendants_held_output").is_none());
    }

    #[test]
    fn applies_stdin_from_check_definition() {
        let script = if cfg!(windows) { "sort" } else { "cat" };
        let check = parse_one(json!({
            "name": "stdin",
            "argv": shell_argv(script),
            "compare": "output",
            "stdin": "zeta\nalpha\n",
            "timeout": 10
        }));
        let result = run_check(&check, &RunOptions::default());
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert_eq!(result.exit_code, Some(0));
        let text = result.stdout.text().into_owned();
        let alpha = text.find("alpha").expect("stdin was forwarded (alpha)");
        let zeta = text.find("zeta").expect("stdin was forwarded (zeta)");
        if cfg!(windows) {
            // `sort` orders the lines; on Unix `cat` keeps the written order.
            assert!(alpha < zeta, "sorted stdout was {text:?}");
        } else {
            assert!(zeta < alpha, "echoed stdout was {text:?}");
        }
        assert_eq!(result.stdout.sha256, sha256_hex(&result.stdout.bytes));
    }

    #[test]
    fn reports_spawn_failure_as_execution_failed() {
        let check = parse_one(json!({
            "name": "missing",
            "argv": ["definitely-not-a-real-program-subnano-rust-test"]
        }));
        let result = run_check(&check, &RunOptions::default());
        assert_eq!(result.status, RunStatus::ExecutionFailed);
        assert_eq!(result.exit_code, None);
        let error = result.error.as_deref().expect("spawn error message");
        assert!(!error.is_empty());
        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
        assert_eq!(result.stdout.sha256, sha256_hex(b""));
        assert!(!result.output_truncated);
    }

    #[test]
    fn uses_working_directory_and_environment_overrides() {
        let directory = temp_dir("cwd-env");
        std::fs::write(directory.join("marker.txt"), "cwd-marker").expect("write marker");
        let options = RunOptions::new(&directory)
            .with_env_allowlist(Vec::<String>::new())
            .with_env("SUBNANO_VERIFY_TEST", "override-ok");

        let check = parse_one(json!({
            "name": "cwd",
            "argv": shell_argv("type marker.txt"),
            "compare": "output",
            "timeout": 10
        }));
        let cwd_result = run_check(&check, &options);
        assert_eq!(cwd_result.status, RunStatus::Passed, "{:?}", cwd_result.error);
        assert!(cwd_result.stdout.text().contains("cwd-marker"));

        let env_check = parse_one(json!({
            "name": "env",
            "argv": shell_argv("echo %SUBNANO_VERIFY_TEST%"),
            "compare": "output",
            "timeout": 10
        }));
        let env_result = run_check(&env_check, &options);
        assert_eq!(env_result.status, RunStatus::Passed, "{:?}", env_result.error);
        assert_eq!(env_result.stdout.text().trim(), "override-ok");

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn classifies_timeout_without_waiting_for_the_full_command() {
        let argv = if cfg!(windows) {
            let system_root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let ping = system_root.join("System32").join("ping.exe");
            let program = if ping.is_file() {
                ping.to_string_lossy().into_owned()
            } else {
                "ping".to_string()
            };
            vec![
                program,
                "-n".to_string(),
                "6".to_string(),
                "127.0.0.1".to_string(),
            ]
        } else {
            vec!["sleep".to_string(), "5".to_string()]
        };
        let check = parse_one(json!({
            "name": "slow",
            "argv": argv,
            "timeout": 0.2
        }));
        let started = Instant::now();
        let result = run_check(&check, &RunOptions::default());
        let elapsed = started.elapsed();
        assert_eq!(result.status, RunStatus::TimedOut);
        assert!(result.error.is_none());
        assert!(
            elapsed < Duration::from_secs(2),
            "timeout should bound the wait, took {elapsed:?}"
        );
        assert!(result.duration_seconds >= 0.1);
        assert_eq!(result.to_json("slow")["status"], "timed_out");
    }

    #[test]
    fn truncates_output_safely_for_exit_and_output_checks() {
        // Exit-only check: output is cut at the bound, process still finishes normally.
        let exit_check = parse_one(json!({
            "name": "noisy-exit",
            "argv": shell_argv("echo hello"),
            "compare": "exit"
        }));
        let exit_options = RunOptions::default()
            .with_output_limit(4)
            .with_exit_grace(Duration::from_millis(100));
        let noisy = run_check(&exit_check, &exit_options);
        assert_eq!(noisy.status, RunStatus::Passed);
        assert_eq!(noisy.exit_code, Some(0));
        assert!(noisy.output_truncated);
        assert_eq!(noisy.stdout.len(), 4);
        assert_eq!(noisy.stdout.bytes, b"hell");
        assert!(noisy.stdout.observed_bytes >= 7);
        assert!(!noisy.descendants_held_output);
        assert_eq!(noisy.stdout.sha256, sha256_hex(b"hell"));
        assert_eq!(noisy.stdout_sha256(), noisy.stdout.sha256.as_str());

        // Output check: exceeding the bound is output_limit_exceeded, never a pass.
        let output_check = parse_one(json!({
            "name": "noisy-output",
            "argv": shell_argv("echo hello"),
            "compare": "output"
        }));
        let overflowed = run_check(&output_check, &exit_options);
        assert_eq!(overflowed.status, RunStatus::OutputLimitExceeded);
        assert!(overflowed.output_truncated);
        assert!(overflowed.stdout.len() + overflowed.stderr.len() <= 4);
        assert_eq!(overflowed.stdout.sha256, sha256_hex(&overflowed.stdout.bytes));
        assert_eq!(
            overflowed.to_json("noisy-output")["status"],
            "output_limit_exceeded"
        );

        // A command that fits the bound is not marked truncated.
        let fits = run_check(&output_check, &RunOptions::default());
        assert_eq!(fits.status, RunStatus::Passed);
        assert!(!fits.output_truncated);
        assert_eq!(fits.stdout.bytes, if cfg!(windows) { b"hello\r\n".as_slice() } else { b"hello\n".as_slice() });
    }

    #[test]
    fn repeat_stability_is_reported_for_a_stable_command() {
        let check = parse_one(json!({
            "name": "stable",
            "argv": shell_argv("echo stable"),
            "compare": "output",
            "timeout": 10
        }));
        let report = run_repeated(&check, &RunOptions::default(), 3).expect("three runs");
        assert_eq!(report.runs, 3);
        assert_eq!(report.repeats.len(), 2);
        assert!(report.exit_stable);
        assert!(report.output_stable);
        assert!(report.repeats.iter().all(|record| record.differs.is_empty()));
        assert!(report.repeats.iter().all(|record| record.status == RunStatus::Passed));
        assert_eq!(
            report.repeat.stdout.sha256,
            report.first.stdout.sha256
        );
        assert!(report
            .repeats
            .iter()
            .all(|record| record.stdout_sha256 == report.first.stdout.sha256));

        let json = report.to_json();
        assert_eq!(json["runs"], 3);
        assert_eq!(json["exit_stable"], true);
        assert_eq!(json["output_stable"], true);
        assert_eq!(json["repeat"]["stdout_sha256"], report.first.stdout.sha256.as_str());
        assert!(json["repeats"][0].get("differs").is_none());
        assert_eq!(json["repeat"], json["repeats"][1]);

        assert_eq!(
            run_repeated(&check, &RunOptions::default(), 0)
                .expect_err("zero runs rejected")
                .message(),
            "runs must be at least 1"
        );
        let single = run_repeated(&check, &RunOptions::default(), 1).expect("one run");
        assert_eq!(single.runs, 1);
        assert!(single.repeats.is_empty());
        assert!(single.exit_stable && single.output_stable);
        assert_eq!(single.repeat, single.first);
    }

    fn synthetic_result(status: RunStatus, exit_code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> RunResult {
        RunResult {
            status,
            exit_code,
            duration_seconds: 0.1,
            output_truncated: false,
            descendants_held_output: false,
            stdout: StreamCapture::new(stdout.to_vec()),
            stderr: StreamCapture::new(stderr.to_vec()),
            error: None,
            enforcement_notices: Vec::new(),
        }
    }

    #[test]
    fn repeat_records_report_exit_and_output_differences() {
        let first = synthetic_result(RunStatus::Passed, Some(0), b"a", b"b");
        let different_output = synthetic_result(RunStatus::Passed, Some(0), b"c", b"d");

        // Output check: differing hashes are a difference of stdout/stderr; exit still stable.
        let output_report = stability_report(
            Compare::Output,
            first.clone(),
            vec![different_output.clone()],
        );
        assert!(output_report.exit_stable);
        assert!(!output_report.output_stable);
        assert_eq!(output_report.repeats[0].differs, vec!["stdout", "stderr"]);
        assert_eq!(output_report.repeats.len(), 1);
        let output_json = output_report.to_json();
        assert_eq!(output_json["repeats"][0]["differs"], json!(["stdout", "stderr"]));
        assert!(output_json["repeat"].get("differs").is_none());

        // Exit check: printed output may vary (times, addresses) and is not what stability judges.
        let exit_report = stability_report(Compare::Exit, first.clone(), vec![different_output]);
        assert!(exit_report.exit_stable);
        assert!(exit_report.output_stable);
        assert!(exit_report.repeats[0].differs.is_empty());
        assert!(exit_report.to_json()["repeats"][0].get("differs").is_none());

        // Exit/status change fails both exit and output stability and names both fields.
        let failed_repeat = synthetic_result(RunStatus::Failed, Some(1), b"a", b"b");
        let failed_report = stability_report(Compare::Output, first, vec![failed_repeat]);
        assert!(!failed_report.exit_stable);
        assert!(!failed_report.output_stable);
        assert_eq!(failed_report.repeats[0].differs, vec!["status", "exit_code"]);
    }

    #[test]
    fn run_command_rejects_empty_argv_and_respects_explicit_options() {
        let invalid = run_command(&[], &RunOptions::default());
        assert_eq!(invalid.status, RunStatus::ExecutionFailed);
        assert!(invalid.error.is_some());

        // run_command uses the low-level options directly (compare/stdin/timeout included).
        let options = RunOptions::default()
            .with_stdin_text("direct-stdin\n")
            .with_compare(Compare::Output)
            .with_timeout(Duration::from_secs(10));
        let script = if cfg!(windows) { "sort" } else { "cat" };
        let result = run_command(&shell_argv(script), &options);
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert!(result.stdout.text().contains("direct-stdin"));
    }

    #[test]
    fn gpus_refusal_and_notice_are_enforced() {
        let directory = temp_dir("gpus");
        let check = parse_one(json!({
            "name": "needs-gpus",
            "argv": shell_argv("exit 0"),
            "gpus": 2,
            "sandbox": "none",
            "timeout": 10
        }));
        let refused = run_check(
            &check,
            &RunOptions::new(&directory).with_available_gpus(0),
        );
        assert_eq!(refused.status, RunStatus::ExecutionFailed);
        assert!(refused.enforcement_notices.is_empty());
        let error = refused.error.as_deref().expect("gpu refusal message");
        assert!(error.contains("gpus: check requests 2 GPU(s)"), "{error}");
        assert!(error.contains("provides 0"), "{error}");

        let enough = run_check(
            &check,
            &RunOptions::new(&directory).with_available_gpus(2),
        );
        assert_eq!(enough.status, RunStatus::Passed, "{:?}", enough.error);
        assert!(enough
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("requests 2 GPU(s)") && notice.contains("no GPU device isolation")));
        let json = enough.to_json("needs-gpus");
        assert!(json["enforcement_notices"].is_array());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn network_false_refuses_unconfined_execution() {
        let directory = temp_dir("network");
        let refused = parse_one(json!({
            "name": "offline",
            "argv": shell_argv("exit 0"),
            "network": false,
            "sandbox": "none",
            "timeout": 10
        }));
        let result = run_check(&refused, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::ExecutionFailed);
        assert!(result.exit_code.is_none());
        let error = result.error.as_deref().expect("network refusal message");
        assert!(error.contains("network: false requires OS network isolation"), "{error}");

        // Default bwrap request combined with network=false is refused the same way.
        let default_sandbox = parse_one(json!({
            "name": "offline-bwrap",
            "argv": shell_argv("exit 0"),
            "network": false,
            "timeout": 10
        }));
        let default_result = run_check(&default_sandbox, &RunOptions::new(&directory));
        assert_eq!(default_result.status, RunStatus::ExecutionFailed);
        assert!(default_result
            .error
            .as_deref()
            .is_some_and(|message| message.contains("network: false")));

        let allowed = parse_one(json!({
            "name": "online",
            "argv": shell_argv("exit 0"),
            "network": true,
            "sandbox": "none",
            "timeout": 10
        }));
        let ok = run_check(&allowed, &RunOptions::new(&directory));
        assert_eq!(ok.status, RunStatus::Passed, "{:?}", ok.error);
        assert!(ok.enforcement_notices.is_empty());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn sandbox_none_and_unavailable_bwrap_handling() {
        let directory = temp_dir("sandbox");
        let explicit_none = parse_one(json!({
            "name": "direct",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "timeout": 10
        }));
        let direct = run_check(
            &explicit_none,
            &RunOptions::new(&directory).with_bwrap_available(false),
        );
        assert_eq!(direct.status, RunStatus::Passed, "{:?}", direct.error);
        assert!(direct.enforcement_notices.is_empty());

        let default_bwrap = parse_one(json!({
            "name": "defaulted",
            "argv": shell_argv("exit 0"),
            "timeout": 10
        }));
        let fallback = run_check(
            &default_bwrap,
            &RunOptions::new(&directory).with_bwrap_available(false),
        );
        assert_eq!(fallback.status, RunStatus::Passed, "{:?}", fallback.error);
        assert!(fallback
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("bwrap is unavailable") && notice.contains("ran directly")));

        let strict = run_check(
            &default_bwrap,
            &RunOptions::new(&directory)
                .with_bwrap_available(false)
                .with_strict_sandbox(true),
        );
        assert_eq!(strict.status, RunStatus::ExecutionFailed);
        let strict_error = strict.error.as_deref().expect("strict sandbox refusal");
        assert!(strict_error.contains("bwrap is unavailable"), "{strict_error}");
        assert!(strict_error.contains("strict sandbox policy"), "{strict_error}");

        let available_fallback = run_check(
            &default_bwrap,
            &RunOptions::new(&directory).with_bwrap_available(true),
        );
        assert_eq!(available_fallback.status, RunStatus::Passed);
        assert!(available_fallback
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("not implemented") && notice.contains("ran directly")));
        let available_strict = run_check(
            &default_bwrap,
            &RunOptions::new(&directory)
                .with_bwrap_available(true)
                .with_strict_sandbox(true),
        );
        assert_eq!(available_strict.status, RunStatus::ExecutionFailed);
        assert!(available_strict
            .error
            .as_deref()
            .is_some_and(|message| message.contains("not implemented")));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn dependency_lending_copies_into_private_temp_and_validates() {
        let directory = temp_dir("lending");
        let source = directory.join("cache").join("nm");
        std::fs::create_dir_all(source.join("pkg")).expect("create source package");
        std::fs::write(source.join("pkg").join("index.js"), "module.exports = 1;\n")
            .expect("write source file");
        let absolute = source.to_string_lossy().into_owned();
        let entries = vec![DependencyEntry {
            path: "app/node_modules".to_string(),
            directory: absolute.clone(),
        }];
        let staging_root;
        {
            let lent = prepare_dependencies(&entries).expect("prepare dependencies");
            assert_eq!(lent.entries().len(), 1);
            assert_eq!(lent.entries()[0].path, "app/node_modules");
            assert_eq!(lent.entries()[0].source, source);
            staging_root = lent.root().to_path_buf();
            assert!(staging_root.starts_with(std::env::temp_dir()));
            assert_ne!(staging_root, source);
            let staged_file = lent.entries()[0]
                .staged
                .join("pkg")
                .join("index.js");
            assert!(staged_file.is_file());
            assert_eq!(
                std::fs::read_to_string(&staged_file).expect("read staged"),
                "module.exports = 1;\n"
            );
            assert_eq!(
                lent.entries()[0].staged,
                staging_root.join("app").join("node_modules")
            );
        }
        assert!(!staging_root.exists(), "staging root is removed on drop");

        let missing = prepare_dependencies(&[DependencyEntry {
            path: "node_modules".to_string(),
            directory: directory
                .join("does-not-exist")
                .to_string_lossy()
                .into_owned(),
        }])
        .expect_err("missing source rejected");
        assert!(missing
            .message()
            .contains("dependency directory does not exist or is not a directory"));

        let not_a_directory = std::fs::write(directory.join("file.txt"), "x").expect("write file");
        let _ = not_a_directory;
        let file_error = prepare_dependencies(&[DependencyEntry {
            path: "node_modules".to_string(),
            directory: directory.join("file.txt").to_string_lossy().into_owned(),
        }])
        .expect_err("file source rejected");
        assert!(file_error.message().contains("not a directory"));

        let check = parse_one(json!({
            "name": "lent",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "dependencies": [{"path": "node_modules", "directory": absolute}],
            "timeout": 10
        }));
        let result = run_check(&check, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert!(result
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("dependencies: staged 1 lent directory")));

        let broken = parse_one(json!({
            "name": "broken-lending",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "dependencies": [{
                "path": "node_modules",
                "directory": directory.join("absent").to_string_lossy()
            }],
            "timeout": 10
        }));
        let broken_result = run_check(&broken, &RunOptions::new(&directory));
        assert_eq!(broken_result.status, RunStatus::ExecutionFailed);
        assert!(broken_result
            .error
            .as_deref()
            .is_some_and(|message| message.starts_with("dependencies:")));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn runtime_guard_preflight_checks_interpreter_and_forbidden_native() {
        for program in [
            "python",
            "python3",
            "python3.11",
            "C:\\Python311\\python.exe",
            "py",
        ] {
            assert!(is_python_interpreter(program), "{program} should be python");
        }
        for program in ["pytest", "cmd", "python3.", "pythonw", "python-tool"] {
            assert!(!is_python_interpreter(program), "{program} is not python");
        }

        let directory = temp_dir("runtime-guard");
        std::fs::create_dir_all(directory.join("pkg")).expect("create pkg");
        std::fs::write(directory.join("pkg").join("__init__.py"), "").expect("write init");
        let native = directory.join("pkg").join("_native.cp311-win_amd64.pyd");
        std::fs::write(&native, b"native").expect("write native");
        let runtime_json = json!({
            "python": true,
            "modules": ["pkg"],
            "forbid_native_modules": ["pkg._native"],
            "allowed_roots": ["."]
        });
        let python_check = parse_one(json!({
            "name": "guarded",
            "argv": ["python", "tests/test_a.py"],
            "runtime": runtime_json,
            "timeout": 10
        }));
        let report = audit_runtime_guard(
            &python_check,
            python_check.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect("audit runtime guard");
        assert_eq!(report.modules_present.get("pkg"), Some(&true));
        assert!(report.files_scanned >= 2);
        assert_eq!(report.forbidden_found.len(), 1);
        assert!(report.forbidden_found[0].contains("_native.cp311-win_amd64.pyd"));
        assert!(report.forbidden_found[0].contains("pkg._native"));

        // The forbidden artifact refuses execution before any command is spawned.
        let refused = run_check(&python_check, &RunOptions::new(&directory));
        assert_eq!(refused.status, RunStatus::ExecutionFailed);
        let error = refused.error.as_deref().expect("runtime refusal");
        assert!(error.contains("runtime provenance guard refused"), "{error}");
        assert!(error.contains("pkg._native"), "{error}");

        // After removing the artifact the scan records clean results, and a non-Python
        // command is refused by the guard without spawning.
        std::fs::remove_file(&native).expect("remove native");
        let clean = audit_runtime_guard(
            &python_check,
            python_check.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect("clean audit");
        assert!(clean.forbidden_found.is_empty());
        assert!(!clean.limited);
        assert_eq!(clean.modules_present.get("pkg"), Some(&true));

        let non_python = parse_one(json!({
            "name": "not-python",
            "argv": shell_argv("exit 0"),
            "runtime": runtime_json,
            "timeout": 10
        }));
        let refused = run_check(&non_python, &RunOptions::new(&directory));
        assert_eq!(refused.status, RunStatus::ExecutionFailed);
        let error = refused.error.as_deref().expect("interpreter refusal");
        assert!(error.contains("runtime guard requires a Python interpreter command"), "{error}");

        let missing = parse_one(json!({
            "name": "missing-root",
            "argv": ["python", "tests/test_a.py"],
            "runtime": {
                "python": true,
                "modules": ["pkg"],
                "allowed_roots": ["absent-root"]
            },
            "timeout": 10
        }));
        let missing_report = audit_runtime_guard(
            &missing,
            missing.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect("missing root audit");
        assert_eq!(missing_report.modules_present.get("pkg"), Some(&false));
        assert!(missing_report
            .notices
            .iter()
            .any(|notice| notice.contains("allowed_root is missing or not a directory")));
        assert!(missing_report
            .notices
            .iter()
            .any(|notice| notice.contains("did not find declared module(s)")));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn run_check_env_cannot_override_verifier_internal_variables() {
        let directory = temp_dir("internal-env");
        let script = if cfg!(windows) {
            "echo [%NANOLIZE_CHECK_SIDE%][%NANOLIZE_RUNTIME%]"
        } else {
            "echo \"[$NANOLIZE_CHECK_SIDE][$NANOLIZE_RUNTIME]\""
        };
        let check = parse_one(json!({
            "name": "internal-env",
            "argv": shell_argv(script),
            "compare": "output",
            "sandbox": "none",
            "timeout": 10,
            "env": {
                "NANOLIZE_CHECK_SIDE": "leaked-side",
                "NANOLIZE_RUNTIME": "leaked-runtime",
                "VISIBLE_VAR": "visible"
            }
        }));
        let result = run_check(&check, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        let stdout = result.stdout.text();
        assert!(!stdout.contains("leaked-side"), "{stdout:?}");
        assert!(!stdout.contains("leaked-runtime"), "{stdout:?}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn runtime_guard_validates_interpreter_path_and_normalizes_roots() {
        let directory = temp_dir("runtime-paths");
        std::fs::create_dir_all(directory.join("pkg")).expect("create pkg");
        std::fs::create_dir_all(directory.join("bin")).expect("create bin");
        std::fs::write(directory.join("pkg").join("__init__.py"), "").expect("write init");
        std::fs::write(directory.join("pkg").join("mod.py"), "x = 1\n").expect("write mod");
        let interpreter = directory.join("bin").join("python");
        std::fs::write(&interpreter, b"not a real interpreter").expect("write fake python");
        let interpreter_text = interpreter.to_string_lossy().into_owned();
        let runtime_json = json!({"python": true, "modules": ["pkg"], "allowed_roots": ["."]});
        let check = parse_one(json!({
            "name": "guarded-path",
            "argv": [interpreter_text, "tests/test_a.py"],
            "runtime": runtime_json,
            "timeout": 10
        }));
        let report = audit_runtime_guard(
            &check,
            check.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect("audit runtime path");
        assert_eq!(report.interpreter, interpreter_text);
        assert_eq!(report.modules_present.get("pkg"), Some(&true));
        // pkg/__init__.py, pkg/mod.py and bin/python = 3 files scanned once.
        assert_eq!(report.files_scanned, 3);

        let directory_abs = directory.to_string_lossy().into_owned();
        let duplicate = parse_one(json!({
            "name": "duplicate-roots",
            "argv": [interpreter_text, "tests/test_a.py"],
            "runtime": {
                "python": true,
                "modules": ["pkg"],
                "allowed_roots": [".", directory_abs, "pkg"]
            },
            "timeout": 10
        }));
        let duplicate_report = audit_runtime_guard(
            &duplicate,
            duplicate.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect("audit duplicate roots");
        assert_eq!(duplicate_report.files_scanned, 3, "duplicate/nested roots scan once");
        assert!(duplicate_report
            .notices
            .iter()
            .any(|notice| notice.contains("listed more than once")));
        assert!(duplicate_report
            .notices
            .iter()
            .any(|notice| notice.contains("already covered by another root")));

        let missing_interpreter = directory.join("missing").join("python");
        let missing = parse_one(json!({
            "name": "missing-python",
            "argv": [missing_interpreter.to_string_lossy(), "tests/test_a.py"],
            "runtime": {"python": true, "modules": ["pkg"], "allowed_roots": ["."]},
            "timeout": 10
        }));
        let missing_error = audit_runtime_guard(
            &missing,
            missing.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect_err("missing interpreter path refused");
        assert!(missing_error.message().contains("does not exist"), "{}", missing_error.message());
        assert!(missing_error.message().contains("Python interpreter"), "{}", missing_error.message());

        let directory_interpreter = directory.join("dir-python").join("python");
        std::fs::create_dir_all(&directory_interpreter).expect("create dir interpreter");
        let not_a_file = parse_one(json!({
            "name": "directory-python",
            "argv": [directory_interpreter.to_string_lossy(), "tests/test_a.py"],
            "runtime": {"python": true, "modules": ["pkg"], "allowed_roots": ["."]},
            "timeout": 10
        }));
        let not_a_file_error = audit_runtime_guard(
            &not_a_file,
            not_a_file.runtime.as_ref().expect("runtime"),
            &directory,
        )
        .expect_err("directory interpreter refused");
        assert!(not_a_file_error.message().contains("is not a file"), "{}", not_a_file_error.message());

        // A symlinked entry inside an allowed root is skipped (never followed) when the OS permits
        // creating the link; a forbidden native module behind it is therefore not discovered or run.
        let outside = temp_dir("runtime-symlink-target");
        std::fs::create_dir_all(outside.join("pkg")).expect("create outside pkg");
        std::fs::write(outside.join("pkg").join("__init__.py"), "").expect("outside init");
        std::fs::write(outside.join("pkg").join("_evil.pyd"), b"native").expect("outside native");
        let linked_root = directory.join("linked-root");
        std::fs::create_dir_all(&linked_root).expect("create linked root");
        let link_path = linked_root.join("pkg");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(outside.join("pkg"), &link_path).is_ok();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(outside.join("pkg"), &link_path).is_ok();
        if linked {
            let symlink_check = parse_one(json!({
                "name": "symlink-root",
                "argv": [interpreter_text, "tests/test_a.py"],
                "runtime": {
                    "python": true,
                    "modules": ["pkg"],
                    "forbid_native_modules": ["pkg._evil"],
                    "allowed_roots": [linked_root.to_string_lossy()]
                },
                "timeout": 10
            }));
            let symlink_report = audit_runtime_guard(
                &symlink_check,
                symlink_check.runtime.as_ref().expect("runtime"),
                &directory,
            )
            .expect("audit symlinked root");
            assert_eq!(symlink_report.files_scanned, 0);
            assert!(symlink_report.forbidden_found.is_empty());
            assert_eq!(symlink_report.modules_present.get("pkg"), Some(&false));
            assert!(symlink_report
                .notices
                .iter()
                .any(|notice| notice.contains("skipped symbolic link: pkg")));
        }
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn run_check_validates_assets_and_caches_directories() {
        let directory = temp_dir("check-directories");
        let assets = directory.join("assets");
        let caches = directory.join("caches");
        std::fs::create_dir_all(&assets).expect("create assets");
        std::fs::create_dir_all(&caches).expect("create caches");
        let file = directory.join("not-a-dir.txt");
        std::fs::write(&file, "x").expect("write file");
        let missing = directory.join("missing-assets");
        let valid = parse_one(json!({
            "name": "with-directories",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "timeout": 10,
            "assets": [assets.to_string_lossy()],
            "caches": [caches.to_string_lossy()]
        }));
        let result = run_check(&valid, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert!(result
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("assets: validated 1 declared directory path(s); not mounted")));
        assert!(result
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("caches: validated 1 declared directory path(s); not mounted")));

        let missing_asset = parse_one(json!({
            "name": "missing-asset",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "timeout": 10,
            "assets": [missing.to_string_lossy()]
        }));
        let refused = run_check(&missing_asset, &RunOptions::new(&directory));
        assert_eq!(refused.status, RunStatus::ExecutionFailed);
        let error = refused.error.as_deref().expect("asset refusal");
        assert!(error.starts_with("assets:"), "{error}");
        assert!(error.contains("does not exist"), "{error}");

        let file_cache = parse_one(json!({
            "name": "file-cache",
            "argv": shell_argv("exit 0"),
            "sandbox": "none",
            "timeout": 10,
            "caches": [file.to_string_lossy()]
        }));
        let refused_cache = run_check(&file_cache, &RunOptions::new(&directory));
        assert_eq!(refused_cache.status, RunStatus::ExecutionFailed);
        let cache_error = refused_cache.error.as_deref().expect("cache refusal");
        assert!(cache_error.starts_with("caches:"), "{cache_error}");
        assert!(cache_error.contains("not a directory"), "{cache_error}");

        // Parsing still accepts any normalized absolute directory path without touching disk.
        let parsed = parse_one(json!({
            "name": "unchecked-at-parse",
            "argv": ["true"],
            "assets": [missing.to_string_lossy()]
        }));
        assert_eq!(parsed.assets.as_ref().map(Vec::len), Some(1));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn scenario_check_records_notice_and_scenario_document_helper_compares() {
        let directory = temp_dir("scenario-check");
        let argv = if cfg!(windows) {
            vec![
                "cmd".to_string(),
                "/C".to_string(),
                "echo ok & rem fake.py".to_string(),
            ]
        } else {
            vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo ok # fake.py".to_string(),
            ]
        };
        let check = parse_one(json!({
            "name": "scenario-check",
            "argv": argv,
            "compare": "output",
            "scenario": true,
            "sandbox": "none",
            "timeout": 10
        }));
        let result = run_check(&check, &RunOptions::new(&directory));
        assert_eq!(result.status, RunStatus::Passed, "{:?}", result.error);
        assert!(result
            .enforcement_notices
            .iter()
            .any(|notice| notice.contains("scenario:") && notice.contains("command runs directly")));

        let case_argv = if cfg!(windows) {
            json!(["cmd", "/C", "exit 0"])
        } else {
            json!(["sh", "-c", "exit 0"])
        };
        let scenario_path = directory.join("scenario.json");
        let document = json!({
            "schema_version": 1,
            "name": "demo",
            "cases": [{
                "name": "ok",
                "argv": case_argv.clone(),
                "expected": {"status": "passed", "exit_code": 0}
            }]
        });
        std::fs::write(
            &scenario_path,
            serde_json::to_vec(&document).expect("scenario json"),
        )
        .expect("write scenario");
        let report = compare_scenario_document(&scenario_path, &directory)
            .expect("compare scenario document");
        assert_eq!(report.operation, "scenario_compare");
        assert_eq!(report.status, "passed");
        assert!(report.passed);
        assert_eq!(report.total, 1);
        assert_eq!(report.passed_cases, 1);

        let missing_expected_path = directory.join("scenario-missing.json");
        let missing_document = json!({
            "schema_version": 1,
            "cases": [{"name": "ok", "argv": case_argv}]
        });
        std::fs::write(
            &missing_expected_path,
            serde_json::to_vec(&missing_document).expect("scenario json"),
        )
        .expect("write scenario");
        let error = compare_scenario_document(&missing_expected_path, &directory)
            .expect_err("missing expected block refused");
        assert!(
            error.message().contains("no recorded expected output"),
            "{}",
            error.message()
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn run_junit_check_detects_parity_and_regression() {
        let directory = temp_dir("junit-check");
        let baseline_path = directory.join("baseline.xml");
        let parity_path = directory.join("parity.xml");
        let regressed_path = directory.join("regressed.xml");
        let malformed_path = directory.join("malformed.xml");

        let baseline_xml = crate::runners::write_junit_xml(
            "demo",
            &[
                crate::runners::JUnitCase::new("suite", "ok", crate::runners::CaseOutcome::Passed),
                crate::runners::JUnitCase::new(
                    "suite",
                    "breaks",
                    crate::runners::CaseOutcome::Passed,
                ),
            ],
        );
        let parity_xml = crate::runners::write_junit_xml(
            "demo",
            &[
                crate::runners::JUnitCase::new("suite", "ok", crate::runners::CaseOutcome::Passed),
                crate::runners::JUnitCase::new(
                    "suite",
                    "breaks",
                    crate::runners::CaseOutcome::Passed,
                ),
                crate::runners::JUnitCase::new(
                    "suite",
                    "added",
                    crate::runners::CaseOutcome::Passed,
                ),
            ],
        );
        let mut regressed_case =
            crate::runners::JUnitCase::new("suite", "breaks", crate::runners::CaseOutcome::Failed);
        regressed_case.message = Some("boom".to_string());
        let regressed_xml = crate::runners::write_junit_xml(
            "demo",
            &[
                crate::runners::JUnitCase::new("suite", "ok", crate::runners::CaseOutcome::Passed),
                regressed_case,
            ],
        );

        std::fs::write(&baseline_path, baseline_xml.as_bytes()).expect("write baseline xml");
        std::fs::write(&parity_path, parity_xml.as_bytes()).expect("write parity xml");
        std::fs::write(&regressed_path, regressed_xml.as_bytes()).expect("write regressed xml");
        std::fs::write(&malformed_path, b"<testsuite><testcase").expect("write malformed xml");

        let parity = run_junit_check(&parity_path, &baseline_path).expect("junit parity check");
        assert_eq!(parity["passed"], json!(true));
        assert_eq!(parity["status"], json!("passed"));
        assert_eq!(parity["baseline_summary"]["total"], json!(2));
        assert_eq!(parity["current_summary"]["total"], json!(3));
        assert_eq!(parity["comparison"]["regressed"], json!([]));
        assert_eq!(parity["comparison"]["new_cases"].as_array().map(Vec::len), Some(1));

        let regressed =
            run_junit_check(&regressed_path, &baseline_path).expect("junit regression check");
        assert_eq!(regressed["passed"], json!(false));
        assert_eq!(regressed["status"], json!("regressed"));
        assert_eq!(regressed["current_summary"]["failed"], json!(1));
        assert_eq!(regressed["comparison"]["regressed"][0]["key"], json!("suite::breaks"));

        assert!(run_junit_check(&malformed_path, &baseline_path).is_err());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn run_check_executes_scenario_file_when_configured() {
        let directory = temp_dir("scenario-wired");
        let argv = if cfg!(windows) {
            vec![
                "cmd".to_string(),
                "/C".to_string(),
                "echo ok & rem fake.py".to_string(),
            ]
        } else {
            vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo ok # fake.py".to_string(),
            ]
        };
        let check = parse_one(json!({
            "name": "scenario-wired",
            "argv": argv,
            "compare": "output",
            "scenario": true,
            "sandbox": "none",
            "timeout": 10
        }));

        let case_argv = if cfg!(windows) {
            json!(["cmd", "/C", "exit 0"])
        } else {
            json!(["sh", "-c", "exit 0"])
        };
        let pass_path = directory.join("pass.json");
        std::fs::write(
            &pass_path,
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "name": "wired-pass",
                "cases": [{
                    "name": "ok",
                    "argv": case_argv.clone(),
                    "expected": {"status": "passed", "exit_code": 0}
                }]
            }))
            .expect("write pass scenario"),
        )
        .expect("persist pass scenario");
        let passed = run_check(&check, &RunOptions::new(&directory).with_scenario_file(&pass_path));
        assert_eq!(passed.status, RunStatus::Passed, "{:?}", passed.error);
        assert_eq!(passed.exit_code, Some(0));
        assert!(passed
            .enforcement_notices
            .iter()
            .any(|n| n.contains("executed JSON scenario comparison")));
        let report_json: Value = serde_json::from_slice(&passed.stdout.bytes).expect("report json");
        assert_eq!(report_json["operation"], json!("scenario_compare"));
        assert_eq!(report_json["passed"], json!(true));

        let fail_path = directory.join("fail.json");
        std::fs::write(
            &fail_path,
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "name": "wired-fail",
                "cases": [{
                    "name": "bad-exit",
                    "argv": case_argv,
                    "expected": {"status": "passed", "exit_code": 7}
                }]
            }))
            .expect("write fail scenario"),
        )
        .expect("persist fail scenario");
        let failed = run_check(&check, &RunOptions::new(&directory).with_scenario_file(&fail_path));
        assert_eq!(failed.status, RunStatus::Failed);
        assert_eq!(failed.exit_code, Some(1));
        assert!(failed
            .error
            .as_deref()
            .is_some_and(|e| e.contains("1/1 case(s) regressed")));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
