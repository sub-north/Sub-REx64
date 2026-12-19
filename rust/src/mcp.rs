//! Native MCP stdio server core: newline-delimited JSON-RPC 2.0 over generic Read/Write.
//!
//! Implemented here:
//! - `initialize` (protocol version negotiation over MCP `2024-11-05`, `2025-03-26`, and
//!   `2025-06-18`, with `capabilities: {"tools": {}}` and `serverInfo.version: "1.0"`),
//!   `notifications/initialized` (no response), `ping` (`{}`), `tools/list`, and `tools/call`.
//! - The native 51-operation catalog (`operations` module), re-exported here as
//!   `operation_catalog()` and `operation_catalog_digest()`, and the production registry
//!   `operation_registry()`. `tools/list` advertises all 51 tools with MCP camelCase fields
//!   (`name`, `description`, `inputSchema`, `outputSchema`, `annotations`) in the original
//!   Python MCP server's registration order (`MCP_TOOL_ORDER`).
//! - `serve_stdio()`: serves the production registry over the process's real stdin/stdout
//!   until EOF, reserving stdout for newline-delimited JSON-RPC responses.
//! - Production `tools/call` dispatch: native handlers are wired for 28 catalog tools.
//!   CLI-backed through the current native executable's own Rust subcommands (explicit argv,
//!   no shell, bounded timeout/output capture, temporary inline JSON inputs cleaned on drop):
//!   `inspect_repository`, `discover_capabilities`, `plan_capabilities`, `audit_check_scope`,
//!   `capture_baseline`, and `verify_repository`. In-process native handlers:
//!   `operation_identity`, `propose_test_environment`, `query_agent_knowledge`,
//!   `capability_preview_status`, `stop_capability_preview`, `execution_review_status`,
//!   `task_doctor`, `job_state`, and `job_operation` (`step` via the deterministic
//!   `job_runtime` runner, plus native read/debug actions `state`, `status`, `journal` and
//!   `artifact`; the remaining actions return explicit unsupported errors naming the
//!   unported controller/agent-runner subsystem). Native job-store control handlers:
//!   `execution_job_status`, `hold_execution_job`, `cancel_execution_job`,
//!   `cleanup_execution_job` and `resume_execution_job` (persisted native `job_runtime`
//!   state/journal updates with bounded, symlink-safe paths and checkpoint validation).
//!   Native static/read-only handlers: `discover_performance_claims` (bounded static
//!   working-tree scanner) and `run_dashboard_status` (stored run-state read only).
//!   Lightweight/partial native handlers (not full upstream parity): `prepare_codegraph`
//!   (checks `allow_execution`, no npm download needed for native index), `build_code_index`
//!   (JSON `StructureIndex` via `scope_ext`, not upstream SQLite codegraph),
//!   `bind_understanding` (attaches `understanding` block from an existing JSON index, no
//!   full import-resolved site report), `propose_contract` (static symbol-surface proposal
//!   only; `carry`/`recover`/`inputs` unsupported and marked in output), and
//!   `open_input_branch` / `close_input_branch` (local git worktree checkpoint create/remove
//!   via `runtime_ext`, without full upstream branch-lifecycle checks).
//!   Arguments are checked against the catalog schema first; an unknown parameter is refused
//!   with the original `name: unknown parameter ... (parameters: ...)` tool error. The other
//!   23 known catalog tools return a normal MCP tool-error result (`isError: true`, no
//!   JSON-RPC error) naming the unported native subsystem, so calls fail fast instead of
//!   hanging or faking success. Unknown tool names are rejected with JSON-RPC `-32602` before
//!   dispatch.
//! - A registry-driven `ToolRegistry` trait with an in-memory `InMemoryRegistry` and two small
//!   placeholder example tools (`echo`, `identity`) used by the protocol tests (`example_registry`).
//!   Those placeholders are not part of the Nanolize operation catalog.
//! - JSON-RPC errors for malformed JSON (-32700), invalid requests (-32600), unknown methods
//!   (-32601), and invalid params/unknown tools (-32602). Expected tool-execution failures
//!   are returned as a `CallToolResult` with `isError: true`, as MCP hosts expect.
//! - One compact JSON response per line, flushed as it is written; notifications and blank
//!   lines produce no response.
//!
//! Remaining wiring for the shipping binary:
//! - Route the other 23 catalog tools' `tools/call` handlers to the native live review/job
//!   controller, agent runner/designer, evidence store, environment preparation, codegraph,
//!   report publishing, dashboard service and process-supervisor implementations once ported.
//!   Until then those calls return the explicit `isError: true` "not yet wired" result naming
//!   the missing native subsystem.
//! - Optional protocol surface not advertised today: pagination cursors on `tools/list`,
//!   initialization-state gating, and prompts/resources capabilities. The reference server
//!   advertises tools only.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use crate::operations::{ToolAnnotations, operation_catalog, operation_catalog_digest};

pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
pub const SERVER_NAME: &str = "nanolize";
pub const SERVER_VERSION: &str = "1.0";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// Identity and optional presentation fields reported by `initialize`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
    pub instructions: Option<String>,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            name: SERVER_NAME.to_string(),
            title: Some("nanolize — simplify code with evidence".to_string()),
            version: SERVER_VERSION.to_string(),
            instructions: None,
        }
    }
}

/// One tool advertised by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

impl ToolSpec {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            title: None,
            description: Some(description.into()),
            input_schema,
            output_schema: None,
            annotations: None,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn with_output_schema(mut self, schema: Value) -> Self {
        self.output_schema = Some(schema);
        self
    }

    pub fn with_annotations(mut self, annotations: ToolAnnotations) -> Self {
        self.annotations = Some(annotations);
        self
    }
}

/// An expected tool failure, reported to the host as a result with `isError: true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    message: String,
}

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ToolError {}

/// The `tools/call` result payload: content blocks, optional structured content, and error flag.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
}

impl ToolCallResult {
    /// A plain text content block.
    pub fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            content: vec![json!({"type": "text", "text": text})],
            structured_content: None,
            is_error: false,
        }
    }

    /// Structured JSON result: `structuredContent` plus a JSON text block in `content`.
    pub fn structured(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "null".to_string());
        Self {
            content: vec![json!({"type": "text", "text": text})],
            structured_content: Some(value),
            is_error: false,
        }
    }

    /// A tool execution error result (`isError: true`) with a text content block.
    pub fn error(message: impl Into<String>) -> Self {
        let mut result = Self::text(message);
        result.is_error = true;
        result
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("content".to_string(), Value::Array(self.content.clone()));
        if let Some(structured) = &self.structured_content {
            map.insert("structuredContent".to_string(), structured.clone());
        }
        map.insert("isError".to_string(), Value::Bool(self.is_error));
        Value::Object(map)
    }
}

/// The tool registry behind `tools/list` and `tools/call`.
pub trait ToolRegistry {
    /// The tools advertised by `tools/list`, in the order they should be listed.
    fn list_tools(&self) -> Vec<ToolSpec>;

    /// Run a registered tool with a JSON object of arguments.
    ///
    /// `Ok` is returned as the `tools/call` result (and may itself set `is_error`). `Err` for
    /// a known tool is reported as a tool execution error (`isError: true`). The server
    /// rejects unknown tool names with JSON-RPC `-32602` before calling this method.
    fn call_tool(
        &mut self,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolCallResult, ToolError>;
}

type ToolHandler = Box<dyn FnMut(&Map<String, Value>) -> Result<ToolCallResult, ToolError>>;

struct RegisteredTool {
    spec: ToolSpec,
    handler: ToolHandler,
}

/// A small in-memory `ToolRegistry` for tests and for wiring individual tools incrementally.
#[derive(Default)]
pub struct InMemoryRegistry {
    tools: Vec<RegisteredTool>,
}

impl InMemoryRegistry {
    pub fn new() -> Self {
        Self { tools: Vec::new() }
    }

    /// Register a tool, replacing an existing registration with the same name in place.
    pub fn register<F>(&mut self, spec: ToolSpec, handler: F) -> &mut Self
    where
        F: FnMut(&Map<String, Value>) -> Result<ToolCallResult, ToolError> + 'static,
    {
        let entry = RegisteredTool {
            spec,
            handler: Box::new(handler),
        };
        if let Some(existing) = self
            .tools
            .iter_mut()
            .find(|tool| tool.spec.name == entry.spec.name)
        {
            *existing = entry;
        } else {
            self.tools.push(entry);
        }
        self
    }

    /// Builder-style registration.
    pub fn with_tool<F>(mut self, spec: ToolSpec, handler: F) -> Self
    where
        F: FnMut(&Map<String, Value>) -> Result<ToolCallResult, ToolError> + 'static,
    {
        self.register(spec, handler);
        self
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

impl ToolRegistry for InMemoryRegistry {
    fn list_tools(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|tool| tool.spec.clone()).collect()
    }

    fn call_tool(
        &mut self,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolCallResult, ToolError> {
        match self
            .tools
            .iter_mut()
            .find(|tool| tool.spec.name == name)
        {
            Some(tool) => (tool.handler)(arguments),
            None => Err(ToolError::new(format!("unknown tool: {name}"))),
        }
    }
}

fn read_only_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: true,
        destructive_hint: false,
        idempotent_hint: true,
        open_world_hint: false,
    }
}

/// Placeholder example registry with an `echo` text tool and an `identity` structured tool.
///
/// These exist to exercise the protocol core and are not part of the Nanolize operation
/// catalog; production wiring replaces this registry with the real native tools.
pub fn example_registry() -> InMemoryRegistry {
    let mut registry = InMemoryRegistry::new();
    registry.register(
        ToolSpec::new(
            "echo",
            "Return the given text unchanged. Placeholder example tool for the MCP core.",
            json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Text to return."}
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        )
        .with_output_schema(json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"]
        }))
        .with_annotations(read_only_annotations()),
        |arguments| {
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("echo: text must be a string"))?;
            Ok(ToolCallResult {
                content: vec![json!({"type": "text", "text": text})],
                structured_content: Some(json!({"text": text})),
                is_error: false,
            })
        },
    );
    registry.register(
        ToolSpec::new(
            "identity",
            "Return the arguments object unchanged as structured content. Placeholder example tool for the MCP core.",
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": true
            }),
        )
        .with_annotations(read_only_annotations()),
        |arguments| Ok(ToolCallResult::structured(Value::Object(arguments.clone()))),
    );
    registry
}

/// The original Python MCP server's tool registration order for `tools/list`.
///
/// This differs from `operation_catalog()`'s name-sorted order and preserves the order in which
/// `@server.tool(...)` decorated the 51 operations in `nanolize.mcp_server`.
pub const MCP_TOOL_ORDER: [&str; 51] = [
    "inspect_repository",
    "capture_baseline",
    "verify_repository",
    "discover_capabilities",
    "plan_capabilities",
    "propose_contract",
    "open_input_branch",
    "close_input_branch",
    "build_agent_knowledge",
    "export_agent_knowledge",
    "query_agent_knowledge",
    "bind_understanding",
    "capture_capability_baseline",
    "design_leaf_tests",
    "verify_capability_scope",
    "audit_check_scope",
    "check_installation",
    "create_run_report",
    "publish_report_site",
    "report_publication_status",
    "share_capability_preview",
    "capability_preview_status",
    "stop_capability_preview",
    "start_execution_review",
    "execution_review_status",
    "stop_execution_review",
    "submit_execution_review",
    "propose_test_environment",
    "prepare_test_environment",
    "prepare_codegraph",
    "build_code_index",
    "start_run_dashboard",
    "record_run_progress",
    "run_dashboard_status",
    "stop_run_dashboard",
    "stop_nanolize_processes",
    "operation_identity",
    "discover_evidence",
    "discover_performance_claims",
    "inspect_evidence",
    "export_verification_bundle",
    "verify_verification_bundle",
    "task_doctor",
    "try_runners",
    "execution_job_status",
    "cancel_execution_job",
    "resume_execution_job",
    "cleanup_execution_job",
    "hold_execution_job",
    "job_state",
    "job_operation",
];

/// The 28 catalog operations with native `tools/call` handlers in this module.
/// (The last 6 are lightweight/partial native implementations; see module docs.)
pub const WIRED_OPERATIONS: [&str; 28] = [
    "inspect_repository",
    "capture_baseline",
    "verify_repository",
    "discover_capabilities",
    "plan_capabilities",
    "query_agent_knowledge",
    "audit_check_scope",
    "capability_preview_status",
    "stop_capability_preview",
    "execution_review_status",
    "propose_test_environment",
    "run_dashboard_status",
    "operation_identity",
    "discover_performance_claims",
    "task_doctor",
    "execution_job_status",
    "cancel_execution_job",
    "resume_execution_job",
    "cleanup_execution_job",
    "hold_execution_job",
    "job_state",
    "job_operation",
    "prepare_codegraph",
    "build_code_index",
    "bind_understanding",
    "propose_contract",
    "open_input_branch",
    "close_input_branch",
];

/// Build the production registry with all 51 catalog operations.
///
/// Each `ToolSpec` carries the catalog's description, `inputSchema`, `outputSchema`, and
/// annotations. Handlers implement 28 native operations (see module docs; 6 are
/// lightweight/partial); the other 23 known tools return a structured MCP tool-error result
/// (`isError: true`) naming the unported native subsystem.
pub fn operation_registry() -> InMemoryRegistry {
    let catalog = operation_catalog();
    let mut registry = InMemoryRegistry::new();
    for name in MCP_TOOL_ORDER {
        let entry = catalog
            .iter()
            .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
            .unwrap_or_else(|| panic!("operation catalog is missing {name}"));
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string);
        let input_schema = entry
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        let output_schema = entry.get("output_schema").cloned();
        let annotations = entry
            .get("annotations")
            .and_then(Value::as_object)
            .map(|values| ToolAnnotations {
                read_only_hint: values
                    .get("readOnlyHint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                destructive_hint: values
                    .get("destructiveHint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                idempotent_hint: values
                    .get("idempotentHint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                open_world_hint: values
                    .get("openWorldHint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        let spec = ToolSpec {
            name: name.to_string(),
            title: None,
            description,
            input_schema,
            output_schema,
            annotations,
        };
        let tool_name = name.to_string();
        registry.register(spec, move |arguments| call_operation(&tool_name, arguments));
    }
    registry
}

const STALE_SKILL: &str = "If a skill of the nanolize plugin told you to pass it, the plugin's skills are older than this runtime: install the plugin again.";
const UNKNOWN_PARAM_LIMIT: usize = 20;
const UNKNOWN_PARAM_NAMED: usize = 80;

fn argument_required_string<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a str, ToolError> {
    match arguments.get(name) {
        Some(Value::String(value)) => Ok(value),
        Some(Value::Null) | None => Err(ToolError::new(format!(
            "ValueError: {name} is required"
        ))),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a string"
        ))),
    }
}

fn argument_string_default<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
    default: &'a str,
) -> Result<&'a str, ToolError> {
    match arguments.get(name) {
        None => Ok(default),
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a string"
        ))),
    }
}

fn argument_nullable_string<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, ToolError> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a string or null"
        ))),
    }
}

fn argument_bool_default(
    arguments: &Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, ToolError> {
    match arguments.get(name) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a boolean"
        ))),
    }
}

fn argument_i64_default(
    arguments: &Map<String, Value>,
    name: &str,
    default: i64,
) -> Result<i64, ToolError> {
    match arguments.get(name) {
        None => Ok(default),
        Some(Value::Number(number)) => number.as_i64().ok_or_else(|| {
            ToolError::new(format!("ValueError: {name} must be an integer"))
        }),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be an integer"
        ))),
    }
}

fn argument_nullable_i64(
    arguments: &Map<String, Value>,
    name: &str,
) -> Result<Option<i64>, ToolError> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_i64().map(Some).ok_or_else(|| {
            ToolError::new(format!("ValueError: {name} must be an integer or null"))
        }),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be an integer or null"
        ))),
    }
}

fn argument_f64_default(
    arguments: &Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, ToolError> {
    match arguments.get(name) {
        None => Ok(default),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| ToolError::new(format!("ValueError: {name} must be a finite number"))),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a finite number"
        ))),
    }
}

fn argument_nullable_f64(
    arguments: &Map<String, Value>,
    name: &str,
) -> Result<Option<f64>, ToolError> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or_else(|| {
                ToolError::new(format!("ValueError: {name} must be a finite number or null"))
            }),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a finite number or null"
        ))),
    }
}

fn argument_nullable_string_array(
    arguments: &Map<String, Value>,
    name: &str,
) -> Result<Option<Vec<String>>, ToolError> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => values.push(text.clone()),
                    _ => {
                        return Err(ToolError::new(format!(
                            "ValueError: {name} must be a list of strings"
                        )));
                    }
                }
            }
            Ok(Some(values))
        }
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a list of strings or null"
        ))),
    }
}

fn argument_nullable_object<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a Value>, ToolError> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) if value.is_object() => Ok(Some(value)),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be an object or null"
        ))),
    }
}

fn argument_required_array<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a [Value], ToolError> {
    match arguments.get(name) {
        Some(Value::Array(items)) => Ok(items.as_slice()),
        Some(Value::Null) | None => Err(ToolError::new(format!(
            "ValueError: {name} is required"
        ))),
        Some(_) => Err(ToolError::new(format!(
            "ValueError: {name} must be a list"
        ))),
    }
}

fn validate_path_text(name: &str, value: &str, positional: bool) -> Result<(), ToolError> {
    if value.trim().is_empty() {
        return Err(ToolError::new(format!(
            "ValueError: {name} must not be empty"
        )));
    }
    if value.contains('\0') {
        return Err(ToolError::new(format!(
            "ValueError: {name} must not contain NUL"
        )));
    }
    if positional && value.starts_with('-') {
        return Err(ToolError::new(format!(
            "ValueError: {name} must not start with '-'"
        )));
    }
    Ok(())
}

static NATIVE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Temporary JSON input file used to pass inline objects to native CLI subcommands.
struct TempJsonFile {
    directory: PathBuf,
    path: PathBuf,
}

impl TempJsonFile {
    fn new(label: &str, value: &Value) -> Result<Self, ToolError> {
        let bytes = serde_json::to_vec(value)
            .map_err(|error| ToolError::new(format!("ValueError: cannot encode {label}: {error}")))?;
        let sequence = NATIVE_TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory = std::env::temp_dir().join(format!(
            "subnano-mcp-{label}-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).map_err(|error| {
            ToolError::new(format!(
                "OSError: cannot create temporary directory {}: {error}",
                directory.display()
            ))
        })?;
        let path = directory.join("input.json");
        if let Err(error) = std::fs::write(&path, bytes) {
            let _ = std::fs::remove_dir_all(&directory);
            return Err(ToolError::new(format!(
                "OSError: cannot write temporary file {}: {error}",
                path.display()
            )));
        }
        Ok(Self { directory, path })
    }

    fn path_string(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempJsonFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

const NATIVE_CLI_MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;
const NATIVE_CLI_MAX_STDERR_BYTES: usize = 1024 * 1024;
const NATIVE_CLI_STATIC_TIMEOUT: Duration = Duration::from_secs(300);

fn read_bounded_stream(mut stream: impl Read, limit: usize) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                if buffer.len() < limit {
                    let take = count.min(limit - buffer.len());
                    buffer.extend_from_slice(&chunk[..take]);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buffer
}

struct NativeCliOutput {
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

/// Run the current native executable with explicit argv (never through a shell) and bounded
/// timeout/output capture. Stdout/stderr are drained on background threads so a chatty child
/// cannot block on a full pipe.
fn run_native_cli(args: &[String], timeout: Duration) -> Result<NativeCliOutput, ToolError> {
    let executable = std::env::current_exe().map_err(|error| {
        ToolError::new(format!(
            "OSError: cannot locate the native executable: {error}"
        ))
    })?;
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        ToolError::new(format!(
            "OSError: cannot start the native executable: {error}"
        ))
    })?;
    let stdout_stream = child.stdout.take().ok_or_else(|| {
        ToolError::new("RuntimeError: native executable stdout pipe was not captured")
    })?;
    let stderr_stream = child.stderr.take().ok_or_else(|| {
        ToolError::new("RuntimeError: native executable stderr pipe was not captured")
    })?;
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    let _stdout_reader = std::thread::spawn(move || {
        let bytes = read_bounded_stream(stdout_stream, NATIVE_CLI_MAX_STDOUT_BYTES);
        let _ = stdout_tx.send(bytes);
    });
    let _stderr_reader = std::thread::spawn(move || {
        let bytes = read_bounded_stream(stderr_stream, NATIVE_CLI_MAX_STDERR_BYTES);
        let _ = stderr_tx.send(bytes);
    });
    let deadline = Instant::now() + timeout;
    let mut exit_status = None;
    let mut timed_out = false;
    let mut wait_error: Option<String> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_status = Some(status);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                wait_error = Some(error.to_string());
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())));
    }
    if let Some(error) = wait_error {
        return Err(ToolError::new(format!(
            "RuntimeError: native executable wait failed: {error}"
        )));
    }
    let grace = Duration::from_secs(2);
    let stdout = stdout_rx.recv_timeout(grace).unwrap_or_default();
    let stderr = stderr_rx.recv_timeout(grace).unwrap_or_default();
    Ok(NativeCliOutput {
        status_code: exit_status.and_then(|status| status.code()),
        stdout,
        stderr,
        timed_out,
    })
}

fn native_cli_json(args: &[String], timeout: Duration) -> Result<Value, ToolError> {
    let output = run_native_cli(args, timeout)?;
    if output.timed_out {
        return Err(ToolError::new(format!(
            "TimeoutError: native command did not finish within {} seconds",
            timeout.as_secs()
        )));
    }
    let stdout_text = String::from_utf8_lossy(&output.stdout);
    if let Ok(value) = serde_json::from_str::<Value>(stdout_text.trim()) {
        if value.is_object() {
            return Ok(value);
        }
    }
    let stderr_text = String::from_utf8_lossy(&output.stderr);
    let stderr_trim = stderr_text.trim();
    if !stderr_trim.is_empty() {
        return Err(ToolError::new(stderr_trim.to_string()));
    }
    let stdout_trim = stdout_text.trim();
    if !stdout_trim.is_empty() {
        let preview: String = stdout_trim.chars().take(2000).collect();
        return Err(ToolError::new(format!(
            "RuntimeError: native command exited with status {:?} and returned non-JSON output: {preview}",
            output.status_code
        )));
    }
    Err(ToolError::new(format!(
        "RuntimeError: native command exited with status {:?} and no output",
        output.status_code
    )))
}

fn cli_args_inspect(path: &str, scope: &str, limit: i64) -> Vec<String> {
    vec![
        "inspect".to_string(),
        path.to_string(),
        "--scope".to_string(),
        scope.to_string(),
        "--limit".to_string(),
        limit.to_string(),
        "--json".to_string(),
    ]
}

fn cli_args_discover(path: &str) -> Vec<String> {
    vec!["discover".to_string(), path.to_string(), "--json".to_string()]
}

fn cli_args_plan(
    path: &str,
    manifest_file: &str,
    scope_mode: &str,
    plan_output: Option<&str>,
    html_output: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "plan".to_string(),
        path.to_string(),
        "--capabilities".to_string(),
        manifest_file.to_string(),
        "--retain".to_string(),
        "50".to_string(),
        "--scope".to_string(),
        scope_mode.to_string(),
        "--json".to_string(),
    ];
    if let Some(output) = plan_output {
        args.push("--output".to_string());
        args.push(output.to_string());
    }
    if let Some(html) = html_output {
        args.push("--html".to_string());
        args.push(html.to_string());
    }
    args
}

fn cli_args_scope_audit(path: &str, plan_file: &str) -> Vec<String> {
    vec![
        "scope-audit".to_string(),
        path.to_string(),
        "--plan".to_string(),
        plan_file.to_string(),
        "--json".to_string(),
    ]
}

fn cli_args_baseline(path: &str, checks_file: &str, output: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "baseline".to_string(),
        path.to_string(),
        "--checks".to_string(),
        checks_file.to_string(),
        "--json".to_string(),
    ];
    if let Some(output) = output {
        args.push("--output".to_string());
        args.push(output.to_string());
    }
    args
}

fn cli_args_verify(path: &str, baseline_path: &str) -> Vec<String> {
    vec![
        "verify".to_string(),
        path.to_string(),
        "--baseline".to_string(),
        baseline_path.to_string(),
        "--json".to_string(),
    ]
}

fn unwired_reason(name: &str) -> &'static str {
    match name {
        "start_execution_review" | "submit_execution_review" | "stop_execution_review" => {
            "live execution review service and agent runner subsystem is not ported"
        }
        "create_run_report" | "publish_report_site" => {
            "report site generation and GitHub Pages publishing subsystem is not ported"
        }
        "report_publication_status" => {
            "GitHub Pages deployment refresh and anonymous verification subsystem is not ported"
        }
        "share_capability_preview" => {
            "cloudflared public preview worker subsystem is not ported"
        }
        "start_run_dashboard" | "record_run_progress" | "stop_run_dashboard" => {
            "run-dashboard HTTP service and run registry writer subsystem is not ported"
        }
        "prepare_test_environment" | "check_installation" => {
            "venv/pip/Node test environment preparation subsystem is not ported"
        }
        "discover_evidence"
        | "inspect_evidence"
        | "export_verification_bundle"
        | "verify_verification_bundle" => {
            "evidence store and portable verification bundle subsystem is not ported"
        }
        "export_agent_knowledge" | "build_agent_knowledge" => {
            "agent knowledge package builder/export subsystem is not ported"
        }
        "design_leaf_tests" | "try_runners" => {
            "agent runner/designer execution subsystem is not ported"
        }
        "capture_capability_baseline" | "verify_capability_scope" => {
            "capability baseline evidence store and scoped verification runner subsystem is not ported"
        }
        "stop_nanolize_processes" => {
            "cross-process job/review/dashboard/MCP process supervisor is not ported"
        }
        _ => "required native subsystem is not ported",
    }
}

fn call_operation(
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    if let Some(definition) = crate::operations::find_operation(name) {
        let mut known: Vec<&str> = definition
            .properties
            .iter()
            .map(|property| property.name)
            .collect();
        known.sort_unstable();
        let mut unknown: Vec<&str> = arguments
            .keys()
            .map(String::as_str)
            .filter(|key| !known.contains(key))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            let listed = unknown
                .iter()
                .take(UNKNOWN_PARAM_LIMIT)
                .map(|key| key.chars().take(UNKNOWN_PARAM_NAMED).collect::<String>())
                .collect::<Vec<_>>()
                .join(", ");
            let parameters = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            return Ok(ToolCallResult::error(format!(
                "{name}: unknown parameter {listed} (parameters: {parameters}). {STALE_SKILL}"
            )));
        }
    }
    match name {
        "operation_identity" => call_operation_identity(arguments),
        "propose_test_environment" => {
            let path = argument_required_string(arguments, "path")?;
            validate_path_text("path", path, false)?;
            match crate::operations::propose_test_environment(path) {
                Ok(value) => Ok(ToolCallResult::structured(value)),
                Err(message) => Err(ToolError::new(message)),
            }
        }
        "query_agent_knowledge" => call_query_agent_knowledge(arguments),
        "capability_preview_status" => {
            let preview_id = argument_required_string(arguments, "preview_id")?;
            match crate::operations::capability_preview_status(preview_id) {
                Ok(value) => Ok(ToolCallResult::structured(value)),
                Err(message) => Err(ToolError::new(message)),
            }
        }
        "execution_review_status" => {
            let state_root = argument_required_string(arguments, "state_root")?;
            let review_id = argument_required_string(arguments, "review_id")?;
            match crate::operations::execution_review_status(state_root, review_id) {
                Ok(value) => Ok(ToolCallResult::structured(value)),
                Err(message) => Err(ToolError::new(message)),
            }
        }
        "stop_capability_preview" => {
            let preview_id = argument_required_string(arguments, "preview_id")?;
            match crate::operations::stop_capability_preview(preview_id) {
                Ok(value) => Ok(ToolCallResult::structured(value)),
                Err(message) => Err(ToolError::new(message)),
            }
        }
        "inspect_repository" => call_inspect_repository(arguments),
        "discover_capabilities" => call_discover_capabilities(arguments),
        "plan_capabilities" => call_plan_capabilities(arguments),
        "audit_check_scope" => call_audit_check_scope(arguments),
        "capture_baseline" => call_capture_baseline(arguments),
        "verify_repository" => call_verify_repository(arguments),
        "task_doctor" => call_task_doctor(arguments),
        "job_state" => call_job_state(arguments),
        "job_operation" => call_job_operation(arguments),
        "execution_job_status" => call_execution_job_status(arguments),
        "hold_execution_job" => call_hold_execution_job(arguments),
        "cancel_execution_job" => call_cancel_execution_job(arguments),
        "cleanup_execution_job" => call_cleanup_execution_job(arguments),
        "resume_execution_job" => call_resume_execution_job(arguments),
        "discover_performance_claims" => call_discover_performance_claims(arguments),
        "run_dashboard_status" => call_run_dashboard_status(arguments),
        "prepare_codegraph" => call_prepare_codegraph(arguments),
        "build_code_index" => call_build_code_index(arguments),
        "bind_understanding" => call_bind_understanding(arguments),
        "propose_contract" => call_propose_contract(arguments),
        "open_input_branch" => call_open_input_branch(arguments),
        "close_input_branch" => call_close_input_branch(arguments),
        _ => Ok(ToolCallResult::error(format!(
            "tool `{name}` is listed in the native operation catalog but is not yet wired in this native Rust MCP server: {}; no action was performed",
            unwired_reason(name)
        ))),
    }
}

fn call_inspect_repository(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let scope = argument_string_default(arguments, "scope", ".")?;
    if scope.contains('\0') {
        return Err(ToolError::new(
            "ValueError: scope must not contain NUL",
        ));
    }
    let limit = argument_i64_default(arguments, "limit", 20)?;
    if !(1..=100).contains(&limit) {
        return Err(ToolError::new(
            "ValueError: limit must be between 1 and 100",
        ));
    }
    let args = cli_args_inspect(path, scope, limit);
    let value = native_cli_json(&args, NATIVE_CLI_STATIC_TIMEOUT)?;
    Ok(ToolCallResult::structured(value))
}

fn call_discover_capabilities(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let entrypoints = argument_nullable_string_array(arguments, "entrypoints")?;
    if entrypoints.as_ref().is_some_and(|items| !items.is_empty()) {
        return Err(ToolError::new(
            "ValueError: discover_capabilities entrypoint selection is not supported by the native discovery command yet; omit entrypoints or pass null/[]",
        ));
    }
    let output = argument_nullable_string(arguments, "output")?;
    if let Some(output) = output {
        validate_path_text("output", output, false)?;
    }
    let args = cli_args_discover(path);
    let value = native_cli_json(&args, NATIVE_CLI_STATIC_TIMEOUT)?;
    let answer = match output {
        Some(output) => crate::operations::write_discovery_output(value, output, path)
            .map_err(ToolError::new)?,
        None => value,
    };
    Ok(ToolCallResult::structured(answer))
}

fn call_plan_capabilities(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let manifest = argument_nullable_object(arguments, "manifest")?;
    let manifest_path = argument_nullable_string(arguments, "manifest_path")?;
    if manifest.is_some() && manifest_path.is_some() {
        return Err(ToolError::new(
            "ValueError: Give the manifest itself or manifest_path, not both",
        ));
    }
    if manifest.is_none() && manifest_path.is_none() {
        return Err(ToolError::new(
            "ValueError: Give the manifest itself or manifest_path",
        ));
    }
    if let Some(manifest_path) = manifest_path {
        validate_path_text("manifest_path", manifest_path, false)?;
    }
    let retain_percent = argument_f64_default(arguments, "retain_percent", 50.0)?;
    if retain_percent != 50.0 {
        return Err(ToolError::new(
            "ValueError: plan_capabilities retain_percent other than 50 is not supported by the native planner yet",
        ));
    }
    let locked = argument_nullable_string_array(arguments, "locked")?;
    if locked.as_ref().is_some_and(|items| !items.is_empty()) {
        return Err(ToolError::new(
            "ValueError: plan_capabilities locked capability selection is not supported by the native planner yet",
        ));
    }
    let excluded = argument_nullable_string_array(arguments, "excluded")?;
    let excluded_selects_all = match &excluded {
        Some(items) if items.is_empty() => true,
        Some(_) => {
            return Err(ToolError::new(
                "ValueError: plan_capabilities excluded capability selection is not supported by the native planner yet",
            ));
        }
        None => false,
    };
    let html_output = argument_nullable_string(arguments, "html_output")?;
    if let Some(html) = html_output {
        validate_path_text("html_output", html, false)?;
    }
    let scope_preset = argument_nullable_string(arguments, "scope_preset")?;
    if let Some(preset) = scope_preset {
        validate_path_text("scope_preset", preset, false)?;
        if preset.contains('\0') {
            return Err(ToolError::new(
                "ValueError: scope_preset must not contain NUL",
            ));
        }
    }
    let plan_output = argument_nullable_string(arguments, "plan_output")?;
    if let Some(output) = plan_output {
        validate_path_text("plan_output", output, false)?;
    }
    let state_root = argument_nullable_string(arguments, "state_root")?;
    if let Some(state_root) = state_root {
        validate_path_text("state_root", state_root, false)?;
        return Err(ToolError::new(
            "ValueError: plan_capabilities state_root scope-check persistence is not supported by the native planner yet",
        ));
    }
    let temp_manifest;
    let manifest_file = match (manifest, manifest_path) {
        (Some(value), _) => {
            temp_manifest = TempJsonFile::new("plan-manifest", value)?;
            temp_manifest.path_string()
        }
        (None, Some(path)) => path.to_string(),
        _ => unreachable!("manifest presence checked above"),
    };
    let scope_mode = if excluded_selects_all {
        "all"
    } else {
        scope_preset.unwrap_or("core")
    };
    let args = cli_args_plan(
        path,
        &manifest_file,
        scope_mode,
        plan_output,
        html_output,
    );
    let value = native_cli_json(&args, Duration::from_secs(600))?;
    Ok(ToolCallResult::structured(value))
}

fn call_audit_check_scope(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let plan = argument_nullable_object(arguments, "plan")?;
    let plan_path = argument_nullable_string(arguments, "plan_path")?;
    if plan.is_some() && plan_path.is_some() {
        return Err(ToolError::new(
            "ValueError: Give the plan itself or plan_path, not both",
        ));
    }
    if plan.is_none() && plan_path.is_none() {
        return Err(ToolError::new(
            "ValueError: plan or plan_path is required",
        ));
    }
    if let Some(plan_path) = plan_path {
        validate_path_text("plan_path", plan_path, false)?;
    }
    let check_name = argument_nullable_string(arguments, "check")?;
    if let Some(name) = check_name {
        if name.trim().is_empty() {
            return Err(ToolError::new(
                "ValueError: check must not be empty",
            ));
        }
    }
    let temp_plan;
    let plan_file = match (plan, plan_path) {
        (Some(value), _) => {
            temp_plan = TempJsonFile::new("scope-plan", value)?;
            temp_plan.path_string()
        }
        (None, Some(path)) => path.to_string(),
        _ => unreachable!("plan presence checked above"),
    };
    let args = cli_args_scope_audit(path, &plan_file);
    let value = native_cli_json(&args, NATIVE_CLI_STATIC_TIMEOUT)?;
    let answer = crate::operations::audit_check_scope_answer(value, check_name)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(answer))
}

fn call_capture_baseline(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let checks = argument_required_array(arguments, "checks")?;
    let parsed = crate::verification::parse_checks(&Value::Array(checks.to_vec()))
        .map_err(|error| ToolError::new(format!("ValueError: {}", error.message())))?;
    let output = argument_nullable_string(arguments, "output")?;
    if let Some(output) = output {
        validate_path_text("output", output, false)?;
    }
    let scope = argument_string_default(arguments, "scope", ".")?;
    if scope != "." {
        return Err(ToolError::new(
            "ValueError: capture_baseline scope other than '.' is not supported by the native baseline command",
        ));
    }
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    if !allow_execution {
        return Err(ToolError::new(
            "ValueError: allow_execution=True is required to execute checks in capture_baseline",
        ));
    }
    let temp_checks = TempJsonFile::new("baseline-checks", &Value::Array(checks.to_vec()))?;
    let args = cli_args_baseline(path, &temp_checks.path_string(), output);
    let total_seconds: f64 = parsed.iter().map(|check| check.timeout * 2.0).sum();
    let timeout_seconds = ((total_seconds + 60.0).ceil() as u64).clamp(30, 86_400);
    let value = native_cli_json(&args, Duration::from_secs(timeout_seconds))?;
    Ok(ToolCallResult::structured(value))
}

fn baseline_duration_seconds(root: &str, baseline_path: &str) -> u64 {
    let direct = Path::new(baseline_path).to_path_buf();
    let candidate = if direct.is_absolute() || direct.exists() {
        direct
    } else {
        Path::new(root).join(&direct)
    };
    if let Ok(bytes) = std::fs::read(&candidate) {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(checks) = value.get("checks").and_then(Value::as_array) {
                let total: f64 = checks
                    .iter()
                    .map(|check| check.get("timeout").and_then(Value::as_f64).unwrap_or(30.0))
                    .sum();
                return ((total + 60.0).ceil() as u64).clamp(60, 86_400);
            }
        }
    }
    3600
}

fn call_verify_repository(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let baseline_path = argument_required_string(arguments, "baseline_path")?;
    validate_path_text("baseline_path", baseline_path, false)?;
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    if !allow_execution {
        return Err(ToolError::new(
            "ValueError: allow_execution=True is required to run checks in verify_repository",
        ));
    }
    let auto_repair = argument_bool_default(arguments, "auto_repair", true)?;
    let runner_argv = argument_nullable_string_array(arguments, "runner_argv")?;
    let repair_state_root = argument_nullable_string(arguments, "repair_state_root")?;
    let max_attempts = argument_nullable_i64(arguments, "max_attempts")?;
    let job_timeout = argument_f64_default(arguments, "job_timeout", 7200.0)?;
    let runner_timeout = argument_f64_default(arguments, "runner_timeout", 3600.0)?;
    if !(job_timeout > 0.0 && runner_timeout > 0.0) {
        return Err(ToolError::new(
            "ValueError: job_timeout and runner_timeout must be positive numbers",
        ));
    }
    if runner_argv.is_some() || repair_state_root.is_some() || max_attempts.is_some() {
        return Err(ToolError::new(
            "ValueError: verify_repository agent auto-repair options (runner_argv, repair_state_root, max_attempts) are not supported in this native Rust MCP server: the agent repair runner subsystem is not ported",
        ));
    }
    let args = cli_args_verify(path, baseline_path);
    let timeout = Duration::from_secs(baseline_duration_seconds(path, baseline_path));
    let mut value = native_cli_json(&args, timeout)?;
    if auto_repair && value.get("status").and_then(Value::as_str) == Some("regressed") {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "repair".to_string(),
                json!({
                    "requested": true,
                    "performed": false,
                    "reason": "native verifier does not implement the agent auto-repair runner subsystem",
                }),
            );
        }
    }
    Ok(ToolCallResult::structured(value))
}

fn call_task_doctor(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, false)?;
    let manifest = argument_nullable_object(arguments, "manifest")?;
    let manifest_path = argument_nullable_string(arguments, "manifest_path")?;
    if let Some(manifest_path) = manifest_path {
        validate_path_text("manifest_path", manifest_path, false)?;
    }
    let requirements = argument_nullable_object(arguments, "requirements")?;
    let execution_backend = argument_nullable_object(arguments, "execution_backend")?;
    let runner_argv = argument_nullable_string_array(arguments, "runner_argv")?;
    let check_executor = argument_nullable_object(arguments, "check_executor")?;
    let value = crate::operations::task_doctor(
        path,
        manifest,
        manifest_path,
        requirements,
        execution_backend,
        runner_argv.as_deref(),
        check_executor,
    )
    .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_job_state(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let job_dir = argument_required_string(arguments, "job_dir")?;
    validate_path_text("job_dir", job_dir, false)?;
    let all_operations = argument_bool_default(arguments, "all_operations", false)?;
    let artifact = argument_nullable_string(arguments, "artifact")?;
    if let Some(artifact) = artifact {
        if artifact.trim().is_empty() {
            return Err(ToolError::new(
                "ValueError: artifact must not be empty",
            ));
        }
    }
    let value = crate::operations::job_state(job_dir, all_operations, artifact)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_job_operation(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let job_dir = argument_required_string(arguments, "job_dir")?;
    validate_path_text("job_dir", job_dir, false)?;
    let action = argument_required_string(arguments, "action")?;
    let tool = argument_nullable_string(arguments, "tool")?;
    let params = argument_nullable_object(arguments, "params")?;
    let count = argument_i64_default(arguments, "count", 1)?;
    if !(1..=1000).contains(&count) {
        return Err(ToolError::new(
            "ValueError: count must be between 1 and 1000",
        ));
    }
    let output = argument_nullable_string(arguments, "output")?;
    if let Some(output) = output {
        validate_path_text("output", output, false)?;
    }
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    let request_id = argument_nullable_string(arguments, "request_id")?;
    let background = argument_bool_default(arguments, "background", false)?;
    let count_explicit = arguments.contains_key("count");
    match action {
        "state" | "status" => {
            if tool.is_some() || params.is_some() || output.is_some() || request_id.is_some() {
                return Err(ToolError::new(format!(
                    "ValueError: job_operation action {action} only takes job_dir, action, count, allow_execution and background"
                )));
            }
            if background {
                return Err(ToolError::new(
                    "ValueError: job_operation background execution is not supported by the native runner",
                ));
            }
            let value = crate::operations::job_operation_state(job_dir, action)
                .map_err(ToolError::new)?;
            Ok(ToolCallResult::structured(value))
        }
        "journal" => {
            if tool.is_some() || params.is_some() || output.is_some() || request_id.is_some() {
                return Err(ToolError::new(
                    "ValueError: job_operation action journal only takes job_dir, action, count, allow_execution and background",
                ));
            }
            if background {
                return Err(ToolError::new(
                    "ValueError: job_operation background execution is not supported by the native runner",
                ));
            }
            let limit = if count_explicit {
                Some(count as usize)
            } else {
                None
            };
            let value = crate::operations::job_operation_journal(job_dir, limit)
                .map_err(ToolError::new)?;
            Ok(ToolCallResult::structured(value))
        }
        "artifact" => {
            if tool.is_some() || output.is_some() || request_id.is_some() {
                return Err(ToolError::new(
                    "ValueError: job_operation action artifact only takes job_dir, action, params {\"artifact\": \"<id>\"} and allow_execution",
                ));
            }
            if background {
                return Err(ToolError::new(
                    "ValueError: job_operation background execution is not supported by the native runner",
                ));
            }
            let artifact_id = match params.and_then(Value::as_object) {
                Some(object) => {
                    if object.keys().any(|key| key != "artifact") {
                        return Err(ToolError::new(
                            "ValueError: job_operation action artifact params must contain only \"artifact\"",
                        ));
                    }
                    match object.get("artifact") {
                        Some(Value::String(id)) if !id.trim().is_empty() => id.clone(),
                        _ => {
                            return Err(ToolError::new(
                                "ValueError: job_operation action artifact requires params {\"artifact\": \"<id>\"}",
                            ));
                        }
                    }
                }
                None => {
                    return Err(ToolError::new(
                        "ValueError: job_operation action artifact requires params {\"artifact\": \"<id>\"}",
                    ));
                }
            };
            let mut value = crate::operations::job_state(job_dir, false, Some(&artifact_id))
                .map_err(ToolError::new)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("action".to_string(), json!("artifact"));
            }
            Ok(ToolCallResult::structured(value))
        }
        "step" => {
            if !allow_execution {
                return Err(ToolError::new(
                    "ValueError: allow_execution=True is required to run job_operation action step",
                ));
            }
            if tool.is_some() || params.is_some() || output.is_some() || request_id.is_some() {
                return Err(ToolError::new(
                    "ValueError: job_operation action step only takes job_dir, action, count, allow_execution and background",
                ));
            }
            if background {
                return Err(ToolError::new(
                    "ValueError: job_operation background execution is not supported by the native runner",
                ));
            }
            let value = crate::operations::job_operation_step(job_dir, count as usize)
                .map_err(ToolError::new)?;
            Ok(ToolCallResult::structured(value))
        }
        "fork" => Err(ToolError::new(
            "job_operation action `fork` is not yet wired in this native Rust MCP server: the Git worktree/checkpoint copy subsystem is not ported; no action was performed",
        )),
        "call" => Err(ToolError::new(
            "job_operation action `call` is not yet wired in this native Rust MCP server: the live job-tool controller and agent runner subsystem is not ported; no action was performed",
        )),
        "answer" => Err(ToolError::new(
            "job_operation action `answer` is not yet wired in this native Rust MCP server: controller clarification request state is not ported; no action was performed",
        )),
        "diagnose" => Err(ToolError::new(
            "job_operation action `diagnose` is not yet wired in this native Rust MCP server: controller evidence diagnostics subsystem is not ported; no action was performed",
        )),
        "authorize" => Err(ToolError::new(
            "job_operation action `authorize` is not yet wired in this native Rust MCP server: controller revision authorization subsystem is not ported; no action was performed",
        )),
        other => Err(ToolError::new(format!(
            "ValueError: job_operation action must be one of fork, call, step, state, status, journal, artifact, answer, diagnose, authorize; got {other:?}"
        ))),
    }
}

fn call_execution_job_status(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let review_id = argument_required_string(arguments, "review_id")?;
    let job_id = argument_required_string(arguments, "job_id")?;
    let value = crate::operations::execution_job_status(state_root, review_id, job_id)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_hold_execution_job(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let review_id = argument_required_string(arguments, "review_id")?;
    let job_id = argument_required_string(arguments, "job_id")?;
    let value = crate::operations::hold_execution_job(state_root, review_id, job_id)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_cancel_execution_job(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let review_id = argument_required_string(arguments, "review_id")?;
    let job_id = argument_required_string(arguments, "job_id")?;
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    if !allow_execution {
        return Err(ToolError::new(
            "ValueError: allow_execution=True is required to cancel an execution job",
        ));
    }
    let value = crate::operations::cancel_execution_job(state_root, review_id, job_id)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_cleanup_execution_job(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let review_id = argument_required_string(arguments, "review_id")?;
    let job_id = argument_required_string(arguments, "job_id")?;
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    if !allow_execution {
        return Err(ToolError::new(
            "ValueError: allow_execution=True is required to clean up an execution job",
        ));
    }
    let value = crate::operations::cleanup_execution_job(state_root, review_id, job_id)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_resume_execution_job(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let review_id = argument_required_string(arguments, "review_id")?;
    let job_id = argument_required_string(arguments, "job_id")?;
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    if !allow_execution {
        return Err(ToolError::new(
            "ValueError: allow_execution=True is required to resume an execution job",
        ));
    }
    let options = crate::operations::JobResumeOptions {
        extra_seconds: argument_nullable_f64(arguments, "extra_seconds")?,
        extra_tokens: argument_nullable_i64(arguments, "extra_tokens")?,
        deliver: argument_bool_default(arguments, "deliver", false)?,
        checks_local: argument_bool_default(arguments, "checks_local", false)?,
        exclude_unrunnable: argument_bool_default(arguments, "exclude_unrunnable", false)?,
    };
    let value = crate::operations::resume_execution_job(state_root, review_id, job_id, &options)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_discover_performance_claims(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let output = argument_nullable_string(arguments, "output")?;
    if let Some(output) = output {
        validate_path_text("output", output, false)?;
    }
    let value = crate::operations::discover_performance_claims(path, output)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_run_dashboard_status(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("state_root", state_root, false)?;
    let run_id = argument_required_string(arguments, "run_id")?;
    let value = crate::operations::run_dashboard_status(state_root, run_id)
        .map_err(ToolError::new)?;
    Ok(ToolCallResult::structured(value))
}

fn call_query_agent_knowledge(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let package = match arguments.get("package") {
        Some(Value::String(_)) | Some(Value::Object(_)) => &arguments["package"],
        _ => {
            return Err(ToolError::new(
                "ValueError: Knowledge query requires a package object or package directory",
            ));
        }
    };
    let capability_id = match arguments.get("capability_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => {
            return Err(ToolError::new("ValueError: Unknown selected capability"));
        }
    };
    let query = match arguments.get("query") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => {
            return Err(ToolError::new(
                "ValueError: Knowledge query must be bounded text",
            ));
        }
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => 20,
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value) => value,
            None => {
                return Err(ToolError::new(
                    "ValueError: Knowledge query limit must be between 1 and 100",
                ));
            }
        },
        Some(_) => {
            return Err(ToolError::new(
                "ValueError: Knowledge query limit must be between 1 and 100",
            ));
        }
    };
    match crate::operations::query_agent_knowledge(package, capability_id, query, limit) {
        Ok(value) => Ok(ToolCallResult::structured(value)),
        Err(message) => Err(ToolError::new(message)),
    }
}

fn call_operation_identity(
    arguments: &Map<String, Value>,
) -> Result<ToolCallResult, ToolError> {
    let expected_digest = match arguments.get("expected_digest") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => {
            return Err(ToolError::new(
                "ValueError: Expected operation digest must be a lowercase SHA-256",
            ));
        }
    };
    let include_catalog = match arguments.get("include_catalog") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(ToolError::new(
                "ValueError: include_catalog must be a boolean",
            ));
        }
    };
    match crate::operations::operation_identity(expected_digest, include_catalog) {
        Ok(value) => Ok(ToolCallResult::structured(value)),
        Err(message) => Err(ToolError::new(format!("ValueError: {message}"))),
    }
}

fn call_prepare_codegraph(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let allow_execution = argument_bool_default(arguments, "allow_execution", false)?;
    let timeout = argument_f64_default(arguments, "timeout", 600.0)?;
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err(ToolError::new("ValueError: timeout must be a positive number"));
    }
    if !allow_execution {
        return Err(ToolError::new(
            "PermissionError: prepare_codegraph requires allow_execution=true; no preparation check was run",
        ));
    }
    Ok(ToolCallResult::structured(json!({
        "status": "ready",
        "backend": "native-rust-scope-ext",
        "allow_execution": allow_execution,
        "timeout": timeout,
        "external_download_required": false,
        "partial": true,
        "notes": ["Pure-Rust structure index runs in-process via scope_ext (no npm download or Node runtime required). Upstream pinned codegraph bundle is not installed."]
    })))
}

fn call_build_code_index(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("path", path, true)?;
    validate_path_text("state_root", state_root, false)?;
    let repo_root = Path::new(path);
    let index_path = Path::new(state_root).join("code-index.json");
    let index = crate::scope_ext::build_structure_index(repo_root)
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    crate::scope_ext::save_index(&index, &index_path)
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    Ok(ToolCallResult::structured(json!({
        "status": "built",
        "backend": "native-rust-structure-index",
        "index_path": index_path.to_string_lossy(),
        "digest_sha256": index.digest_sha256,
        "file_count": index.file_count,
        "symbol_count": index.symbol_count,
        "edge_count": index.edge_count,
        "notes": ["JSON StructureIndex produced natively; SQLite upstream format is not required."]
    })))
}

fn call_bind_understanding(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    let manifest_path = argument_required_string(arguments, "manifest_path")?;
    let output_path = argument_required_string(arguments, "output_path")?;
    let state_root = argument_required_string(arguments, "state_root")?;
    validate_path_text("path", path, true)?;
    validate_path_text("manifest_path", manifest_path, true)?;
    validate_path_text("output_path", output_path, false)?;
    validate_path_text("state_root", state_root, false)?;
    let out = Path::new(output_path);
    if out.exists() {
        return Err(ToolError::new(format!(
            "FileExistsError: output_path already exists: {}; refusing to overwrite",
            out.display()
        )));
    }
    let index_path = Path::new(state_root).join("code-index.json");
    if !index_path.is_file() {
        return Err(ToolError::new(format!(
            "FileNotFoundError: structure index not found at {}; run build_code_index first",
            index_path.display()
        )));
    }
    let index = crate::scope_ext::load_index(&index_path)
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let manifest_text = std::fs::read_to_string(manifest_path)
        .map_err(|e| ToolError::new(format!("FileNotFoundError: cannot read manifest: {e}")))?;
    let mut manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|e| ToolError::new(format!("ValueError: invalid manifest JSON: {e}")))?;
    let extract_paths = |val: Option<&Value>| -> Vec<String> {
        val.and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let kept = extract_paths(manifest.get("kept"));
    let retired = extract_paths(manifest.get("retired"));
    let scope_report = crate::scope_ext::scope_check_with_index(&index, &kept, &retired);
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert(
            "understanding".to_string(),
            json!({
                "backend": "native-rust-scope-ext",
                "index_path": index_path.to_string_lossy(),
                "index_digest_sha256": index.digest_sha256,
                "file_count": index.file_count,
                "symbol_count": index.symbol_count,
                "edge_count": index.edge_count,
                "scope_clean": scope_report.clean,
                "violation_count": scope_report.violations.len(),
            }),
        );
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| ToolError::new(format!("OSError: cannot create output dir: {e}")))?;
    }
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| ToolError::new(format!("ValueError: {e}")))?;
    std::fs::write(out, bytes)
        .map_err(|e| ToolError::new(format!("OSError: cannot write output: {e}")))?;
    Ok(ToolCallResult::structured(json!({
        "status": "bound",
        "partial": true,
        "output_path": out.to_string_lossy(),
        "manifest_path": out.to_string_lossy(),
        "index_digest_sha256": index.digest_sha256,
        "scope_clean": scope_report.clean,
        "violation_count": scope_report.violations.len(),
        "notes": ["Attached native `understanding` block matching scope_check.rs; full upstream import-resolved site report is not generated."]
    })))
}

fn call_propose_contract(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    let manifest_path = argument_required_string(arguments, "manifest_path")?;
    let output_path = argument_required_string(arguments, "output_path")?;
    validate_path_text("path", path, true)?;
    validate_path_text("manifest_path", manifest_path, true)?;
    validate_path_text("output_path", output_path, false)?;
    let out = Path::new(output_path);
    if out.exists() {
        return Err(ToolError::new(format!(
            "FileExistsError: output_path already exists: {}; refusing to overwrite",
            out.display()
        )));
    }
    let manifest_text = std::fs::read_to_string(manifest_path)
        .map_err(|e| ToolError::new(format!("FileNotFoundError: cannot read manifest: {e}")))?;
    let manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|e| ToolError::new(format!("ValueError: invalid manifest JSON: {e}")))?;
    let index = crate::scope_ext::build_structure_index(Path::new(path))
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let accept_proposed = argument_bool_default(arguments, "accept_proposed", false)?;
    let keep_checks = argument_bool_default(arguments, "keep_checks", false)?;
    let unsupported_options = ["carry", "recover", "inputs"];
    let requested_unsupported_options: Vec<&str> = unsupported_options
        .iter()
        .copied()
        .filter(|field| matches!(arguments.get(*field), Some(value) if !value.is_null()))
        .collect();
    let mut notes = vec![
        "Static symbol-surface proposal only (partial native implementation); no project code was executed.".to_string(),
        "Upstream `carry`, `recover`, and `inputs` contract-conversion features are not supported in this native handler.".to_string(),
    ];
    if !requested_unsupported_options.is_empty() {
        notes.push(format!(
            "Caller supplied unsupported option(s) that were NOT applied: {}.",
            requested_unsupported_options.join(", ")
        ));
    }
    let proposal = json!({
        "schema_version": 1,
        "status": "proposed",
        "partial": true,
        "backend": "native-rust-scope-ext",
        "accept_proposed": accept_proposed,
        "keep_checks": keep_checks,
        "unsupported_options": unsupported_options,
        "requested_unsupported_options": requested_unsupported_options,
        "source_manifest": manifest_path,
        "manifest_keys": manifest.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "index_digest_sha256": index.digest_sha256,
        "file_count": index.file_count,
        "symbol_count": index.symbol_count,
        "edge_count": index.edge_count,
        "notes": notes,
    });
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| ToolError::new(format!("OSError: cannot create output dir: {e}")))?;
    }
    let bytes = serde_json::to_vec_pretty(&proposal)
        .map_err(|e| ToolError::new(format!("ValueError: {e}")))?;
    std::fs::write(out, bytes)
        .map_err(|e| ToolError::new(format!("OSError: cannot write output: {e}")))?;
    Ok(ToolCallResult::structured(json!({
        "status": "proposed",
        "partial": true,
        "output_path": out.to_string_lossy(),
        "index_digest_sha256": index.digest_sha256,
        "file_count": index.file_count,
        "symbol_count": index.symbol_count,
        "unsupported_options": unsupported_options,
        "requested_unsupported_options": requested_unsupported_options,
        "notes": notes,
    })))
}

fn call_open_input_branch(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let repo_root = Path::new(path);
    let state_root = match arguments.get("state_root").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s),
        _ => repo_root.join(".nanolize"),
    };
    let branches_dir = state_root.join("input-branches");
    std::fs::create_dir_all(&branches_dir)
        .map_err(|e| ToolError::new(format!("OSError: cannot create state dir: {e}")))?;
    let lock_path = branches_dir.join("input-branch.lock");
    let _lock = crate::runtime_ext::ProcessLock::acquire(
        &lock_path,
        "open_input_branch",
        "mcp",
        Duration::from_secs(5),
    )
    .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let git_timeout = Duration::from_secs(30);
    let status = crate::runtime_ext::git_status(repo_root, git_timeout)
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let base_branch = crate::runtime_ext::git_branch(repo_root, git_timeout)
        .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let commit_msg = arguments
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("sub-rex64 input branch checkpoint");
    let worktree_id = format!("in-{}", crate::runtime_ext::now_epoch_ms());
    let branch_name = format!("nanolize/{worktree_id}");
    let worktree_path = branches_dir.join(&worktree_id);
    let info = crate::runtime_ext::git_create_worktree(
        repo_root,
        &worktree_path,
        &branch_name,
        Some("HEAD"),
        git_timeout,
    )
    .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let record = json!({
        "worktree_id": worktree_id,
        "repo_root": repo_root.to_string_lossy(),
        "base_branch": base_branch,
        "branch": info.branch,
        "worktree_path": info.path,
        "head": info.head,
        "source_dirty": !status.clean,
        "message": commit_msg,
    });
    let state_file = branches_dir.join("active.json");
    std::fs::write(
        &state_file,
        serde_json::to_vec_pretty(&record).unwrap_or_default(),
    )
    .map_err(|e| ToolError::new(format!("OSError: cannot write branch record: {e}")))?;
    Ok(ToolCallResult::structured(record))
}

fn call_close_input_branch(arguments: &Map<String, Value>) -> Result<ToolCallResult, ToolError> {
    let path = argument_required_string(arguments, "path")?;
    validate_path_text("path", path, true)?;
    let repo_root = Path::new(path);
    let state_root = match arguments.get("state_root").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s),
        _ => repo_root.join(".nanolize"),
    };
    let force = arguments
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let delete_branch = arguments
        .get("delete_branch")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let branches_dir = state_root.join("input-branches");
    let state_file = branches_dir.join("active.json");
    if !state_file.is_file() {
        return Err(ToolError::new(
            "FileNotFoundError: no active input branch record found",
        ));
    }
    let lock_path = branches_dir.join("input-branch.lock");
    let _lock = crate::runtime_ext::ProcessLock::acquire(
        &lock_path,
        "close_input_branch",
        "mcp",
        Duration::from_secs(5),
    )
    .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let raw = std::fs::read_to_string(&state_file)
        .map_err(|e| ToolError::new(format!("OSError: {e}")))?;
    let record: Value = serde_json::from_str(&raw)
        .map_err(|e| ToolError::new(format!("ValueError: {e}")))?;
    let wt_path = record["worktree_path"]
        .as_str()
        .ok_or_else(|| ToolError::new("ValueError: missing worktree_path in active.json"))?;
    crate::runtime_ext::git_remove_worktree(
        repo_root,
        Path::new(wt_path),
        force,
        Duration::from_secs(30),
    )
    .map_err(|e| ToolError::new(format!("RuntimeError: {e:#}")))?;
    let _ = std::fs::remove_file(&state_file);
    Ok(ToolCallResult::structured(json!({
        "status": "closed",
        "removed_worktree": wt_path,
        "branch": record.get("branch").cloned().unwrap_or(Value::Null),
        "branch_preserved": !delete_branch,
    })))
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    let message = message.into();
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message}
    })
}

/// Newline-delimited JSON-RPC 2.0 MCP server over any `Read`/`Write` pair.
pub struct Server<R, W, T> {
    reader: BufReader<R>,
    writer: W,
    registry: T,
    info: ServerInfo,
}

impl<R: Read, W, T> Server<R, W, T> {
    pub fn new(reader: R, writer: W, registry: T) -> Self {
        Self::with_info(reader, writer, registry, ServerInfo::default())
    }

    pub fn with_info(reader: R, writer: W, registry: T, info: ServerInfo) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            registry,
            info,
        }
    }

    pub fn registry(&self) -> &T {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut T {
        &mut self.registry
    }

    pub fn info(&self) -> &ServerInfo {
        &self.info
    }

    pub fn info_mut(&mut self) -> &mut ServerInfo {
        &mut self.info
    }

    pub fn writer(&self) -> &W {
        &self.writer
    }

    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    pub fn into_writer(self) -> W {
        self.writer
    }
}

impl<R, W, T: ToolRegistry> Server<R, W, T> {
    /// Handle one newline-delimited message. Returns the response to write, or `None` for
    /// notifications, blank lines, and client responses.
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(message) => self.handle_message(message),
            Err(_) => Some(error_response(Value::Null, PARSE_ERROR, "Parse error")),
        }
    }

    /// Dispatch one parsed JSON-RPC message. Returns the response value, or `None` when no
    /// response is sent.
    pub fn handle_message(&mut self, message: Value) -> Option<Value> {
        let Some(object) = message.as_object() else {
            return Some(error_response(
                Value::Null,
                INVALID_REQUEST,
                "Invalid Request: expected a JSON-RPC object",
            ));
        };
        let has_id = object.contains_key("id");
        if let Some(id_value) = object.get("id") {
            if !(id_value.is_string() || id_value.is_number() || id_value.is_null()) {
                return Some(error_response(
                    Value::Null,
                    INVALID_REQUEST,
                    "Invalid Request: id must be a string, number or null",
                ));
            }
        }
        let id = || object.get("id").cloned().unwrap_or(Value::Null);
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return if has_id {
                Some(error_response(
                    id(),
                    INVALID_REQUEST,
                    "Invalid Request: jsonrpc must be \"2.0\"",
                ))
            } else {
                None
            };
        }
        let method = match object.get("method") {
            Some(Value::String(method)) => method.clone(),
            Some(_) => {
                return if has_id {
                    Some(error_response(
                        id(),
                        INVALID_REQUEST,
                        "Invalid Request: method must be a string",
                    ))
                } else {
                    None
                };
            }
            None => {
                if object.contains_key("result") || object.contains_key("error") {
                    return None; // a response from the client; this server sends no requests
                }
                return if has_id {
                    Some(error_response(
                        id(),
                        INVALID_REQUEST,
                        "Invalid Request: method must be a string",
                    ))
                } else {
                    None
                };
            }
        };
        if !has_id || method.starts_with("notifications/") {
            // Notifications never receive a response. `notifications/initialized` and
            // `notifications/cancelled` need no server-side state in this core.
            return None;
        }
        let response_id = id();
        let params = match object.get("params") {
            None | Some(Value::Null) => None,
            Some(Value::Object(map)) => Some(map),
            Some(_) => {
                return Some(error_response(
                    response_id,
                    INVALID_PARAMS,
                    "Invalid params: params must be an object",
                ));
            }
        };
        match method.as_str() {
            "initialize" => Some(success_response(
                response_id,
                self.initialize_result(params),
            )),
            "ping" => Some(success_response(response_id, json!({}))),
            "tools/list" => {
                let tools = self.registry.list_tools();
                let tools = serde_json::to_value(tools).unwrap_or_else(|_| Value::Array(Vec::new()));
                Some(success_response(response_id, json!({"tools": tools})))
            }
            "tools/call" => self.call_tool_response(response_id, params),
            _ => Some(error_response(
                response_id,
                METHOD_NOT_FOUND,
                format!("Method not found: {method}"),
            )),
        }
    }

    fn initialize_result(&self, params: Option<&Map<String, Value>>) -> Value {
        let requested = params
            .and_then(|map| map.get("protocolVersion"))
            .and_then(Value::as_str);
        let version = match requested {
            Some(version) if SUPPORTED_PROTOCOL_VERSIONS.contains(&version) => version,
            _ => LATEST_PROTOCOL_VERSION,
        };
        let mut server_info = Map::new();
        server_info.insert("name".to_string(), json!(self.info.name));
        if let Some(title) = &self.info.title {
            server_info.insert("title".to_string(), json!(title));
        }
        server_info.insert("version".to_string(), json!(self.info.version));
        let mut result = Map::new();
        result.insert("protocolVersion".to_string(), json!(version));
        result.insert("capabilities".to_string(), json!({"tools": {}}));
        result.insert("serverInfo".to_string(), Value::Object(server_info));
        if let Some(instructions) = &self.info.instructions {
            result.insert("instructions".to_string(), json!(instructions));
        }
        Value::Object(result)
    }

    fn call_tool_response(
        &mut self,
        id: Value,
        params: Option<&Map<String, Value>>,
    ) -> Option<Value> {
        let Some(params) = params else {
            return Some(error_response(
                id,
                INVALID_PARAMS,
                "Invalid params: tools/call requires a params object",
            ));
        };
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Some(error_response(
                id,
                INVALID_PARAMS,
                "Invalid params: tools/call requires a string tool name",
            ));
        };
        let empty = Map::new();
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Some(error_response(
                    id,
                    INVALID_PARAMS,
                    "Invalid params: arguments must be an object",
                ));
            }
        };
        let known = self
            .registry
            .list_tools()
            .iter()
            .any(|tool| tool.name == name);
        if !known {
            return Some(error_response(
                id,
                INVALID_PARAMS,
                format!("Unknown tool: {name}"),
            ));
        }
        let result = match self.registry.call_tool(name, arguments) {
            Ok(result) => result,
            Err(error) => ToolCallResult::error(error.to_string()),
        };
        Some(success_response(id, result.to_json()))
    }
}

impl<R: Read, W: Write, T: ToolRegistry> Server<R, W, T> {
    /// Serve newline-delimited JSON-RPC messages until EOF, writing one compact JSON
    /// response per line and flushing after each response.
    pub fn serve(&mut self) -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = self.reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            let response = match std::str::from_utf8(&line) {
                Ok(text) => self.handle_line(text),
                Err(_) => Some(error_response(Value::Null, PARSE_ERROR, "Parse error")),
            };
            if let Some(response) = response {
                self.write_response(&response)?;
            }
        }
        Ok(())
    }

    fn write_response(&mut self, response: &Value) -> io::Result<()> {
        let text = serde_json::to_string(response).map_err(io::Error::other)?;
        self.writer.write_all(text.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }
}

/// Serve the production 51-operation MCP registry over stdin/stdout until EOF.
///
/// Stdout is reserved for newline-delimited JSON-RPC responses; diagnostics must go to stderr.
/// `main` should lock nothing ahead of this call; it can invoke this directly for `serve-mcp`.
pub fn serve_stdio() -> anyhow::Result<()> {
    let mut server = Server::new(
        io::stdin().lock(),
        io::stdout().lock(),
        operation_registry(),
    );
    server.serve()?;
    Ok(())
}

/// Separate PE tool registry for `Sub-REx64` (`pe_*` namespace, 8 tools).
/// Keeps the 51-operation Nanolize registry and digest completely unchanged.
pub fn pe_registry() -> InMemoryRegistry {
    let mut registry = InMemoryRegistry::new();
    for def in crate::pe_tools::pe_tool_definitions() {
        let spec: ToolSpec =
            serde_json::from_value(def).expect("pe_tool_definitions must match ToolSpec schema");
        let name = spec.name.clone();
        registry.register(spec, move |args| {
            let value = Value::Object(args.clone());
            match crate::pe_tools::call_pe_tool(&name, &value) {
                Ok(result) => Ok(ToolCallResult::text(
                    serde_json::to_string(&result).unwrap_or_else(|_| result.to_string()),
                )),
                Err(err) => Err(ToolError::new(err.to_string())),
            }
        });
    }
    registry
}

/// Serve the separate 8-tool `pe_*` MCP registry over stdin/stdout until EOF.
pub fn serve_pe_stdio() -> anyhow::Result<()> {
    let info = ServerInfo {
        name: "sub-rex64-pe".to_string(),
        title: Some("Sub-REx64 PE Tools".to_string()),
        version: env!("CARGO_PKG_VERSION").to_string(),
        instructions: Some(
            "Whole-binary Windows x64 PE inspection, decompilation, evidence, gate selection, and job recipe tools backed by Zword and SubNano."
                .to_string(),
        ),
    };
    let mut server = Server::with_info(io::stdin().lock(), io::stdout().lock(), pe_registry(), info);
    server.serve()?;
    Ok(())
}

/// Convenience alias for a stdio server over the example registry: kept for the protocol core
/// tests and incremental example use. Production callers use [`serve_stdio`] instead.
pub fn stdio_server() -> Server<io::StdinLock<'static>, io::StdoutLock<'static>, InMemoryRegistry> {
    Server::new(io::stdin().lock(), io::stdout().lock(), example_registry())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn run_session(input: &str) -> Vec<Value> {
        run_session_with(input, example_registry(), ServerInfo::default())
    }

    fn run_session_with(
        input: &str,
        registry: InMemoryRegistry,
        info: ServerInfo,
    ) -> Vec<Value> {
        let mut server = Server::with_info(
            Cursor::new(input.as_bytes().to_vec()),
            Vec::<u8>::new(),
            registry,
            info,
        );
        server.serve().expect("serve in-memory session");
        let output = server.into_writer();
        let text = String::from_utf8(output).expect("responses are UTF-8");
        if text.is_empty() {
            return Vec::new();
        }
        assert!(text.ends_with('\n'), "responses must be newline terminated");
        text.lines()
            .map(|line| {
                assert!(!line.is_empty(), "empty response line");
                serde_json::from_str::<Value>(line).unwrap_or_else(|error| {
                    panic!("response line must be one JSON value: {line:?}: {error}")
                })
            })
            .collect()
    }

    #[test]
    fn stdio_session_drives_initialize_list_call_and_unknown_method() {
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":{"text":"hello"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"identity","arguments":{"alpha":1,"nested":{"b":true}}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"does_not_exist","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
        ]
        .join("\n")
            + "\n";
        let responses = run_session(&input);
        // Eight lines sent: the initialized notification produces no response.
        assert_eq!(responses.len(), 7);
        for response in &responses {
            assert_eq!(response["jsonrpc"], "2.0");
        }

        let initialize = &responses[0];
        assert_eq!(initialize["id"], 1);
        let result = &initialize["result"];
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(result["capabilities"], json!({"tools": {}}));
        assert_eq!(result["serverInfo"]["name"], "nanolize");
        assert_eq!(result["serverInfo"]["version"], "1.0");
        assert_eq!(
            result["serverInfo"]["title"],
            "nanolize — simplify code with evidence"
        );

        let listed = &responses[1];
        assert_eq!(listed["id"], 2);
        let tools = listed["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "echo");
        assert_eq!(tools[1]["name"], "identity");
        assert_eq!(tools[0]["inputSchema"]["type"], "object");
        assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
        assert_eq!(tools[0]["annotations"]["destructiveHint"], false);
        assert!(tools[0].get("outputSchema").is_some());

        let echoed = &responses[2];
        assert_eq!(echoed["id"], 3);
        assert!(echoed.get("error").is_none());
        assert_eq!(echoed["result"]["isError"], false);
        assert_eq!(echoed["result"]["content"][0]["type"], "text");
        assert_eq!(echoed["result"]["content"][0]["text"], "hello");
        assert_eq!(echoed["result"]["structuredContent"], json!({"text": "hello"}));

        let identity = &responses[3];
        assert_eq!(identity["id"], 4);
        assert_eq!(
            identity["result"]["structuredContent"],
            json!({"alpha": 1, "nested": {"b": true}})
        );
        let content_text = identity["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert_eq!(
            serde_json::from_str::<Value>(content_text).expect("content text is JSON"),
            json!({"alpha": 1, "nested": {"b": true}})
        );

        let unknown_tool = &responses[4];
        assert_eq!(unknown_tool["id"], 5);
        assert!(unknown_tool.get("result").is_none());
        assert_eq!(unknown_tool["error"]["code"], INVALID_PARAMS);
        assert!(unknown_tool["error"]["message"]
            .as_str()
            .expect("message")
            .contains("Unknown tool"));

        let unknown_method = &responses[5];
        assert_eq!(unknown_method["id"], 6);
        assert!(unknown_method.get("result").is_none());
        assert_eq!(unknown_method["error"]["code"], METHOD_NOT_FOUND);

        let ping = &responses[6];
        assert_eq!(ping["id"], 7);
        assert_eq!(ping["result"], json!({}));
    }

    #[test]
    fn negotiates_protocol_versions_and_reports_server_info() {
        let input = [
            r#"{"jsonrpc":"2.0","id":"old","method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"initialize"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        ]
        .join("\n")
            + "\n";
        let responses = run_session(&input);
        assert_eq!(responses.len(), 4);
        assert_eq!(responses[0]["id"], "old");
        assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(responses[1]["result"]["protocolVersion"], LATEST_PROTOCOL_VERSION);
        assert_eq!(responses[2]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(responses[3]["result"]["protocolVersion"], "2025-03-26");
        for response in &responses {
            assert_eq!(response["result"]["capabilities"], json!({"tools": {}}));
            assert_eq!(response["result"]["serverInfo"]["version"], "1.0");
        }

        let custom_input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        ]
        .join("\n")
            + "\n";
        let custom_info = ServerInfo {
            name: "custom-server".to_string(),
            title: None,
            version: "9.9".to_string(),
            instructions: Some("Read-only test server.".to_string()),
        };
        let responses = run_session_with(custom_input.as_str(), InMemoryRegistry::new(), custom_info);
        assert_eq!(responses.len(), 2);
        let result = &responses[0]["result"];
        assert_eq!(result["serverInfo"]["name"], "custom-server");
        assert_eq!(result["serverInfo"]["version"], "9.9");
        assert!(result["serverInfo"].get("title").is_none());
        assert_eq!(result["instructions"], "Read-only test server.");
        assert_eq!(responses[1]["result"], json!({"tools": []}));
    }

    #[test]
    fn notifications_and_blank_lines_are_silent_and_malformed_json_is_parse_error() {
        let input = concat!(
            "\n",
            "   \n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{not json\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n"
        );
        let responses = run_session(input);
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["jsonrpc"], "2.0");
        assert_eq!(responses[0]["id"], Value::Null);
        assert!(responses[0].get("result").is_none());
        assert_eq!(responses[0]["error"]["code"], PARSE_ERROR);
        assert_eq!(responses[1]["id"], 9);
        assert_eq!(responses[1]["result"], json!({}));

        // Invalid UTF-8 is a parse error too, and the loop keeps serving after it.
        let mut input = b"{bad utf8: \xff}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n".to_vec();
        input.push(b'\n');
        let mut server = Server::new(
            Cursor::new(input),
            Vec::<u8>::new(),
            example_registry(),
        );
        server.serve().expect("serve invalid utf-8 line");
        let output = String::from_utf8(server.into_writer()).expect("utf8 responses");
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: Value = serde_json::from_str(lines[0]).expect("first response");
        assert_eq!(first["error"]["code"], PARSE_ERROR);
        let second: Value = serde_json::from_str(lines[1]).expect("second response");
        assert_eq!(second["id"], 2);
        assert_eq!(second["result"], json!({}));
    }

    #[test]
    fn reports_invalid_requests_params_and_tool_execution_errors() {
        let input = [
            r#"[]"#,
            r#"{"id":1,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":"nope"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":"nope"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"echo","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"initialize","params":[]}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"echo","arguments":{"text":7}}}"#,
        ]
        .join("\n")
            + "\n";
        let responses = run_session(&input);
        assert_eq!(responses.len(), 8);

        assert_eq!(responses[0]["id"], Value::Null);
        assert_eq!(responses[0]["error"]["code"], INVALID_REQUEST);

        assert_eq!(responses[1]["id"], 1);
        assert_eq!(responses[1]["error"]["code"], INVALID_REQUEST);

        assert_eq!(responses[2]["id"], 2);
        assert_eq!(responses[2]["error"]["code"], INVALID_PARAMS);

        assert_eq!(responses[3]["id"], 3);
        assert_eq!(responses[3]["error"]["code"], INVALID_PARAMS);

        assert_eq!(responses[4]["id"], 4);
        assert!(responses[4].get("error").is_none());
        assert_eq!(responses[4]["result"]["isError"], true);
        assert!(responses[4]["result"]["content"][0]["text"]
            .as_str()
            .expect("text")
            .contains("text must be a string"));

        assert_eq!(responses[5]["id"], 5);
        assert_eq!(responses[5]["error"]["code"], INVALID_PARAMS);

        assert_eq!(responses[6]["id"], 6);
        assert_eq!(responses[6]["error"]["code"], INVALID_PARAMS);

        assert_eq!(responses[7]["id"], 7);
        assert_eq!(responses[7]["result"]["isError"], true);
    }

    #[test]
    fn custom_registry_registration_and_replacement_work() {
        let mut registry = InMemoryRegistry::new();
        assert!(registry.is_empty());
        registry.register(
            ToolSpec::new(
                "add",
                "Add two integers.",
                json!({
                    "type": "object",
                    "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
                    "required": ["a", "b"]
                }),
            ),
            |arguments| {
                let a = arguments
                    .get("a")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| ToolError::new("add: a must be an integer"))?;
                let b = arguments
                    .get("b")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| ToolError::new("add: b must be an integer"))?;
                Ok(ToolCallResult::structured(json!({"sum": a + b})))
            },
        );
        assert_eq!(registry.len(), 1);

        let mut server = Server::new(
            Cursor::new(Vec::<u8>::new()),
            Vec::<u8>::new(),
            registry,
        );
        let response = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": "c1",
                "method": "tools/call",
                "params": {"name": "add", "arguments": {"a": 2, "b": 3}}
            }))
            .expect("tool call response");
        assert_eq!(response["id"], "c1");
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(response["result"]["structuredContent"], json!({"sum": 5}));
        let content_text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert_eq!(
            serde_json::from_str::<Value>(content_text).expect("content text is JSON"),
            json!({"sum": 5})
        );

        // Replace the registration in place: one tool stays, new handler and description win.
        server.registry_mut().register(
            ToolSpec::new(
                "add",
                "Add two integers (v2).",
                json!({"type": "object"}),
            ),
            |arguments| {
                let a = arguments.get("a").and_then(Value::as_i64).unwrap_or(0);
                let b = arguments.get("b").and_then(Value::as_i64).unwrap_or(0);
                Ok(ToolCallResult::structured(json!({"sum": a + b, "v": 2})))
            },
        );
        assert_eq!(server.registry().len(), 1);
        let listed = server
            .handle_message(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .expect("list response");
        let tools = listed["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["description"], "Add two integers (v2).");
        let replaced = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "add", "arguments": {"a": 4, "b": 5}}
            }))
            .expect("replaced tool response");
        assert_eq!(
            replaced["result"]["structuredContent"],
            json!({"sum": 9, "v": 2})
        );

        // Notifications (known or unknown) never produce a response; unknown requests do.
        assert!(server
            .handle_message(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none());
        assert!(server
            .handle_message(json!({"jsonrpc": "2.0", "method": "nope"}))
            .is_none());
        let unknown = server
            .handle_message(json!({"jsonrpc": "2.0", "id": 4, "method": "nope"}))
            .expect("unknown method response");
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        assert!(server.writer().is_empty());
        assert_eq!(server.info().version, "1.0");
        let _writer = server.into_writer();
    }

    #[test]
    fn catalog_and_digest_reexports_match_reference_contract() {
        let catalog = operation_catalog();
        assert_eq!(catalog.len(), 51);
        let names: Vec<&str> = catalog
            .iter()
            .map(|entry| entry["name"].as_str().expect("catalog name"))
            .collect();
        assert_eq!(names.first().copied(), Some("audit_check_scope"));
        assert_eq!(names.last().copied(), Some("verify_verification_bundle"));
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            operation_catalog_digest(),
            "86d44433067e9d6d315844ef14e35788f0ea18c60383eb4071199ad978db88c4"
        );
        for name in MCP_TOOL_ORDER {
            assert!(names.contains(&name), "catalog missing {name}");
        }
        assert_eq!(operation_registry().len(), 51);
    }

    #[test]
    fn initialize_and_tools_list_expose_all_51_operations_in_registration_order() {
        use std::collections::HashMap;

        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        ]
        .join("\n")
            + "\n";
        let responses = run_session_with(&input, operation_registry(), ServerInfo::default());
        assert_eq!(responses.len(), 2);

        let initialize = &responses[0]["result"];
        assert_eq!(initialize["protocolVersion"], LATEST_PROTOCOL_VERSION);
        assert_eq!(initialize["capabilities"], json!({"tools": {}}));
        assert_eq!(initialize["serverInfo"]["name"], "nanolize");
        assert_eq!(initialize["serverInfo"]["version"], "1.0");

        let tools = responses[1]["result"]["tools"]
            .as_array()
            .expect("tools array");
        assert_eq!(tools.len(), 51);
        let listed_names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect();
        assert_eq!(listed_names, MCP_TOOL_ORDER);
        assert_eq!(listed_names.first().copied(), Some("inspect_repository"));
        assert_eq!(listed_names.last().copied(), Some("job_operation"));

        let catalog: HashMap<String, Value> = operation_catalog()
            .into_iter()
            .map(|entry| {
                (
                    entry["name"].as_str().expect("catalog name").to_string(),
                    entry,
                )
            })
            .collect();
        assert_eq!(catalog.len(), 51);
        for tool in tools {
            let name = tool["name"].as_str().expect("tool name");
            let entry = catalog.get(name).unwrap_or_else(|| panic!("missing catalog {name}"));
            assert_eq!(tool["description"], entry["description"]);
            assert_eq!(tool["inputSchema"], entry["input_schema"]);
            assert_eq!(tool["outputSchema"], entry["output_schema"]);
            assert_eq!(tool["annotations"], entry["annotations"]);
            assert!(tool.get("title").is_none());
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["title"], format!("{name}Arguments"));
            assert!(tool["inputSchema"]["properties"].is_object());
            assert_eq!(tool["outputSchema"]["type"], "object");
            assert_eq!(tool["outputSchema"]["title"], format!("{name}DictOutput"));
            for flag in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                assert!(
                    tool["annotations"][flag].is_boolean(),
                    "{name} annotation {flag} must be boolean"
                );
            }
            // Original MCP listing uses camelCase with policy separate from the tool object.
            assert!(tool.get("input_schema").is_none());
            assert!(tool.get("policy").is_none());
        }
    }

    #[test]
    fn tools_call_dispatches_operation_identity_and_reports_unwired_known_tools() {
        let expected = operation_catalog_digest();
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"operation_identity","arguments":{}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"operation_identity","arguments":{"include_catalog":true}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"operation_identity","arguments":{"expected_digest":"not-a-digest"}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"prepare_test_environment","arguments":{}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"does_not_exist","arguments":{}}}"#.to_string(),
            format!(
                r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"operation_identity","arguments":{{"expected_digest":"{expected}"}}}}}}"#
            ),
        ]
        .join("\n")
            + "\n";
        let responses = run_session_with(&input, operation_registry(), ServerInfo::default());
        assert_eq!(responses.len(), 6);

        let identity = &responses[0]["result"];
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(identity["isError"], false);
        assert_eq!(identity["structuredContent"]["operation"], "identity");
        assert_eq!(identity["structuredContent"]["schema_version"], 1);
        assert_eq!(identity["structuredContent"]["version"], "1.0");
        assert_eq!(identity["structuredContent"]["operation_count"], 51);
        assert_eq!(
            identity["structuredContent"]["operation_contract_digest"],
            "86d44433067e9d6d315844ef14e35788f0ea18c60383eb4071199ad978db88c4"
        );
        assert_eq!(identity["structuredContent"]["compatibility"], "unknown");
        assert!(identity["structuredContent"].get("catalog").is_none());
        let text = identity["content"][0]["text"].as_str().expect("text content");
        assert_eq!(
            serde_json::from_str::<Value>(text).expect("identity content text is JSON"),
            identity["structuredContent"]
        );

        let with_catalog = &responses[1]["result"];
        assert_eq!(responses[1]["id"], 2);
        assert_eq!(with_catalog["isError"], false);
        let catalog = with_catalog["structuredContent"]["catalog"]
            .as_array()
            .expect("embedded catalog");
        assert_eq!(catalog.len(), 51);
        assert_eq!(catalog[0]["name"], "audit_check_scope");
        assert_eq!(catalog[50]["name"], "verify_verification_bundle");

        let invalid_digest = &responses[2]["result"];
        assert_eq!(responses[2]["id"], 3);
        assert!(responses[2].get("error").is_none());
        assert_eq!(invalid_digest["isError"], true);
        assert!(invalid_digest["content"][0]["text"]
            .as_str()
            .expect("error text")
            .contains("Expected operation digest must be a lowercase SHA-256"));

        let unwired = &responses[3]["result"];
        assert_eq!(responses[3]["id"], 4);
        assert!(responses[3].get("error").is_none());
        assert_eq!(unwired["isError"], true);
        let unwired_text = unwired["content"][0]["text"].as_str().expect("text");
        assert!(unwired_text.contains("prepare_test_environment"), "{unwired_text}");
        assert!(unwired_text.contains("not yet wired"), "{unwired_text}");
        assert!(unwired_text.contains("subsystem is not ported"), "{unwired_text}");
        assert!(unwired.get("structuredContent").is_none());

        let unknown = &responses[4];
        assert_eq!(unknown["id"], 5);
        assert!(unknown.get("result").is_none());
        assert_eq!(unknown["error"]["code"], INVALID_PARAMS);
        assert!(unknown["error"]["message"]
            .as_str()
            .expect("message")
            .contains("Unknown tool: does_not_exist"));

        let aligned = &responses[5]["result"];
        assert_eq!(responses[5]["id"], 6);
        assert_eq!(aligned["isError"], false);
        assert_eq!(aligned["structuredContent"]["compatibility"], "aligned");
    }

    static MCP_TEMP_COUNTER: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    static MCP_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn mcp_temp_dir(label: &str) -> std::path::PathBuf {
        let sequence = MCP_TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "subnano-mcp-{label}-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create temp test directory");
        directory
    }

    fn call_catalog_tool(name: &str, arguments: Value) -> Value {
        let message = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        });
        let responses = run_session_with(
            &format!("{message}\n"),
            operation_registry(),
            ServerInfo::default(),
        );
        assert_eq!(responses.len(), 1);
        responses.into_iter().next().expect("tool response")
    }

    fn assert_structured_success(response: &Value) -> &Value {
        assert!(response.get("error").is_none(), "unexpected JSON-RPC error: {response}");
        let result = &response["result"];
        assert_eq!(result["isError"], false, "tool failed: {result}");
        assert_eq!(result["content"][0]["type"], "text");
        let text = result["content"][0]["text"].as_str().expect("text content");
        let parsed: Value = serde_json::from_str(text).expect("content text is JSON");
        assert_eq!(&parsed, &result["structuredContent"]);
        &result["structuredContent"]
    }

    fn valid_knowledge_package() -> Value {
        let limitations = json!([
            "This package contains selected semantic requirements, not original implementation, tests or history.",
            "Static relationships between capabilities cannot establish complete behavior or semantic equivalence.",
            "Unknown requirements remain explicit; a smaller source target never authorizes dropping selected behavior.",
            "Content filters reject obvious implementation text, but do not prove source isolation or prevent prose from reproducing an implementation.",
            "Use a fresh implementer context and a separately restricted workspace; the original's frozen tests belong to the verifier, and its source is read only from the files a job lends for a call.",
            "Package digests detect changes relative to a trusted receipt; they are not signatures or evidence of correctness."
        ]);
        let evidence_id = "e-0123456789abcdef01234567";
        let unknown_dimension = json!({
            "status": "unknown",
            "contract_ids": [],
            "evidence_ids": [],
            "verified": false,
            "complete_specification_established": false
        });
        let input_dimension = json!({
            "status": "evidence_available",
            "contract_ids": ["c1"],
            "evidence_ids": [evidence_id],
            "verified": false,
            "complete_specification_established": false
        });
        let requirement_evidence = json!({
            "core": {
                "typed_interfaces": unknown_dimension,
                "input_validation": input_dimension,
                "automatic_behavior": unknown_dimension,
                "diagnostics": unknown_dimension,
                "performance": unknown_dimension,
                "legacy_compatibility": unknown_dimension
            }
        });
        let mut unsigned = json!({
            "schema_version": 1,
            "operation": "agent_knowledge_package",
            "overview": "A concise overview.",
            "behavior_verified": false,
            "bindings": {
                "manifest_sha256": "a".repeat(64),
                "capabilities_sha256": "b".repeat(64),
                "source_binding": {}
            },
            "scope": {
                "kept": ["core"],
                "removed_count": 0,
                "mode": "rewrite",
                "scope_policy": "explicit"
            },
            "source_budget": {
                "metric": "tokens",
                "baseline_tokens": 1000,
                "target_tokens": 500,
                "target_percent": 50,
                "tokenizer": {"library": "tiktoken", "version": "0.12.0", "encoding": "cl100k_base"},
                "estimate_only": true,
                "policy": "advisory"
            },
            "capabilities": [{
                "id": "core",
                "label": "Core",
                "description": "Core behavior",
                "parent": null,
                "depends_on": []
            }],
            "contracts": [
                {
                    "id": "global",
                    "capabilities": [],
                    "kind": "behavior",
                    "statement": "Keep global behavior",
                    "status": "reviewed",
                    "evidence_ids": [evidence_id],
                    "details": {}
                },
                {
                    "id": "c1",
                    "capabilities": ["core"],
                    "kind": "behavior",
                    "statement": "Core returns sorted values",
                    "status": "reviewed",
                    "evidence_ids": [evidence_id],
                    "details": {"outputs": ["Sorted list"], "preconditions": ["Sorted input"]}
                },
                {
                    "id": "c2",
                    "capabilities": ["core"],
                    "kind": "unknown",
                    "statement": "Unknown edge behavior",
                    "status": "unknown",
                    "evidence_ids": [],
                    "details": {}
                }
            ],
            "relations": [],
            "evidence": [{
                "id": evidence_id,
                "kind": "review",
                "description": "Host-authored capability summary."
            }],
            "blocking_issues": [],
            "limitations": limitations,
            "rewrite_policy": {"objective": "Keep behavior", "requirements": []},
            "requirement_evidence": requirement_evidence
        });
        let digest = crate::operations::sha256_hex(
            crate::operations::canonical_json(&unsigned).as_bytes(),
        );
        unsigned["package_sha256"] = json!(digest);
        unsigned
    }

    #[test]
    fn tools_call_propose_test_environment_returns_static_proposal() {
        let directory = mcp_temp_dir("proposal");
        std::fs::write(
            directory.join("pyproject.toml"),
            r#"[project]
name = "demo"
requires-python = ">=3.10"
dependencies = ["requests>=2", "./local-path", "demo"]

[project.optional-dependencies]
test = ["pytest>=7", "pytest-xdist"]
docs = ["sphinx"]

[tool.poetry]
"#,
        )
        .expect("write pyproject");
        std::fs::write(
            directory.join("tox.ini"),
            "[testenv]\ndeps =\n    pytest-cov\n    py310: numpy\ncommands =\n    pytest -q\n",
        )
        .expect("write tox.ini");
        std::fs::write(directory.join("requirements-test.txt"), "coverage>=7\n")
            .expect("write requirements");
        std::fs::write(directory.join("setup.py"), "raise SystemExit('never run')\n")
            .expect("write setup.py");
        std::fs::create_dir_all(directory.join("demo")).expect("create package");
        std::fs::write(directory.join("demo/__init__.py"), "").expect("write package init");
        let path = directory.to_string_lossy().into_owned();
        let response = call_catalog_tool(
            "propose_test_environment",
            json!({"path": path}),
        );
        let structured = assert_structured_success(&response);
        assert_eq!(structured["schema_version"], 1);
        assert_eq!(structured["operation"], "test_environment_proposal");
        assert!(structured["created_at"]
            .as_str()
            .expect("created_at")
            .ends_with("+00:00"));
        assert_eq!(structured["project"]["name"], "demo");
        assert_eq!(structured["project"]["requires_python"], ">=3.10");
        assert_eq!(structured["project"]["import_names"], json!(["demo"]));
        assert_eq!(
            structured["runtime_dependencies"],
            json!(["requests>=2", "./local-path", "demo"])
        );
        let test_deps: Vec<&str> = structured["test_dependencies"]
            .as_array()
            .expect("test deps")
            .iter()
            .filter_map(|row| row["requirement"].as_str())
            .collect();
        assert_eq!(test_deps, vec!["pytest>=7", "pytest-xdist", "pytest-cov", "coverage>=7"]);
        assert_eq!(
            structured["conditional_dependencies"][0]["requirement"],
            "numpy"
        );
        assert_eq!(
            structured["conditional_dependencies"][0]["condition"],
            "py310"
        );
        assert_eq!(structured["other_groups"]["extra:docs"], json!(["sphinx"]));
        assert_eq!(
            structured["test_commands"][0]["command"],
            "pytest -q"
        );
        assert_eq!(
            structured["suggested_requirements"],
            json!(["requests>=2", "pytest>=7", "pytest-xdist", "pytest-cov", "coverage>=7"])
        );
        let excluded: Vec<(&str, &str)> = structured["excluded_requirements"]
            .as_array()
            .expect("excluded")
            .iter()
            .map(|row| {
                (
                    row["requirement"].as_str().expect("requirement"),
                    row["reason"].as_str().expect("reason"),
                )
            })
            .collect();
        assert_eq!(
            excluded,
            vec![("./local-path", "local_path"), ("demo", "target_project_itself")]
        );
        assert!(structured["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note.as_str().is_some_and(|text| text.contains("Poetry"))));
        assert!(structured["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note.as_str().is_some_and(|text| text.contains("setup.py was not executed"))));
        assert!(structured["next_step"]
            .as_str()
            .expect("next_step")
            .contains("Review suggested_requirements"));

        // Errors and unknown parameters are tool errors, never fake successes.
        let missing = call_catalog_tool("propose_test_environment", json!({}));
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error text")
            .contains("path is required"));
        let unknown = call_catalog_tool(
            "propose_test_environment",
            json!({"path": path, "bogus": true}),
        );
        assert_eq!(unknown["result"]["isError"], true);
        let unknown_text = unknown["result"]["content"][0]["text"]
            .as_str()
            .expect("error text");
        assert!(unknown_text.contains("propose_test_environment: unknown parameter bogus"));
        assert!(unknown_text.contains("(parameters: path)"));
        assert!(unknown_text.contains(STALE_SKILL));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn tools_call_query_agent_knowledge_queries_object_and_directory() {
        let package = valid_knowledge_package();
        let response = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": package, "query": "sorted", "limit": 20}),
        );
        let structured = assert_structured_success(&response);
        assert_eq!(structured["schema_version"], 1);
        assert_eq!(structured["operation"], "knowledge_query");
        assert_eq!(structured["package_sha256"], package["package_sha256"]);
        assert_eq!(structured["global_contracts"].as_array().map(Vec::len), Some(1));
        assert_eq!(structured["global_contracts"][0]["id"], "global");
        assert_eq!(structured["matches"].as_array().map(Vec::len), Some(1));
        assert_eq!(structured["matches"][0]["id"], "c1");
        assert_eq!(structured["matched_contracts"], 1);
        assert_eq!(structured["returned_contracts"], 1);
        assert_eq!(structured["omitted_contracts"], 0);
        assert_eq!(structured["evidence"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            structured["evidence"][0]["id"],
            "e-0123456789abcdef01234567"
        );
        assert_eq!(structured["scope_blocked"], false);
        assert_eq!(structured["truncated"], false);
        assert_eq!(
            structured["requirement_evidence"]["core"]["input_validation"]["contract_count"],
            1
        );
        assert_eq!(
            structured["requirement_evidence"]["core"]["input_validation"]["evidence_count"],
            1
        );
        assert_eq!(
            structured["full_package_files"],
            json!([
                "index.json",
                "overview.md",
                "capabilities.json",
                "contracts.jsonl",
                "relations.jsonl",
                "evidence.jsonl"
            ])
        );

        // Focused capability query keeps global contracts and the capability unknowns visible.
        let focused = call_catalog_tool(
            "query_agent_knowledge",
            json!({
                "package": package,
                "capability_id": "core",
                "query": "returns sorted",
                "limit": 1
            }),
        );
        let focused_value = assert_structured_success(&focused);
        assert_eq!(focused_value["matches"].as_array().map(Vec::len), Some(1));
        assert_eq!(focused_value["matches"][0]["id"], "c1");
        assert_eq!(focused_value["global_contracts"].as_array().map(Vec::len), Some(1));

        // Errors: unknown capability, invalid limit, tampered digest, unknown parameter.
        let unknown_capability = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": package, "capability_id": "missing"}),
        );
        assert_eq!(unknown_capability["result"]["isError"], true);
        assert!(unknown_capability["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Unknown selected capability"));
        let bad_limit = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": package, "limit": 0}),
        );
        assert_eq!(bad_limit["result"]["isError"], true);
        assert!(bad_limit["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Knowledge query limit must be between 1 and 100"));
        let bad_type = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": package, "capability_id": 7}),
        );
        assert_eq!(bad_type["result"]["isError"], true);
        assert!(bad_type["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Unknown selected capability"));
        let mut tampered = package.clone();
        tampered["overview"] = json!("Changed overview.");
        let tampered_response = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": tampered}),
        );
        assert_eq!(tampered_response["result"]["isError"], true);
        assert!(tampered_response["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Agent knowledge package digest mismatch"));
        let unknown_param = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": package, "extra": 1}),
        );
        assert_eq!(unknown_param["result"]["isError"], true);
        let unknown_text = unknown_param["result"]["content"][0]["text"]
            .as_str()
            .expect("error");
        assert!(unknown_text.contains("unknown parameter extra"));
        assert!(unknown_text.contains("(parameters: capability_id, limit, package, query)"));

        // Fixed-file package directory read with digest/count validation.
        let directory = mcp_temp_dir("knowledge-package");
        let overview = b"overview\n";
        let capabilities =
            serde_json::to_vec(&package["capabilities"]).expect("capabilities json");
        let jsonl = |field: &str| -> Vec<u8> {
            let mut text = String::new();
            for item in package[field].as_array().expect("rows") {
                text.push_str(&serde_json::to_string(item).expect("row json"));
                text.push('\n');
            }
            text.into_bytes()
        };
        let payloads: [(&str, Vec<u8>); 5] = [
            ("overview.md", overview.to_vec()),
            ("capabilities.json", capabilities),
            ("contracts.jsonl", jsonl("contracts")),
            ("relations.jsonl", jsonl("relations")),
            ("evidence.jsonl", jsonl("evidence")),
        ];
        let mut files_map = Map::new();
        for (name, body) in &payloads {
            std::fs::write(directory.join(name), body).expect("write package file");
            files_map.insert(
                name.to_string(),
                json!({
                    "sha256": crate::operations::sha256_hex(body),
                    "bytes": body.len()
                }),
            );
        }
        let mut metadata = package.as_object().cloned().expect("package object");
        for field in ["capabilities", "contracts", "relations", "evidence"] {
            metadata.remove(field);
        }
        let index = json!({
            "schema_version": 1,
            "operation": "agent_knowledge_index",
            "package": Value::Object(metadata),
            "files": Value::Object(files_map),
            "counts": {
                "capabilities": package["capabilities"].as_array().map(Vec::len).unwrap_or(0),
                "contracts": package["contracts"].as_array().map(Vec::len).unwrap_or(0),
                "relations": package["relations"].as_array().map(Vec::len).unwrap_or(0),
                "evidence": package["evidence"].as_array().map(Vec::len).unwrap_or(0)
            }
        });
        std::fs::write(
            directory.join("index.json"),
            serde_json::to_vec(&index).expect("index json"),
        )
        .expect("write index");
        let directory_path = directory.to_string_lossy().into_owned();
        let from_directory = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": directory_path, "query": "sorted"}),
        );
        let directory_value = assert_structured_success(&from_directory);
        assert_eq!(directory_value["matches"][0]["id"], "c1");
        assert_eq!(directory_value["global_contracts"][0]["id"], "global");

        // Tampered directory file is refused with a digest error.
        std::fs::write(directory.join("contracts.jsonl"), b"{}\n").expect("tamper contracts");
        let tampered_directory = call_catalog_tool(
            "query_agent_knowledge",
            json!({"package": directory_path}),
        );
        assert_eq!(tampered_directory["result"]["isError"], true);
        assert!(tampered_directory["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Knowledge file digest mismatch"));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn tools_call_capability_preview_status_reads_receipt_without_token() {
        let _guard = MCP_ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let base = mcp_temp_dir("preview-state");
        let old_xdg = std::env::var_os("XDG_STATE_HOME");
        unsafe {
            std::env::set_var("XDG_STATE_HOME", &base);
        }
        let previews = base.join("nanolize").join("previews");
        let expired_id = "0123456789abcdef0123456789abcdef";
        let expired_dir = previews.join(expired_id);
        std::fs::create_dir_all(&expired_dir).expect("create preview dir");
        std::fs::write(
            expired_dir.join("state.json"),
            serde_json::to_vec(&json!({
                "preview_id": expired_id,
                "status": "expired",
                "provider": "cloudflare_quick_tunnel",
                "public_url": "https://example.trycloudflare.com",
                "started_at": "2026-01-01T00:00:00+00:00",
                "expires_at": "2026-01-01T01:00:00+00:00",
                "ttl_seconds": 3600,
                "control_token": "must-not-leak-token"
            }))
            .expect("state json"),
        )
        .expect("write state");
        std::fs::write(
            expired_dir.join("config.json"),
            serde_json::to_vec(&json!({"control_token": "must-not-leak-token"}))
                .expect("config json"),
        )
        .expect("write config");

        let response = call_catalog_tool(
            "capability_preview_status",
            json!({"preview_id": expired_id}),
        );
        let structured = assert_structured_success(&response);
        assert_eq!(structured["preview_id"], expired_id);
        assert_eq!(structured["status"], "expired");
        assert_eq!(structured["provider"], "cloudflare_quick_tunnel");
        assert_eq!(
            structured["public_url"],
            "https://example.trycloudflare.com"
        );
        assert_eq!(structured["ttl_seconds"], 3600);
        assert!(structured.get("control_token").is_none());
        assert!(!response.to_string().contains("must-not-leak-token"));

        // A live-looking preview whose worker does not answer becomes unavailable, with no token.
        let unavailable_id = "fedcba9876543210fedcba9876543210";
        let unavailable_dir = previews.join(unavailable_id);
        std::fs::create_dir_all(&unavailable_dir).expect("create unavailable preview dir");
        std::fs::write(
            unavailable_dir.join("state.json"),
            serde_json::to_vec(&json!({
                "preview_id": unavailable_id,
                "status": "ready",
                "provider": "cloudflare_quick_tunnel",
                "control_port": 1
            }))
            .expect("state json"),
        )
        .expect("write state");
        std::fs::write(
            unavailable_dir.join("config.json"),
            serde_json::to_vec(&json!({"control_token": "second-secret-token"}))
                .expect("config json"),
        )
        .expect("write config");
        let unavailable = call_catalog_tool(
            "capability_preview_status",
            json!({"preview_id": unavailable_id}),
        );
        let unavailable_value = assert_structured_success(&unavailable);
        assert_eq!(unavailable_value["status"], "unavailable");
        assert!(!unavailable.to_string().contains("second-secret-token"));

        let invalid = call_catalog_tool(
            "capability_preview_status",
            json!({"preview_id": "not-an-id"}),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert!(invalid["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("preview_id must be a 32-character preview identifier"));
        let missing = call_catalog_tool(
            "capability_preview_status",
            json!({"preview_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("state.json"));

        unsafe {
            match old_xdg {
                Some(value) => std::env::set_var("XDG_STATE_HOME", value),
                None => std::env::remove_var("XDG_STATE_HOME"),
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tools_call_execution_review_status_reads_control_and_filters_receipt() {
        let state_root = mcp_temp_dir("review-state");
        let review_id = "abcdefabcdefabcdefabcdefabcdefab";
        let directory = state_root.join("reviews").join(review_id);
        std::fs::create_dir_all(&directory).expect("create review dir");
        let write_receipt = |url: &str| {
            std::fs::write(
                directory.join("receipt.json"),
                serde_json::to_vec(&json!({
                    "review_id": review_id,
                    "status": "running",
                    "url": url,
                    "local_url": url,
                    "state_root": state_root.to_string_lossy(),
                    "public": false,
                    "api_only": false,
                    "control_token": "must-not-leak-review-token",
                    "secret_extra": "filtered-field"
                }))
                .expect("receipt json"),
            )
            .expect("write receipt");
        };
        write_receipt("http://127.0.0.1:1");
        std::fs::write(
            directory.join("control.json"),
            serde_json::to_vec(&json!({
                "token": "review-secret-token",
                "page_key": "page-key"
            }))
            .expect("control json"),
        )
        .expect("write control");
        let root_text = state_root.to_string_lossy().into_owned();
        let unavailable = call_catalog_tool(
            "execution_review_status",
            json!({"state_root": root_text, "review_id": review_id}),
        );
        let unavailable_value = assert_structured_success(&unavailable);
        assert_eq!(unavailable_value["review_id"], review_id);
        assert_eq!(unavailable_value["status"], "unavailable");
        assert_eq!(unavailable_value["url"], "http://127.0.0.1:1/?key=page-key");
        assert!(unavailable_value.get("secret_extra").is_none());
        assert!(unavailable_value.get("control_token").is_none());
        assert!(!unavailable.to_string().contains("review-secret-token"));
        assert!(!unavailable.to_string().contains("filtered-field"));

        // A live loopback control channel answers with the service status.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake review");
        let port = listener.local_addr().expect("listener addr").port();
        let handle = std::thread::spawn(move || {
            use std::io::{Read as _, Write as _};
            let (mut stream, _) = listener.accept().expect("accept control request");
            let mut buffer = [0u8; 4096];
            let count = stream.read(&mut buffer).expect("read request");
            let request = String::from_utf8_lossy(&buffer[..count]).into_owned();
            assert!(request.starts_with("GET /_control/status HTTP/1.0"), "{request}");
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer review-secret-token"),
                "{request}"
            );
            let body = r#"{"status":"ready"}"#;
            let response = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write control response");
        });
        let url = format!("http://127.0.0.1:{port}");
        write_receipt(&url);
        let live = call_catalog_tool(
            "execution_review_status",
            json!({"state_root": root_text, "review_id": review_id}),
        );
        handle.join().expect("fake control server");
        let live_value = assert_structured_success(&live);
        assert_eq!(live_value["status"], "ready");
        assert_eq!(live_value["url"], format!("{url}/?key=page-key"));
        assert!(!live.to_string().contains("review-secret-token"));

        let invalid = call_catalog_tool(
            "execution_review_status",
            json!({"state_root": root_text, "review_id": "bad"}),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert!(invalid["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("review_id must be a 32-character review identifier"));
        let missing = call_catalog_tool(
            "execution_review_status",
            json!({"state_root": root_text, "review_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("receipt.json"));
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn tools_call_rejects_unknown_parameters_for_every_catalog_tool() {
        let response = call_catalog_tool("operation_identity", json!({"bogus": 1}));
        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("error text");
        assert_eq!(
            text,
            format!(
                "operation_identity: unknown parameter bogus (parameters: expected_digest, include_catalog). {STALE_SKILL}"
            )
        );
        assert!(response["result"].get("structuredContent").is_none());

        let unwired = call_catalog_tool("try_runners", json!({}));
        assert!(unwired.get("error").is_none());
        assert_eq!(unwired["result"]["isError"], true);
        let unwired_text = unwired["result"]["content"][0]["text"]
            .as_str()
            .expect("error text");
        assert!(unwired_text.contains("try_runners"));
        assert!(unwired_text.contains("not yet wired"));
        assert!(unwired["result"].get("structuredContent").is_none());

        // Newly wired static scanner validates its required path instead of reporting unwired.
        let wired = call_catalog_tool("discover_performance_claims", json!({}));
        assert_eq!(wired["result"]["isError"], true);
        let wired_text = wired["result"]["content"][0]["text"]
            .as_str()
            .expect("error text");
        assert!(wired_text.contains("path is required"), "{wired_text}");
        assert!(!wired_text.contains("not yet wired"), "{wired_text}");
    }

    #[test]
    fn cli_arg_builders_map_tool_parameters_without_shell() {
        assert_eq!(
            cli_args_inspect("repo path", "src", 5),
            vec!["inspect", "repo path", "--scope", "src", "--limit", "5", "--json"]
        );
        assert_eq!(
            cli_args_discover("repo"),
            vec!["discover", "repo", "--json"]
        );
        assert_eq!(
            cli_args_plan(
                "repo",
                "manifest.json",
                "all",
                Some("plan.json"),
                Some("plan.html")
            ),
            vec![
                "plan",
                "repo",
                "--capabilities",
                "manifest.json",
                "--retain",
                "50",
                "--scope",
                "all",
                "--json",
                "--output",
                "plan.json",
                "--html",
                "plan.html"
            ]
        );
        assert_eq!(
            cli_args_plan("repo", "manifest.json", "core", None, None),
            vec![
                "plan",
                "repo",
                "--capabilities",
                "manifest.json",
                "--retain",
                "50",
                "--scope",
                "core",
                "--json"
            ]
        );
        assert_eq!(
            cli_args_scope_audit("repo", "plan.json"),
            vec!["scope-audit", "repo", "--plan", "plan.json", "--json"]
        );
        assert_eq!(
            cli_args_baseline("repo", "checks.json", Some("baseline.json")),
            vec![
                "baseline",
                "repo",
                "--checks",
                "checks.json",
                "--json",
                "--output",
                "baseline.json"
            ]
        );
        assert_eq!(
            cli_args_verify("repo", "baseline.json"),
            vec!["verify", "repo", "--baseline", "baseline.json", "--json"]
        );
        // None of the mapped argv lists ever contain shell metacharacter wrappers.
        for args in [
            cli_args_inspect("a; echo x", ".", 20),
            cli_args_discover("a && whoami"),
        ] {
            assert!(args.iter().all(|arg| !arg.contains("powershell") && !arg.contains("cmd /c")));
        }
    }

    #[test]
    fn wired_cli_tools_reject_invalid_arguments_before_spawning() {
        let expect_error = |name: &str, arguments: Value, expected: &str| {
            let response = call_catalog_tool(name, arguments);
            assert!(response.get("error").is_none(), "{name}: JSON-RPC error");
            assert_eq!(response["result"]["isError"], true, "{name}: expected tool error");
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .expect("error text");
            assert!(text.contains(expected), "{name}: {text:?} missing {expected:?}");
        };
        expect_error("inspect_repository", json!({}), "path is required");
        expect_error(
            "inspect_repository",
            json!({"path": ".", "limit": 0}),
            "limit must be between 1 and 100",
        );
        expect_error(
            "inspect_repository",
            json!({"path": ".", "limit": 1.5}),
            "limit must be an integer",
        );
        expect_error(
            "discover_capabilities",
            json!({"path": ".", "entrypoints": ["app.py"]}),
            "entrypoint selection is not supported",
        );
        expect_error(
            "plan_capabilities",
            json!({"path": "."}),
            "Give the manifest itself or manifest_path",
        );
        expect_error(
            "plan_capabilities",
            json!({"path": ".", "manifest": {}, "manifest_path": "m.json"}),
            "Give the manifest itself or manifest_path, not both",
        );
        expect_error(
            "plan_capabilities",
            json!({"path": ".", "manifest": {}, "retain_percent": 25}),
            "retain_percent other than 50 is not supported",
        );
        expect_error(
            "plan_capabilities",
            json!({"path": ".", "manifest": {}, "locked": ["core"]}),
            "locked capability selection is not supported",
        );
        expect_error(
            "plan_capabilities",
            json!({"path": ".", "manifest": {}, "excluded": ["core"]}),
            "excluded capability selection is not supported",
        );
        expect_error(
            "audit_check_scope",
            json!({"path": "."}),
            "plan or plan_path is required",
        );
        expect_error(
            "audit_check_scope",
            json!({"path": ".", "plan": {}, "plan_path": "plan.json"}),
            "Give the plan itself or plan_path, not both",
        );
        expect_error(
            "audit_check_scope",
            json!({"path": ".", "plan": {}, "check": " "}),
            "check must not be empty",
        );
        expect_error(
            "capture_baseline",
            json!({"path": ".", "checks": [{"name": "ok", "argv": ["true"]}]}),
            "allow_execution=True is required",
        );
        expect_error(
            "capture_baseline",
            json!({"path": ".", "checks": []}),
            "checks must be a nonempty explicit list",
        );
        expect_error(
            "capture_baseline",
            json!({
                "path": ".",
                "checks": [{"name": "ok", "argv": ["true"]}],
                "scope": "src",
                "allow_execution": true
            }),
            "scope other than '.' is not supported",
        );
        expect_error(
            "verify_repository",
            json!({"path": ".", "baseline_path": "baseline.json"}),
            "allow_execution=True is required",
        );
        expect_error(
            "verify_repository",
            json!({
                "path": ".",
                "baseline_path": "baseline.json",
                "allow_execution": true,
                "runner_argv": ["codex"]
            }),
            "agent auto-repair options",
        );
        expect_error(
            "task_doctor",
            json!({"path": ".", "manifest": {}, "manifest_path": "m.json"}),
            "Give the manifest itself or manifest_path, not both",
        );
        expect_error(
            "job_operation",
            json!({"job_dir": ".", "action": "step"}),
            "allow_execution=True is required",
        );
        expect_error(
            "job_operation",
            json!({"job_dir": ".", "action": "fork", "allow_execution": true}),
            "action `fork` is not yet wired",
        );
        expect_error(
            "job_operation",
            json!({"job_dir": ".", "action": "step", "allow_execution": true, "count": 0}),
            "count must be between 1 and 1000",
        );
        expect_error(
            "job_operation",
            json!({"job_dir": ".", "action": "call", "allow_execution": true}),
            "action `call` is not yet wired",
        );
        expect_error(
            "job_operation",
            json!({"job_dir": ".", "action": "explode"}),
            "action must be one of",
        );
    }

    #[test]
    fn tools_call_new_native_handlers_stop_preview_task_doctor_job_state_job_operation() {
        use crate::job_runtime::{JobConfig, JobStore, branch_for_job};

        // stop_capability_preview reads the preview state directory and never leaks tokens.
        {
            let _guard = MCP_ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let base = mcp_temp_dir("stop-preview-mcp");
            let old_xdg = std::env::var_os("XDG_STATE_HOME");
            unsafe {
                std::env::set_var("XDG_STATE_HOME", &base);
            }
            let preview_id = "11111111111111111111111111111111";
            let directory = base
                .join("nanolize")
                .join("previews")
                .join(preview_id);
            std::fs::create_dir_all(&directory).expect("create preview dir");
            std::fs::write(
                directory.join("state.json"),
                serde_json::to_vec(&json!({
                    "preview_id": preview_id,
                    "status": "stopped",
                    "provider": "cloudflare_quick_tunnel",
                    "control_token": "must-not-leak"
                }))
                .expect("state json"),
            )
            .expect("write state");
            let response = call_catalog_tool(
                "stop_capability_preview",
                json!({"preview_id": preview_id}),
            );
            let structured = assert_structured_success(&response);
            assert_eq!(structured["preview_id"], preview_id);
            assert_eq!(structured["status"], "stopped");
            assert!(!response.to_string().contains("must-not-leak"));
            unsafe {
                match old_xdg {
                    Some(value) => std::env::set_var("XDG_STATE_HOME", value),
                    None => std::env::remove_var("XDG_STATE_HOME"),
                }
            }
            let invalid = call_catalog_tool(
                "stop_capability_preview",
                json!({"preview_id": "bad"}),
            );
            assert_eq!(invalid["result"]["isError"], true);
            assert!(invalid["result"]["content"][0]["text"]
                .as_str()
                .expect("error")
                .contains("preview_id must be a 32-character preview identifier"));
            let _ = std::fs::remove_dir_all(&base);
        }

        // task_doctor reports native capabilities and refuses conflicting manifest inputs.
        let doctor_dir = mcp_temp_dir("doctor-mcp");
        let path_text = doctor_dir.to_string_lossy().into_owned();
        let response = call_catalog_tool("task_doctor", json!({"path": path_text}));
        let structured = assert_structured_success(&response);
        assert_eq!(structured["operation"], "task_doctor");
        assert_eq!(structured["items"]["path"]["status"], "available");
        assert_eq!(structured["items"]["check_scheduler"]["status"], "unavailable");
        assert!(structured["items"]["gpus"]["detail"]["count"].is_u64());
        let conflict = call_catalog_tool(
            "task_doctor",
            json!({"path": path_text, "manifest": {}, "manifest_path": "m.json"}),
        );
        assert_eq!(conflict["result"]["isError"], true);

        // job_state and job_operation step drive the native JobStore/JobRunner.
        let root = mcp_temp_dir("job-mcp");
        let job_dir = root.join("job");
        let branch = branch_for_job("mcp-job").expect("branch");
        let config = JobConfig::new("mcp-job", root.join("repo"), &job_dir, branch, "abc123");
        JobStore::new(&job_dir)
            .init(&config)
            .expect("init job");
        let job_dir_text = job_dir.to_string_lossy().into_owned();
        let response = call_catalog_tool("job_state", json!({"job_dir": job_dir_text}));
        let structured = assert_structured_success(&response);
        assert_eq!(structured["operation"], "job_state");
        assert_eq!(structured["job_id"], "mcp-job");
        assert_eq!(structured["phase"], "queued");
        assert_eq!(structured["next_step"]["action"], "begin_freeze");
        assert_eq!(structured["operations_total"], 0);
        let unknown_artifact = call_catalog_tool(
            "job_state",
            json!({"job_dir": job_dir_text, "artifact": "verification-1"}),
        );
        assert_eq!(unknown_artifact["result"]["isError"], true);
        assert!(unknown_artifact["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("Unknown artifact id verification-1"));

        let step = call_catalog_tool(
            "job_operation",
            json!({
                "job_dir": job_dir_text,
                "action": "step",
                "allow_execution": true,
                "count": 1
            }),
        );
        let step_value = assert_structured_success(&step);
        assert_eq!(step_value["action"], "step");
        assert_eq!(step_value["advanced"], true);
        assert_eq!(step_value["phase"], "freezing");
        assert_eq!(step_value["steps"][0]["action"], "begin_freeze");
        let after = call_catalog_tool("job_state", json!({"job_dir": job_dir_text}));
        let after_value = assert_structured_success(&after);
        assert_eq!(after_value["phase"], "freezing");
        assert_eq!(after_value["state"]["step_count"], 1);
        let missing = call_catalog_tool(
            "job_state",
            json!({"job_dir": root.join("missing").to_string_lossy()}),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("FileNotFoundError"));

        let _ = std::fs::remove_dir_all(&doctor_dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wired_operation_set_partitions_all_51_tools() {
        use std::collections::BTreeSet;
        assert_eq!(WIRED_OPERATIONS.len(), 28);
        let wired: BTreeSet<&str> = WIRED_OPERATIONS.iter().copied().collect();
        assert_eq!(wired.len(), WIRED_OPERATIONS.len(), "no duplicate wired names");
        let all: BTreeSet<&str> = MCP_TOOL_ORDER.iter().copied().collect();
        assert!(wired.is_subset(&all));
        assert_eq!(all.len() - wired.len(), 23);
        for name in MCP_TOOL_ORDER {
            let response = call_catalog_tool(name, json!({}));
            assert!(response.get("error").is_none(), "{name}: JSON-RPC error");
            let result = &response["result"];
            let text = result["content"][0]["text"].as_str().expect("text content");
            if wired.contains(name) {
                assert!(
                    !text.contains("not yet wired"),
                    "{name} is in WIRED_OPERATIONS but reported unwired: {text}"
                );
            } else {
                assert_eq!(result["isError"], true, "{name}");
                assert!(text.contains("not yet wired"), "{name}: {text}");
                assert!(text.contains(name), "{name}: {text}");
            }
        }
    }

    #[test]
    fn tools_call_execution_job_lifecycle_hold_resume_cancel_cleanup() {
        use crate::job_runtime::{JobConfig, JobPhase, JobStore, JobWorkspaces, OperationRecord, OperationStatus, branch_for_job};

        let root = mcp_temp_dir("exec-job-mcp");
        let state_root = root.join("state");
        let review_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let job_id = "job-1";
        let job_dir = state_root.join("jobs").join(job_id);
        let branch = branch_for_job(job_id).expect("branch");
        let mut config = JobConfig::new(job_id, root.join("repo"), &job_dir, branch, "abc123");
        config.extra.insert("review_id".to_string(), json!(review_id));
        let store = JobStore::new(&job_dir);
        store.init(&config).expect("init job");
        let workspaces = JobWorkspaces::from_config(&config).expect("workspaces");
        workspaces.create_directories().expect("create workspace dirs");
        let saved_artifact = store
            .put_artifact("verification", &json!({"ok": true}))
            .expect("put artifact");
        let mut record = OperationRecord::new("verification", "owner", json!({}));
        record.status = OperationStatus::Ok;
        record.artifacts.push(saved_artifact.clone());
        record.result = Some(json!({"passed": true}));
        store.journal().append_operation(record).expect("append operation");

        let state_root_text = state_root.to_string_lossy().into_owned();
        let job_dir_text = job_dir.to_string_lossy().into_owned();

        let status = call_catalog_tool(
            "execution_job_status",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        let status_value = assert_structured_success(&status);
        assert_eq!(status_value["operation"], "execution_job_status");
        assert_eq!(status_value["job_id"], job_id);
        assert_eq!(status_value["phase"], "queued");
        assert_eq!(status_value["terminal"], false);
        assert_eq!(status_value["verification"]["passed"], false);
        assert_eq!(status_value["cleanup"]["status"], "pending");
        assert!(status_value["limitations"].as_array().is_some_and(|items| !items.is_empty()));

        // job_operation safe read actions: state, status, journal, artifact.
        let state_action = call_catalog_tool(
            "job_operation",
            json!({"job_dir": job_dir_text, "action": "state"}),
        );
        let state_value = assert_structured_success(&state_action);
        assert_eq!(state_value["action"], "state");
        assert_eq!(state_value["phase"], "queued");
        assert_eq!(state_value["operations_total"], 1);
        let status_action = call_catalog_tool(
            "job_operation",
            json!({"job_dir": job_dir_text, "action": "status"}),
        );
        let status_action_value = assert_structured_success(&status_action);
        assert_eq!(status_action_value["action"], "status");
        let journal_action = call_catalog_tool(
            "job_operation",
            json!({"job_dir": job_dir_text, "action": "journal", "count": 1}),
        );
        let journal_value = assert_structured_success(&journal_action);
        assert_eq!(journal_value["action"], "journal");
        assert_eq!(journal_value["returned_count"], 1);
        assert_eq!(journal_value["operation_count"], 1);
        assert!(journal_value["records"].as_array().is_some_and(|rows| rows.len() == 1));
        let artifact_action = call_catalog_tool(
            "job_operation",
            json!({
                "job_dir": job_dir_text,
                "action": "artifact",
                "params": {"artifact": saved_artifact.id}
            }),
        );
        let artifact_value = assert_structured_success(&artifact_action);
        assert_eq!(artifact_value["action"], "artifact");
        assert_eq!(artifact_value["ok"], true);
        let bad_artifact_params = call_catalog_tool(
            "job_operation",
            json!({
                "job_dir": job_dir_text,
                "action": "artifact",
                "params": {"artifact": saved_artifact.id, "extra": 1}
            }),
        );
        assert_eq!(bad_artifact_params["result"]["isError"], true);
        assert!(bad_artifact_params["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("must contain only \"artifact\""));

        // Advance one deterministic step so hold/resume restore a non-queued phase.
        let step = call_catalog_tool(
            "job_operation",
            json!({
                "job_dir": job_dir_text,
                "action": "step",
                "allow_execution": true,
                "count": 1
            }),
        );
        let step_value = assert_structured_success(&step);
        assert_eq!(step_value["phase"], "freezing");

        let hold = call_catalog_tool(
            "hold_execution_job",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        let hold_value = assert_structured_success(&hold);
        assert_eq!(hold_value["held"], true);
        assert_eq!(hold_value["already_held"], false);
        assert_eq!(hold_value["phase"], "paused");
        assert_eq!(hold_value["hold"]["takes_effect"], "current_step");
        let checkpoint = hold_value["hold"]["checkpoint_sha256"]
            .as_str()
            .expect("checkpoint")
            .to_string();
        assert_eq!(checkpoint.len(), 64);
        assert!(hold_value["journal_operation_id"].as_str().is_some_and(|id| id.starts_with("op-")));
        let hold_again = call_catalog_tool(
            "hold_execution_job",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        let hold_again_value = assert_structured_success(&hold_again);
        assert_eq!(hold_again_value["already_held"], true);
        assert_eq!(hold_again_value["hold"]["checkpoint_sha256"], checkpoint);

        let held_status = call_catalog_tool(
            "execution_job_status",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        let held_status_value = assert_structured_success(&held_status);
        assert_eq!(held_status_value["phase"], "paused");
        assert_eq!(held_status_value["held"], true);
        assert_eq!(held_status_value["terminal"], false);

        let resume_without_allow = call_catalog_tool(
            "resume_execution_job",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        assert_eq!(resume_without_allow["result"]["isError"], true);
        assert!(resume_without_allow["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("allow_execution=True is required"));

        // Tampering with the persisted state breaks the recorded checkpoint identity.
        let original_state = store.read_state().expect("read state");
        let mut tampered = original_state.clone();
        tampered.step_count += 7;
        store.write_state(&tampered).expect("write tampered state");
        let tampered_resume = call_catalog_tool(
            "resume_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        assert_eq!(tampered_resume["result"]["isError"], true);
        assert!(tampered_resume["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("checkpoint identities do not match"));
        store.write_state(&original_state).expect("restore state");

        let bad_extra = call_catalog_tool(
            "resume_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true,
                "extra_seconds": -5
            }),
        );
        assert_eq!(bad_extra["result"]["isError"], true);
        assert!(bad_extra["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("extra_seconds must be a positive finite number"));

        let resume = call_catalog_tool(
            "resume_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true,
                "extra_seconds": 60,
                "extra_tokens": 100,
                "deliver": true,
                "checks_local": true,
                "exclude_unrunnable": false
            }),
        );
        let resume_value = assert_structured_success(&resume);
        assert_eq!(resume_value["resumed"], true);
        assert_eq!(resume_value["phase"], "freezing");
        assert_eq!(resume_value["checkpoint"]["verified"], true);
        assert_eq!(resume_value["budget"]["extra_seconds"], 60.0);
        assert_eq!(resume_value["budget"]["extra_tokens"], 100);
        assert_eq!(resume_value["options"]["deliver"], true);
        assert_eq!(resume_value["hold"]["active"], false);
        assert_eq!(store.read_state().expect("state").phase, JobPhase::Freezing);

        // Cancel requires authorization, is idempotent, and preserves evidence.
        let cancel_without_allow = call_catalog_tool(
            "cancel_execution_job",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        assert_eq!(cancel_without_allow["result"]["isError"], true);
        assert!(cancel_without_allow["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("allow_execution=True is required"));
        let cancel = call_catalog_tool(
            "cancel_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        let cancel_value = assert_structured_success(&cancel);
        assert_eq!(cancel_value["cancelled"], true);
        assert_eq!(cancel_value["already_cancelled"], false);
        assert_eq!(cancel_value["phase"], "cancelled");
        assert_eq!(cancel_value["terminal"], true);
        assert_eq!(cancel_value["logs_retained"], true);
        assert_eq!(cancel_value["artifacts_retained"], true);
        let cancelled_status = call_catalog_tool(
            "execution_job_status",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        let cancelled_status_value = assert_structured_success(&cancelled_status);
        assert_eq!(cancelled_status_value["phase"], "cancelled");
        assert_eq!(cancelled_status_value["terminal"], true);
        assert_eq!(cancelled_status_value["hold"]["active"], false);
        let cancel_again = call_catalog_tool(
            "cancel_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        let cancel_again_value = assert_structured_success(&cancel_again);
        assert_eq!(cancel_again_value["already_cancelled"], true);
        let resume_cancelled = call_catalog_tool(
            "resume_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        assert_eq!(resume_cancelled["result"]["isError"], true);
        assert!(resume_cancelled["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("terminal"));

        // Cleanup removes only empty owned workspace directories and keeps evidence.
        let cleanup_without_allow = call_catalog_tool(
            "cleanup_execution_job",
            json!({"state_root": state_root_text, "review_id": review_id, "job_id": job_id}),
        );
        assert_eq!(cleanup_without_allow["result"]["isError"], true);
        let cleanup = call_catalog_tool(
            "cleanup_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        let cleanup_value = assert_structured_success(&cleanup);
        assert_eq!(cleanup_value["status"], "complete");
        assert_eq!(cleanup_value["artifacts_preserved"], true);
        assert!(cleanup_value["cleaned"].as_array().is_some_and(|rows| rows.len() == 2));
        assert!(!job_dir.join("worktree").exists());
        assert!(!job_dir.join("original-worktree").exists());
        assert!(job_dir.join("artifacts").is_dir());
        assert!(job_dir.join("config.json").is_file());
        assert!(job_dir.join("state.json").is_file());
        assert!(job_dir.join("operations.jsonl").is_file());
        let journal_after = call_catalog_tool(
            "job_operation",
            json!({"job_dir": job_dir_text, "action": "journal", "count": 100}),
        );
        let journal_after_value = assert_structured_success(&journal_after);
        assert!(journal_after_value["operation_count"].as_u64().unwrap_or(0) >= 5);
        let artifact_after = call_catalog_tool(
            "job_operation",
            json!({
                "job_dir": job_dir_text,
                "action": "artifact",
                "params": {"artifact": saved_artifact.id}
            }),
        );
        let artifact_after_value = assert_structured_success(&artifact_after);
        assert_eq!(artifact_after_value["ok"], true);

        // A non-empty workspace directory is preserved and reported as pending.
        let non_empty = job_dir.join("worktree");
        std::fs::create_dir_all(&non_empty).expect("recreate worktree");
        std::fs::write(non_empty.join("keep.txt"), "precious").expect("write kept file");
        let cleanup_pending = call_catalog_tool(
            "cleanup_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        let cleanup_pending_value = assert_structured_success(&cleanup_pending);
        assert_eq!(cleanup_pending_value["status"], "pending");
        assert_eq!(non_empty.join("keep.txt").is_file(), true);
        assert!(cleanup_pending_value["pending"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("directory is not empty")))));
        // Once the preserved directory is emptied, a retry cleans it and clears stale workspace pending rows.
        std::fs::remove_file(non_empty.join("keep.txt")).expect("remove kept file");
        let cleanup_retry = call_catalog_tool(
            "cleanup_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "allow_execution": true
            }),
        );
        let cleanup_retry_value = assert_structured_success(&cleanup_retry);
        assert_eq!(cleanup_retry_value["status"], "complete");
        assert!(cleanup_retry_value["pending"].as_array().is_some_and(Vec::is_empty));
        assert!(!non_empty.exists());
        let cleanup_blocked = call_catalog_tool(
            "cleanup_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": "missing-job",
                "allow_execution": true
            }),
        );
        assert_eq!(cleanup_blocked["result"]["isError"], true);
        assert!(cleanup_blocked["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("FileNotFoundError"));

        // Wrong review id and malformed identifiers are refused.
        let wrong_review = call_catalog_tool(
            "execution_job_status",
            json!({
                "state_root": state_root_text,
                "review_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "job_id": job_id
            }),
        );
        assert_eq!(wrong_review["result"]["isError"], true);
        assert!(wrong_review["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("does not belong to review"));
        let bad_job_id = call_catalog_tool(
            "execution_job_status",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": "../escape"
            }),
        );
        assert_eq!(bad_job_id["result"]["isError"], true);
        let bad_review_id = call_catalog_tool(
            "execution_job_status",
            json!({"state_root": state_root_text, "review_id": "bad", "job_id": job_id}),
        );
        assert_eq!(bad_review_id["result"]["isError"], true);
        assert!(bad_review_id["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("32-character review identifier"));
        let unknown_hold_param = call_catalog_tool(
            "hold_execution_job",
            json!({
                "state_root": state_root_text,
                "review_id": review_id,
                "job_id": job_id,
                "force": true
            }),
        );
        assert_eq!(unknown_hold_param["result"]["isError"], true);
        assert!(unknown_hold_param["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("unknown parameter force"));

        // Review-scoped native job layout is also resolved and verified.
        let review_root = root.join("review-root");
        let review_job_id = "job-2";
        let review_job_dir = review_root
            .join("reviews")
            .join(review_id)
            .join("jobs")
            .join(review_job_id);
        let review_branch = branch_for_job(review_job_id).expect("branch");
        let review_config = JobConfig::new(
            review_job_id,
            root.join("repo"),
            &review_job_dir,
            review_branch,
            "abc123",
        );
        JobStore::new(&review_job_dir)
            .init(&review_config)
            .expect("init review job");
        let review_status = call_catalog_tool(
            "execution_job_status",
            json!({
                "state_root": review_root.to_string_lossy(),
                "review_id": review_id,
                "job_id": review_job_id
            }),
        );
        let review_status_value = assert_structured_success(&review_status);
        assert_eq!(review_status_value["job_id"], review_job_id);
        assert_eq!(review_status_value["phase"], "queued");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_call_discover_performance_claims_scans_statically_and_writes_bounded_output() {
        let root = mcp_temp_dir("perf-claims-mcp");
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("tests")).expect("create tests");
        std::fs::create_dir_all(repo.join("benchmarks")).expect("create benchmarks");
        std::fs::write(
            repo.join("README.md"),
            "# Demo\n\n## Performance\n\nOur parser is 3x faster and shows 12 ms latency.\n\n```\nthroughput 500 req/s\n```\n",
        )
        .expect("write readme");
        std::fs::write(
            repo.join("tests").join("test_speed.py"),
            "import timeit\n\ndef benchmark_sorting():\n    return 1\n",
        )
        .expect("write test");
        std::fs::write(
            repo.join("benchmarks").join("run.sh"),
            "#!/bin/sh\npytest --benchmark-only\n",
        )
        .expect("write shell");
        std::fs::write(
            repo.join("pyproject.toml"),
            "[tool.pytest.ini_options]\nmarkers = [\"benchmark: performance\"]\n",
        )
        .expect("write pyproject");
        let repo_text = repo.to_string_lossy().into_owned();
        let response = call_catalog_tool("discover_performance_claims", json!({"path": repo_text}));
        let value = assert_structured_success(&response);
        assert_eq!(value["operation"], "discover_performance_claims");
        assert_eq!(value["complete"], false);
        assert!(value["warnings"]
            .as_array()
            .is_some_and(|warnings| warnings.iter().any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("Git tracking was not consulted")))));
        assert!(value["summary"]["files"].as_u64().unwrap_or(0) >= 4);
        assert!(value["summary"]["files_read_by_language"]["python"].as_u64().unwrap_or(0) >= 1);
        let candidates = value["candidates"].as_array().expect("candidates");
        assert!(!candidates.is_empty());
        assert!(value["summary"]["candidates"]["statement"].as_u64().unwrap_or(0) >= 1);
        assert!(value["summary"]["candidates"]["benchmark"].as_u64().unwrap_or(0) >= 2);
        assert!(value["summary"]["candidates"]["automation"].as_u64().unwrap_or(0) >= 1);
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "statement"
                && candidate["file"] == "README.md"
                && candidate["text"].as_str().is_some_and(|text| text.contains("3x faster"))
                && candidate["reason"].as_str().is_some_and(|reason| reason.contains("under a performance heading"))
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "benchmark"
                && candidate["file"] == "tests/test_speed.py"
                && candidate["idiom"] == "benchmark-function"
                && candidate["reason"].as_str().is_some_and(|reason| reason.contains("in a test file"))
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "benchmark"
                && candidate["file"] == "tests/test_speed.py"
                && candidate["idiom"] == "timeit"
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "automation"
                && candidate["file"] == "benchmarks/run.sh"
                && candidate["idiom"] == "pytest-benchmark"
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "benchmark" && candidate["file"] == "benchmarks"
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate["kind"] == "automation" && candidate["file"] == "pyproject.toml"
        }));

        // Output must be a new .json outside the repository or under .nanolize.
        let inside = repo.join("claims.json");
        let inside_response = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": repo_text, "output": inside.to_string_lossy()}),
        );
        assert_eq!(inside_response["result"]["isError"], true);
        assert!(inside_response["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("outside the repository or under its .nanolize directory"));
        let outside = root.join("claims.json");
        let outside_response = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": repo_text, "output": outside.to_string_lossy()}),
        );
        let outside_value = assert_structured_success(&outside_response);
        assert!(outside_value.get("candidates").is_none());
        assert_eq!(outside_value["left_out"], json!(["candidates"]));
        assert!(outside_value["output_path"]
            .as_str()
            .is_some_and(|path| path.ends_with("claims.json")));
        let written: Value =
            serde_json::from_slice(&std::fs::read(&outside).expect("read output")).expect("json");
        assert!(written["candidates"].as_array().is_some_and(|rows| !rows.is_empty()));
        assert_eq!(written["summary"], value["summary"]);
        let exists_response = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": repo_text, "output": outside.to_string_lossy()}),
        );
        assert_eq!(exists_response["result"]["isError"], true);
        assert!(exists_response["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("already exists"));
        let under_nanolize = repo.join(".nanolize").join("claims.json");
        std::fs::create_dir_all(repo.join(".nanolize")).expect("create .nanolize");
        let allowed = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": repo_text, "output": under_nanolize.to_string_lossy()}),
        );
        assert_structured_success(&allowed);
        assert!(under_nanolize.is_file());
        let missing = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": root.join("absent").to_string_lossy()}),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("FileNotFoundError"));
        let unknown = call_catalog_tool(
            "discover_performance_claims",
            json!({"path": repo_text, "bogus": 1}),
        );
        assert_eq!(unknown["result"]["isError"], true);
        assert!(unknown["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("unknown parameter bogus"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_call_run_dashboard_status_reads_stored_run_state_without_secrets() {
        let root = mcp_temp_dir("run-dashboard-mcp");
        let state_root = root.join("state");
        let run_id = "run-1";
        let review_id = "cccccccccccccccccccccccccccccccc";
        let run_dir = state_root.join("runs").join(run_id);
        std::fs::create_dir_all(&run_dir).expect("create run dir");
        std::fs::write(
            run_dir.join("state.json"),
            serde_json::to_vec(&json!({
                "run_id": run_id,
                "status": "active",
                "current_stage": "discover",
                "steps": [{"id": "env", "status": "done"}],
                "metrics": [{"label": "files", "value": "12"}],
                "review_id": review_id,
                "job_id": "job-9",
                "page_key": "must-not-leak-page-key",
                "control_token": "must-not-leak-control-token",
                "secret_extra": "must-not-leak-extra"
            }))
            .expect("run state json"),
        )
        .expect("write run state");
        let state_root_text = state_root.to_string_lossy().into_owned();
        let response = call_catalog_tool(
            "run_dashboard_status",
            json!({"state_root": state_root_text, "run_id": run_id}),
        );
        let value = assert_structured_success(&response);
        assert_eq!(value["operation"], "run_dashboard_status");
        assert_eq!(value["run_id"], run_id);
        assert_eq!(value["status"], "active");
        assert_eq!(value["current_stage"], "discover");
        assert_eq!(value["stage"], "discover");
        assert_eq!(value["review"], review_id);
        assert_eq!(value["job"], "job-9");
        assert_eq!(value["run"]["steps"][0]["id"], "env");
        assert!(!response.to_string().contains("must-not-leak"));
        assert!(value["limitations"].as_array().is_some_and(|items| !items.is_empty()));

        // A flat runs/<run_id>.json fallback is also supported.
        let flat_id = "run-2";
        std::fs::write(
            state_root.join("runs").join(format!("{flat_id}.json")),
            serde_json::to_vec(&json!({
                "status": "done",
                "stage": "deliver",
                "review": {"review_id": review_id},
                "jobs": [{"job_id": "job-1"}, {"job_id": "job-2"}]
            }))
            .expect("flat run json"),
        )
        .expect("write flat run state");
        let flat = call_catalog_tool(
            "run_dashboard_status",
            json!({"state_root": state_root_text, "run_id": flat_id}),
        );
        let flat_value = assert_structured_success(&flat);
        assert_eq!(flat_value["status"], "done");
        assert_eq!(flat_value["current_stage"], "deliver");
        assert_eq!(flat_value["review"]["review_id"], review_id);
        assert_eq!(flat_value["job"]["job_id"], "job-2");

        let missing = call_catalog_tool(
            "run_dashboard_status",
            json!({"state_root": state_root_text, "run_id": "absent"}),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(missing["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("FileNotFoundError"));
        let invalid = call_catalog_tool(
            "run_dashboard_status",
            json!({"state_root": state_root_text, "run_id": "../escape"}),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert!(invalid["result"]["content"][0]["text"]
            .as_str()
            .expect("error")
            .contains("run_id must be non-empty letters"));
        let missing_root = call_catalog_tool(
            "run_dashboard_status",
            json!({"state_root": root.join("absent").to_string_lossy(), "run_id": run_id}),
        );
        assert_eq!(missing_root["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn newly_wired_six_codegraph_and_branch_tools_work_end_to_end() {
        let root = mcp_temp_dir("six-new-mcp");
        let repo = root.join("repo");
        let state = root.join("state");
        std::fs::create_dir_all(&repo).expect("repo dir");
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(repo.join("lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n")
            .expect("write lib.rs");
        let manifest_path = root.join("manifest.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string(&json!({"kept": ["lib.rs"], "retired": []})).expect("json"),
        )
        .expect("write manifest");
        let bound_out = root.join("bound.json");
        let prop_out = root.join("proposal.json");

        // Init git repo for open/close input branch.
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["add", "."],
            vec!["commit", "-m", "init"],
        ] {
            let st = Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .expect("git");
            assert!(st.success(), "git {args:?} failed");
        }

        let r_prep_refused = call_catalog_tool("prepare_codegraph", json!({}));
        assert_eq!(r_prep_refused["result"]["isError"], true);
        assert!(r_prep_refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("allow_execution=true"));

        let r_prep = call_catalog_tool("prepare_codegraph", json!({"allow_execution": true}));
        assert_ne!(r_prep["result"]["isError"], true);
        assert!(r_prep["result"]["content"][0]["text"].as_str().unwrap().contains("native-rust-scope-ext"));

        let r_bind_missing = call_catalog_tool(
            "bind_understanding",
            json!({
                "path": repo.to_string_lossy(),
                "manifest_path": manifest_path.to_string_lossy(),
                "output_path": bound_out.to_string_lossy(),
                "state_root": state.to_string_lossy()
            }),
        );
        assert_eq!(r_bind_missing["result"]["isError"], true);
        assert!(r_bind_missing["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("build_code_index first"));

        let r_idx = call_catalog_tool(
            "build_code_index",
            json!({"path": repo.to_string_lossy(), "state_root": state.to_string_lossy()}),
        );
        assert_ne!(r_idx["result"]["isError"], true);
        assert!(r_idx["result"]["content"][0]["text"].as_str().unwrap().contains("built"));

        let r_bind = call_catalog_tool(
            "bind_understanding",
            json!({
                "path": repo.to_string_lossy(),
                "manifest_path": manifest_path.to_string_lossy(),
                "output_path": bound_out.to_string_lossy(),
                "state_root": state.to_string_lossy()
            }),
        );
        assert_ne!(r_bind["result"]["isError"], true);
        assert!(bound_out.is_file());
        let bound_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&bound_out).expect("read bound"))
                .expect("parse bound");
        assert!(bound_json.get("understanding").is_some());
        assert!(bound_json.get("understanding_binding").is_none());

        let r_bind_overwrite = call_catalog_tool(
            "bind_understanding",
            json!({
                "path": repo.to_string_lossy(),
                "manifest_path": manifest_path.to_string_lossy(),
                "output_path": bound_out.to_string_lossy(),
                "state_root": state.to_string_lossy()
            }),
        );
        assert_eq!(r_bind_overwrite["result"]["isError"], true);
        assert!(r_bind_overwrite["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("already exists"));

        let r_prop = call_catalog_tool(
            "propose_contract",
            json!({
                "path": repo.to_string_lossy(),
                "manifest_path": manifest_path.to_string_lossy(),
                "output_path": prop_out.to_string_lossy(),
                "carry": false,
                "recover": false,
                "inputs": ["lib.rs"]
            }),
        );
        assert_ne!(r_prop["result"]["isError"], true);
        assert!(prop_out.is_file());
        let prop_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&prop_out).expect("read prop"))
                .expect("parse prop");
        assert_eq!(prop_json["partial"], true);
        assert_eq!(
            prop_json["requested_unsupported_options"],
            json!(["carry", "recover", "inputs"])
        );

        let r_prop_overwrite = call_catalog_tool(
            "propose_contract",
            json!({
                "path": repo.to_string_lossy(),
                "manifest_path": manifest_path.to_string_lossy(),
                "output_path": prop_out.to_string_lossy()
            }),
        );
        assert_eq!(r_prop_overwrite["result"]["isError"], true);
        assert!(r_prop_overwrite["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("already exists"));

        let r_open = call_catalog_tool(
            "open_input_branch",
            json!({"path": repo.to_string_lossy(), "state_root": state.to_string_lossy()}),
        );
        assert_ne!(r_open["result"]["isError"], true, "{r_open}");

        let r_close = call_catalog_tool(
            "close_input_branch",
            json!({"path": repo.to_string_lossy(), "state_root": state.to_string_lossy()}),
        );
        assert_ne!(r_close["result"]["isError"], true, "{r_close}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pe_registry_lists_and_rejects_bad_calls_over_jsonrpc() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"pe_select","arguments":{"nope":1}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"not_a_pe_tool","arguments":{}}}"#,
            "\n"
        );
        let responses = run_session_with(input, pe_registry(), ServerInfo::default());
        assert_eq!(responses.len(), 3);
        let tools = responses[0]["result"]["tools"]
            .as_array()
            .expect("tools array");
        assert_eq!(tools.len(), 8);
        assert!(tools.iter().all(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("pe_"))
        }));
        assert_eq!(responses[1]["result"]["isError"], true);
        assert_eq!(responses[2]["error"]["code"], INVALID_PARAMS);
    }
}
