//! SubBerry: Native Rust Durable Orchestration Kernel (Round 2).
//!
//! Implements the frozen SubBerry contract (`docs/subberry/CONTRACT.md`) and
//! deterministic Pattern Router (`docs/subberry/PATTERNS.md`) with zero
//! JS/Python runtime and zero external dependencies beyond the crates already
//! in `Cargo.toml` (`serde`, `serde_json`, `sha2`).
//!
//! Core components:
//! - 5 runtime primitives: [`Session`], [`Thread`], [`Call`], [`Port`], and
//!   append-only immutable [`Event`] history with JSONL serialization and
//!   strict replay ([`replay_events`]).
//! - Orthogonal call state machine: [`CallPhase`] separated from [`Outcome`]
//!   and late [`EvidenceRecord`] reconciliation, with derived [`call_status`].
//! - 9-step pre-execution gate inside [`Session::admit`] plus Step 9
//!   pre-dispatch re-fence inside [`Session::confirm_dispatch`].
//! - Deterministic 34-entry pattern router ([`select_pattern`]) mapped to
//!   host concurrency lanes ([`LaneKind`], [`LaneConfig`], [`LanePool`])
//!   calibrated for i9-14900KF (24C/32T, 31.8 GB RAM).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Inline event payload limit (16 KiB). Larger payloads are stored by SHA-256
/// content reference inside [`Session::blobs`].
pub const MAX_INLINE_BLOB_BYTES: usize = 16 * 1024;

/// Maximum length of diagnostic failure messages attached to outcomes.
pub const MAX_FAILURE_MESSAGE_CHARS: usize = 2_048;

/// Default call-count limit for a root session budget when unspecified.
pub const DEFAULT_ROOT_BUDGET_LIMIT: u64 = 1_024;

/// Default unfinished call capacity for a session.
pub const DEFAULT_CALL_CAPACITY: usize = 256;

/// Default bounded message-queue capacity for a [`Port`].
pub const DEFAULT_PORT_QUEUE_CAPACITY: usize = 64;

// ---------------------------------------------------------------------------
// Errors & Machine Error Codes
// ---------------------------------------------------------------------------

/// Machine-readable error codes matching the frozen SubBerry contract so
/// upper layers never regex-match prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    PermissionDenied,
    CallBudgetExhausted,
    TokenBudgetExhausted,
    RequestConflict,
    SessionInactive,
    SessionReleaseUnconfirmed,
    RecordingUnavailable,
    CapacityExceeded,
    LinkageError,
    StateNarrowed,
    InvalidDeadline,
    DeadlineExceeded,
    InvalidCallInput,
    SchemaMismatch,
    CallCancelled,
    InvalidTransition,
    JournalError,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::CallBudgetExhausted => "CALL_BUDGET_EXHAUSTED",
            Self::TokenBudgetExhausted => "TOKEN_BUDGET_EXHAUSTED",
            Self::RequestConflict => "REQUEST_CONFLICT",
            Self::SessionInactive => "SESSION_INACTIVE",
            Self::SessionReleaseUnconfirmed => "SESSION_RELEASE_UNCONFIRMED",
            Self::RecordingUnavailable => "RECORDING_UNAVAILABLE",
            Self::CapacityExceeded => "CAPACITY_EXCEEDED",
            Self::LinkageError => "LINKAGE_ERROR",
            Self::StateNarrowed => "STATE_NARROWED",
            Self::InvalidDeadline => "INVALID_DEADLINE",
            Self::DeadlineExceeded => "DEADLINE_EXCEEDED",
            Self::InvalidCallInput => "INVALID_CALL_INPUT",
            Self::SchemaMismatch => "SCHEMA_MISMATCH",
            Self::CallCancelled => "CALL_CANCELLED",
            Self::InvalidTransition => "INVALID_TRANSITION",
            Self::JournalError => "JOURNAL_ERROR",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured error returned by all SubBerry operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubBerryError {
    pub code: ErrorCode,
    pub message: String,
}

impl SubBerryError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: truncate_chars(&message.into(), MAX_FAILURE_MESSAGE_CHARS),
        }
    }
}

impl fmt::Display for SubBerryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SubBerryError {}

pub type Result<T> = std::result::Result<T, SubBerryError>;

// ---------------------------------------------------------------------------
// Deterministic Hashing & Canonical JSON Helpers
// ---------------------------------------------------------------------------

/// Compute lowercase hex SHA-256 of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Produce a canonical JSON value with recursively sorted object keys so
/// digests are deterministic regardless of `serde_json` map ordering.
fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::with_capacity(map.len());
            for k in keys {
                sorted.insert(k.clone(), canonicalize_json(&map[k]));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

/// Serialize a JSON value canonically to bytes.
pub fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>> {
    let canonical = canonicalize_json(value);
    serde_json::to_vec(&canonical).map_err(|err| {
        SubBerryError::new(
            ErrorCode::JournalError,
            format!("failed to serialize canonical JSON: {err}"),
        )
    })
}

/// Compute the canonical SHA-256 content digest of a JSON value.
pub fn content_digest(value: &Value) -> String {
    let bytes = canonical_json_bytes(value)
        .expect("canonical JSON serialization of serde_json::Value must succeed");
    sha256_hex(&bytes)
}

/// Current wall-clock timestamp in Unix epoch milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        s.chars().take(max_chars).collect()
    }
}

// ---------------------------------------------------------------------------
// Monotonic Value Objects: Permissions, StateScope, Deadline, Budgets
// ---------------------------------------------------------------------------

/// Monotonic authority set. `explicit_denies` always overrides `bindings`,
/// and delegation can never widen parent authority.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    pub bindings: BTreeSet<String>,
    #[serde(default)]
    pub explicit_denies: BTreeSet<String>,
}

impl Permissions {
    pub fn new<I, J, S1, S2>(bindings: I, explicit_denies: J) -> Self
    where
        I: IntoIterator<Item = S1>,
        J: IntoIterator<Item = S2>,
        S1: Into<String>,
        S2: Into<String>,
    {
        Self {
            bindings: bindings.into_iter().map(Into::into).collect(),
            explicit_denies: explicit_denies.into_iter().map(Into::into).collect(),
        }
    }

    pub fn allow_only<I, S>(bindings: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::new(bindings, std::iter::empty::<String>())
    }

    /// Strictly subtract bindings and record them as explicit denies.
    pub fn without<I, S>(&self, denied: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut next = self.clone();
        for item in denied {
            let s = item.into();
            next.bindings.remove(&s);
            next.explicit_denies.insert(s);
        }
        next
    }

    /// Validate that `child` does not widen `self`. Explicit denies propagate
    /// monotonically downward.
    pub fn delegate(&self, child: &Permissions) -> Result<Permissions> {
        for binding in &child.bindings {
            if self.explicit_denies.contains(binding) {
                return Err(SubBerryError::new(
                    ErrorCode::PermissionDenied,
                    format!("binding '{binding}' is explicitly denied by parent"),
                ));
            }
            if !self.bindings.contains(binding) {
                return Err(SubBerryError::new(
                    ErrorCode::PermissionDenied,
                    format!("child attempts to widen authority with binding '{binding}'"),
                ));
            }
        }
        let mut explicit_denies = self.explicit_denies.clone();
        explicit_denies.extend(child.explicit_denies.iter().cloned());
        let bindings = child
            .bindings
            .iter()
            .filter(|b| !explicit_denies.contains(*b))
            .cloned()
            .collect();
        Ok(Permissions {
            bindings,
            explicit_denies,
        })
    }

    /// Check whether `binding_id` is authorized. Explicit deny always wins.
    pub fn check(&self, binding_id: &str) -> Result<()> {
        if self.explicit_denies.contains(binding_id) {
            return Err(SubBerryError::new(
                ErrorCode::PermissionDenied,
                format!("binding '{binding_id}' is explicitly denied"),
            ));
        }
        if !self.bindings.contains(binding_id) {
            return Err(SubBerryError::new(
                ErrorCode::PermissionDenied,
                format!("binding '{binding_id}' is not granted"),
            ));
        }
        Ok(())
    }

    pub fn is_allowed(&self, binding_id: &str) -> bool {
        self.check(binding_id).is_ok()
    }
}

/// Versioned state capability scope that can only narrow across descendants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateScope {
    pub namespace: String,
    pub read_only: bool,
}

impl Default for StateScope {
    fn default() -> Self {
        Self {
            namespace: "root".to_owned(),
            read_only: false,
        }
    }
}

impl StateScope {
    pub fn new(namespace: impl Into<String>, read_only: bool) -> Self {
        Self {
            namespace: namespace.into(),
            read_only,
        }
    }

    /// Narrow `self` with `child`. A child cannot widen the namespace prefix
    /// or flip `read_only` from `true` back to `false`.
    pub fn narrow(&self, child: &StateScope) -> Result<StateScope> {
        if self.read_only && !child.read_only {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!(
                    "cannot widen read_only state scope '{}' to writable '{}'",
                    self.namespace, child.namespace
                ),
            ));
        }
        let parent_ns = self.namespace.trim_end_matches('/');
        let child_ns = child.namespace.trim_end_matches('/');
        let within_prefix = child_ns == parent_ns
            || child_ns
                .strip_prefix(parent_ns)
                .is_some_and(|rest| rest.starts_with('/'));
        if !within_prefix {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!(
                    "child state scope '{child_ns}' escapes parent scope '{parent_ns}'"
                ),
            ));
        }
        Ok(StateScope {
            namespace: child_ns.to_owned(),
            read_only: self.read_only || child.read_only,
        })
    }
}

/// Absolute epoch-millisecond deadline clamped monotonically downward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Deadline {
    pub absolute_ms: i64,
}

impl Deadline {
    pub const fn new(absolute_ms: i64) -> Self {
        Self { absolute_ms }
    }

    /// Resolve relative timeout once at admission and clamp against parent.
    /// Returns `(effective_deadline, clamped_from_ms)`.
    pub fn clamp_child(
        &self,
        admitted_at_ms: i64,
        requested_deadline_ms: Option<i64>,
        timeout_ms: Option<i64>,
    ) -> Result<(Deadline, Option<i64>)> {
        if self.absolute_ms <= admitted_at_ms {
            return Err(SubBerryError::new(
                ErrorCode::DeadlineExceeded,
                format!(
                    "inherited deadline {} already expired at {admitted_at_ms}",
                    self.absolute_ms
                ),
            ));
        }

        let mut candidate = self.absolute_ms;
        let mut requested_raw: Option<i64> = None;

        if let Some(req) = requested_deadline_ms {
            if req <= admitted_at_ms {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidDeadline,
                    format!("requested deadline {req} must be > admitted_at {admitted_at_ms}"),
                ));
            }
            requested_raw = Some(req);
            candidate = candidate.min(req);
        }

        if let Some(timeout) = timeout_ms {
            if timeout <= 0 {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidDeadline,
                    format!("timeout_ms {timeout} must be positive"),
                ));
            }
            let by_timeout = admitted_at_ms.saturating_add(timeout);
            requested_raw = Some(requested_raw.map_or(by_timeout, |r| r.min(by_timeout)));
            candidate = candidate.min(by_timeout);
        }

        let effective = candidate.min(self.absolute_ms);
        if effective <= admitted_at_ms {
            return Err(SubBerryError::new(
                ErrorCode::DeadlineExceeded,
                format!("effective deadline {effective} already expired at {admitted_at_ms}"),
            ));
        }

        let clamped_from = requested_raw.filter(|raw| *raw > effective);
        Ok((Deadline::new(effective), clamped_from))
    }

    pub const fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.absolute_ms
    }
}

/// Hierarchical call-count budget node stored inside a [`Session`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub scope_id: String,
    pub parent_scope_id: Option<String>,
    pub limit: u64,
    pub used: u64,
    pub reserved: u64,
}

impl Budget {
    pub fn new(
        scope_id: impl Into<String>,
        parent_scope_id: Option<String>,
        limit: u64,
    ) -> Self {
        Self {
            scope_id: scope_id.into(),
            parent_scope_id,
            limit,
            used: 0,
            reserved: 0,
        }
    }

    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used.saturating_add(self.reserved))
    }

    pub fn check(&self, count: u64) -> Result<()> {
        if self
            .used
            .saturating_add(self.reserved)
            .saturating_add(count)
            > self.limit
        {
            return Err(SubBerryError::new(
                ErrorCode::CallBudgetExhausted,
                format!(
                    "budget scope '{}' exhausted (used={}, reserved={}, requested={count}, limit={})",
                    self.scope_id, self.used, self.reserved, self.limit
                ),
            ));
        }
        Ok(())
    }
}

/// Token usage report for a leaf call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl TokenUsage {
    pub const fn new(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
        }
    }

    pub const fn total(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Per-call token accounting node. Usage is recorded **only on leaf calls**
/// and rolls up once to ancestors to prevent double-counting.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenBudget {
    pub limit: Option<u64>,
    pub used_input: u64,
    pub used_output: u64,
    pub recorded_leaf: bool,
}

impl TokenBudget {
    pub const fn new(limit: Option<u64>) -> Self {
        Self {
            limit,
            used_input: 0,
            used_output: 0,
            recorded_leaf: false,
        }
    }

    pub const fn total_used(&self) -> u64 {
        self.used_input.saturating_add(self.used_output)
    }

    pub fn check_additional(&self, additional_tokens: u64) -> Result<()> {
        if let Some(limit) = self.limit
            && self.total_used().saturating_add(additional_tokens) > limit
        {
            return Err(SubBerryError::new(
                ErrorCode::TokenBudgetExhausted,
                format!(
                    "token budget exhausted (used={}, additional={additional_tokens}, limit={limit})",
                    self.total_used()
                ),
            ));
        }
        Ok(())
    }

    pub fn add_usage(&mut self, usage: TokenUsage) {
        self.used_input = self.used_input.saturating_add(usage.input_tokens);
        self.used_output = self.used_output.saturating_add(usage.output_tokens);
    }
}

// ---------------------------------------------------------------------------
// Immutable Input / Output Schema Validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonType {
    Null,
    Bool,
    Number,
    Integer,
    String,
    Array,
    Object,
}

impl JsonType {
    pub fn matches(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Null, Value::Null)
            | (Self::Bool, Value::Bool(_))
            | (Self::Number, Value::Number(_))
            | (Self::String, Value::String(_))
            | (Self::Array, Value::Array(_))
            | (Self::Object, Value::Object(_)) => true,
            (Self::Integer, Value::Number(n)) => n.is_i64() || n.is_u64(),
            _ => false,
        }
    }
}

/// Immutable input (or output) schema enforced at Gate Step 7 and on `Ok`
/// outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSchema {
    pub max_bytes: usize,
    #[serde(default)]
    pub required_fields: Vec<String>,
    #[serde(default)]
    pub field_types: BTreeMap<String, JsonType>,
    #[serde(default)]
    pub allow_null: bool,
    #[serde(default)]
    pub allow_any: bool,
}

impl Default for InputSchema {
    fn default() -> Self {
        Self::permissive()
    }
}

impl InputSchema {
    pub fn permissive() -> Self {
        Self {
            max_bytes: MAX_INLINE_BLOB_BYTES,
            required_fields: Vec::new(),
            field_types: BTreeMap::new(),
            allow_null: true,
            allow_any: true,
        }
    }

    pub fn object(
        max_bytes: usize,
        required_fields: impl IntoIterator<Item = impl Into<String>>,
        field_types: impl IntoIterator<Item = (impl Into<String>, JsonType)>,
    ) -> Self {
        Self {
            max_bytes,
            required_fields: required_fields.into_iter().map(Into::into).collect(),
            field_types: field_types
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect(),
            allow_null: false,
            allow_any: false,
        }
    }

    pub fn validate(&self, input: &Value) -> Result<()> {
        let encoded_len = canonical_json_bytes(input)?.len();
        if encoded_len > self.max_bytes {
            return Err(SubBerryError::new(
                ErrorCode::InvalidCallInput,
                format!(
                    "input size {encoded_len} bytes exceeds max_bytes {}",
                    self.max_bytes
                ),
            ));
        }

        if self.allow_any {
            return Ok(());
        }

        if input.is_null() {
            if self.allow_null {
                return Ok(());
            }
            return Err(SubBerryError::new(
                ErrorCode::InvalidCallInput,
                "input cannot be null",
            ));
        }

        let Some(obj) = input.as_object() else {
            return Err(SubBerryError::new(
                ErrorCode::InvalidCallInput,
                "input must be a JSON object",
            ));
        };

        for field in &self.required_fields {
            if !obj.contains_key(field) {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidCallInput,
                    format!("missing required input field '{field}'"),
                ));
            }
        }

        for (field, expected) in &self.field_types {
            if let Some(val) = obj.get(field)
                && !expected.matches(val)
            {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidCallInput,
                    format!("input field '{field}' does not match expected type {expected:?}"),
                ));
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Primitive: Port (Descriptor + Authority + Schema + Bounded Message Queue)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortKind {
    Tool,
    Model,
    Executor,
    IoStream,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortMessage {
    pub position: u64,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortReadResult {
    pub done: bool,
    pub position: Option<u64>,
    pub value: Option<Value>,
}

/// Tool, model, executor, or IO stream descriptor carrying monotonic
/// permissions, schema enforcement flags, the `proposals_only` barrier flag,
/// and an optional bounded monotonic message queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Port {
    pub id: String,
    pub kind: PortKind,
    pub description: String,
    pub permissions: Permissions,
    pub state_scope: StateScope,
    pub input_schema: InputSchema,
    pub output_schema: Option<InputSchema>,
    pub schema_validated: bool,
    pub proposals_only: bool,
    pub accepts_calls: bool,
    pub supports_lookup: bool,
    pub auto_release: bool,
    pub queue_capacity: usize,
    pub queue_closed: bool,
    pub next_position: u64,
    #[serde(default)]
    pub consumed_position: u64,
    pub queue: VecDeque<PortMessage>,
}

impl Port {
    pub fn new(
        id: impl Into<String>,
        kind: PortKind,
        description: impl Into<String>,
        proposals_only: bool,
    ) -> Self {
        let id = id.into();
        Self {
            permissions: Permissions::allow_only([id.clone()]),
            id,
            kind,
            description: description.into(),
            state_scope: StateScope::default(),
            input_schema: InputSchema::permissive(),
            output_schema: None,
            schema_validated: true,
            proposals_only,
            accepts_calls: true,
            supports_lookup: !proposals_only,
            auto_release: true,
            queue_capacity: DEFAULT_PORT_QUEUE_CAPACITY,
            queue_closed: false,
            next_position: 1,
            consumed_position: 0,
            queue: VecDeque::new(),
        }
    }

    pub fn with_permissions(mut self, permissions: Permissions) -> Self {
        self.permissions = permissions;
        self
    }

    pub fn with_state_scope(mut self, state_scope: StateScope) -> Self {
        self.state_scope = state_scope;
        self
    }

    pub fn with_input_schema(mut self, schema: InputSchema) -> Self {
        self.input_schema = schema;
        self.schema_validated = true;
        self
    }

    pub fn with_output_schema(mut self, schema: InputSchema) -> Self {
        self.output_schema = Some(schema);
        self
    }

    pub fn with_schema_validated(mut self, validated: bool) -> Self {
        self.schema_validated = validated;
        self
    }

    /// Compact already-consumed messages up to `self.consumed_position`.
    fn compact_consumed(&mut self) -> usize {
        let mut drained = 0usize;
        while let Some(front) = self.queue.front() {
            if front.position <= self.consumed_position {
                self.queue.pop_front();
                drained += 1;
            } else {
                break;
            }
        }
        drained
    }

    /// Acknowledge and drop consumed messages with `position <= up_to_position`
    /// in FIFO order, freeing bounded queue capacity without altering monotonic
    /// sequence numbers (`next_position`).
    pub fn drain_read(&mut self, up_to_position: u64) -> usize {
        self.consumed_position = self.consumed_position.max(up_to_position);
        self.compact_consumed()
    }

    /// Drain messages up to `after_position` and return the next unread message
    /// strictly after `after_position` (advancing queue space for streaming consumers).
    pub fn read_next(&mut self, after_position: u64) -> Option<PortReadResult> {
        self.drain_read(after_position);
        self.read_after(after_position)
    }

    /// Push a message onto the bounded queue. Publishing never terminates a call.
    pub fn write(&mut self, value: Value) -> Result<u64> {
        if self.queue_closed {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!("port '{}' queue is closed", self.id),
            ));
        }
        self.compact_consumed();
        if self.queue.len() >= self.queue_capacity {
            return Err(SubBerryError::new(
                ErrorCode::CapacityExceeded,
                format!(
                    "port '{}' queue capacity {} reached",
                    self.id, self.queue_capacity
                ),
            ));
        }
        let pos = self.next_position;
        self.next_position += 1;
        self.queue.push_back(PortMessage {
            position: pos,
            value,
        });
        Ok(pos)
    }

    /// Read the first message strictly after `after_position`. Yields
    /// `done: false` with `value: Some(Value::Null)` if JSON `null` was sent,
    /// and `done: true` only after close + drain.
    pub fn read_after(&self, after_position: u64) -> Option<PortReadResult> {
        if let Some(msg) = self.queue.iter().find(|m| m.position > after_position) {
            return Some(PortReadResult {
                done: false,
                position: Some(msg.position),
                value: Some(msg.value.clone()),
            });
        }
        if self.queue_closed {
            return Some(PortReadResult {
                done: true,
                position: None,
                value: None,
            });
        }
        None
    }

    pub fn close_queue(&mut self) {
        self.queue_closed = true;
    }
}

// ---------------------------------------------------------------------------
// Orthogonal Call State Machine: Phase vs Outcome vs Evidence
// ---------------------------------------------------------------------------

/// Execution lifecycle phase (orthogonal to [`Outcome`] and [`EvidenceRecord`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPhase {
    Admitted,
    Running,
    Settled,
}

/// Terminal or pending call result (immutable once non-`Pending`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Ok,
    Err,
    Unknown,
    Denied,
    Cancelled,
}

/// Reason a call was fenced for cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationReason {
    Cancelled,
    Deadline,
}

/// Resource release state for a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseState {
    Pending,
    Released,
    Failed,
}

/// Late reconciliation evidence attached *only* when `outcome == Outcome::Unknown`.
/// Never overwrites the original `Outcome::Unknown`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub source: String,
    pub observed_at_ms: i64,
    pub suggested_outcome: Outcome,
    pub detail: Value,
    pub digest: String,
    pub receipt_unavailable: bool,
}

impl EvidenceRecord {
    pub fn new(
        source: impl Into<String>,
        observed_at_ms: i64,
        suggested_outcome: Outcome,
        detail: Value,
    ) -> Self {
        let digest = content_digest(&detail);
        Self {
            source: source.into(),
            observed_at_ms,
            suggested_outcome,
            detail,
            digest,
            receipt_unavailable: false,
        }
    }

    pub fn receipt_unavailable(source: impl Into<String>, observed_at_ms: i64) -> Self {
        let detail = Value::String("receipt_unavailable".to_owned());
        let digest = content_digest(&detail);
        Self {
            source: source.into(),
            observed_at_ms,
            suggested_outcome: Outcome::Unknown,
            detail,
            digest,
            receipt_unavailable: true,
        }
    }
}

/// Derived public status computed from [`Call`] via [`call_status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    Admitted,
    Running,
    WaitingForInput,
    Ok,
    Err,
    Unknown,
    UnknownReconciled,
    Denied,
    Cancelled,
}

/// Derive the public status of a [`Call`] without collapsing orthogonal fields.
pub fn call_status(call: &Call) -> CallStatus {
    match call.outcome {
        Outcome::Ok => CallStatus::Ok,
        Outcome::Err => CallStatus::Err,
        Outcome::Denied => CallStatus::Denied,
        Outcome::Cancelled => CallStatus::Cancelled,
        Outcome::Unknown => {
            if call
                .evidence
                .iter()
                .any(|e| !e.receipt_unavailable && e.suggested_outcome != Outcome::Unknown)
            {
                CallStatus::UnknownReconciled
            } else {
                CallStatus::Unknown
            }
        }
        Outcome::Pending => {
            if call.waiting_for_input && call.cancellation.is_none() {
                CallStatus::WaitingForInput
            } else {
                match call.phase {
                    CallPhase::Admitted => CallStatus::Admitted,
                    CallPhase::Running => CallStatus::Running,
                    CallPhase::Settled => CallStatus::Unknown,
                }
            }
        }
    }
}

/// Single invocation of a [`Port`] with pinned authority, deadline, budget,
/// orthogonal state machine, and content-addressed input digest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub session_id: String,
    pub thread_id: String,
    pub parent_call_id: Option<String>,
    pub port_id: String,
    pub request_id: String,
    pub request_fingerprint: String,
    pub input_digest: String,
    pub input: Value,
    pub input_blob_ref: Option<String>,
    pub output: Option<Value>,
    pub failure_message: Option<String>,
    pub proposals_only: bool,
    pub permissions: Permissions,
    pub state_scope: StateScope,
    pub deadline: Deadline,
    pub budget_scope_id: String,
    pub budget_limit: u64,
    pub token_budget: TokenBudget,
    pub child_call_ids: Vec<String>,
    pub admitted_revision: u64,
    pub started_revision: Option<u64>,
    pub outcome_revision: Option<u64>,
    pub admitted_at_ms: i64,
    pub cancellation: Option<CancellationReason>,
    pub release: ReleaseState,
    pub waiting_for_input: bool,
    pub phase: CallPhase,
    pub outcome: Outcome,
    pub evidence: Vec<EvidenceRecord>,
    pub restored: bool,
}

impl Call {
    pub fn is_terminal(&self) -> bool {
        self.outcome != Outcome::Pending || self.phase == CallPhase::Settled
    }

    /// Uncertainty predicate matching `CONTRACT.md` §4.
    pub fn is_uncertain(&self) -> bool {
        if self.outcome == Outcome::Pending {
            return self.phase == CallPhase::Running && !self.proposals_only;
        }
        self.outcome == Outcome::Unknown
            && !self
                .evidence
                .iter()
                .any(|e| e.receipt_unavailable || e.suggested_outcome != Outcome::Unknown)
    }

    pub fn status(&self) -> CallStatus {
        call_status(self)
    }
}

/// Execution lane / addressable stream inside a [`Session`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub session_id: String,
    pub parent_thread_id: Option<String>,
    pub root_call_id: Option<String>,
    pub active: bool,
    pub accepting_calls: bool,
    pub permissions: Permissions,
    pub state_scope: StateScope,
    pub call_ids: Vec<String>,
    pub created_revision: u64,
}

/// Idempotency receipt returned on committed admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub request_id: String,
    pub fingerprint: String,
    pub revision: u64,
    pub call_id: String,
    pub input_digest: String,
}

/// Returned by Step 9 (`Session::confirm_dispatch`) once the pre-dispatch
/// re-fence check passes and (for `!proposals_only`) `CallPhase::Running` has
/// been durably journaled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchPermit {
    pub call_id: String,
    pub port_id: String,
    pub revision: u64,
    pub proposals_only: bool,
    pub deadline_ms: i64,
    pub dispatch_barrier_journaled: bool,
}

/// Request payload for the 9-step [`Session::admit`] pre-execution gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdmitRequest {
    pub request_id: String,
    pub thread_id: String,
    pub parent_call_id: Option<String>,
    pub port_id: String,
    pub input: Value,
    pub permissions: Option<Permissions>,
    pub state_scope: Option<StateScope>,
    pub requested_deadline_ms: Option<i64>,
    pub timeout_ms: Option<i64>,
    pub budget_limit: Option<u64>,
    pub token_limit: Option<u64>,
    pub admitted_at_ms: i64,
}

impl AdmitRequest {
    pub fn new(
        request_id: impl Into<String>,
        thread_id: impl Into<String>,
        port_id: impl Into<String>,
        input: Value,
        admitted_at_ms: i64,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            thread_id: thread_id.into(),
            parent_call_id: None,
            port_id: port_id.into(),
            input,
            permissions: None,
            state_scope: None,
            requested_deadline_ms: None,
            timeout_ms: None,
            budget_limit: None,
            token_limit: None,
            admitted_at_ms,
        }
    }

    pub fn with_parent(mut self, parent_call_id: impl Into<String>) -> Self {
        self.parent_call_id = Some(parent_call_id.into());
        self
    }

    pub fn with_permissions(mut self, permissions: Permissions) -> Self {
        self.permissions = Some(permissions);
        self
    }

    pub fn with_state_scope(mut self, scope: StateScope) -> Self {
        self.state_scope = Some(scope);
        self
    }

    pub fn with_deadline(mut self, deadline_ms: i64) -> Self {
        self.requested_deadline_ms = Some(deadline_ms);
        self
    }

    pub fn with_timeout(mut self, timeout_ms: i64) -> Self {
        self.timeout_ms = Some(timeout_ms);
        self
    }

    pub fn with_budget_limit(mut self, limit: u64) -> Self {
        self.budget_limit = Some(limit);
        self
    }

    pub fn with_token_limit(mut self, limit: u64) -> Self {
        self.token_limit = Some(limit);
        self
    }

    pub fn fingerprint(&self, input_digest: &str) -> String {
        let payload = serde_json::json!({
            "thread_id": self.thread_id,
            "parent_call_id": self.parent_call_id,
            "port_id": self.port_id,
            "input_digest": input_digest,
            "permissions": self.permissions,
            "state_scope": self.state_scope,
            "requested_deadline_ms": self.requested_deadline_ms,
            "timeout_ms": self.timeout_ms,
            "budget_limit": self.budget_limit,
            "token_limit": self.token_limit,
        });
        content_digest(&payload)
    }
}

/// Summary produced by [`Session::recover_after_crash`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub generation: u64,
    pub marked_unknown: Vec<String>,
    pub reset_proposals: Vec<String>,
    pub cancelled_orphans: Vec<String>,
    pub unconfirmed_releases: Vec<String>,
}

// ---------------------------------------------------------------------------
// Primitive: Append-Only Immutable Event History + JSONL Replay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    SessionCreated {
        revision: u64,
        session_id: String,
        custody_id: String,
        generation: u64,
        root_permissions: Permissions,
        root_state_scope: StateScope,
        root_deadline_ms: i64,
        call_capacity: usize,
        root_budget_limit: u64,
        linkage_digest: String,
        timestamp_ms: i64,
    },
    PortRegistered {
        revision: u64,
        session_id: String,
        port: Port,
        timestamp_ms: i64,
    },
    PortStateChanged {
        revision: u64,
        session_id: String,
        port_id: String,
        accepts_calls: bool,
        queue_closed: bool,
        timestamp_ms: i64,
    },
    ThreadOpened {
        revision: u64,
        session_id: String,
        thread: Thread,
        timestamp_ms: i64,
    },
    ThreadStateChanged {
        revision: u64,
        session_id: String,
        thread_id: String,
        active: bool,
        accepting_calls: bool,
        timestamp_ms: i64,
    },
    CallAdmitted {
        revision: u64,
        receipt: Receipt,
        thread_id: String,
        parent_call_id: Option<String>,
        port_id: String,
        proposals_only: bool,
        input: Value,
        input_blob_ref: Option<String>,
        permissions: Permissions,
        state_scope: StateScope,
        deadline_ms: i64,
        clamped_from_ms: Option<i64>,
        budget_scope_id: String,
        parent_budget_scope_id: String,
        budget_limit: u64,
        token_limit: Option<u64>,
        timestamp_ms: i64,
    },
    CallStarted {
        revision: u64,
        call_id: String,
        dispatch_barrier: bool,
        timestamp_ms: i64,
    },
    CallWaitingChanged {
        revision: u64,
        call_id: String,
        waiting_for_input: bool,
        timestamp_ms: i64,
    },
    CallCancelled {
        revision: u64,
        call_id: String,
        reason: CancellationReason,
        timestamp_ms: i64,
    },
    CallSettled {
        revision: u64,
        call_id: String,
        outcome: Outcome,
        output: Option<Value>,
        failure_message: Option<String>,
        release: ReleaseState,
        timestamp_ms: i64,
    },
    CallEvidence {
        revision: u64,
        call_id: String,
        record: EvidenceRecord,
        timestamp_ms: i64,
    },
    TokensRecorded {
        revision: u64,
        call_id: String,
        usage: TokenUsage,
        rolled_up_ancestors: Vec<String>,
        timestamp_ms: i64,
    },
    SessionRecovered {
        revision: u64,
        session_id: String,
        new_generation: u64,
        marked_unknown: Vec<String>,
        reset_proposals: Vec<String>,
        cancelled_orphans: Vec<String>,
        unconfirmed_releases: Vec<String>,
        timestamp_ms: i64,
    },
}

impl Event {
    pub const fn revision(&self) -> u64 {
        match self {
            Self::SessionCreated { revision, .. }
            | Self::PortRegistered { revision, .. }
            | Self::PortStateChanged { revision, .. }
            | Self::ThreadOpened { revision, .. }
            | Self::ThreadStateChanged { revision, .. }
            | Self::CallAdmitted { revision, .. }
            | Self::CallStarted { revision, .. }
            | Self::CallWaitingChanged { revision, .. }
            | Self::CallCancelled { revision, .. }
            | Self::CallSettled { revision, .. }
            | Self::CallEvidence { revision, .. }
            | Self::TokensRecorded { revision, .. }
            | Self::SessionRecovered { revision, .. } => *revision,
        }
    }
}

/// Serialize an immutable event log into canonical JSONL (one event per line).
pub fn events_to_jsonl(events: &[Event]) -> Result<String> {
    let mut out = String::new();
    for event in events {
        let line = serde_json::to_string(event).map_err(|e| {
            SubBerryError::new(
                ErrorCode::JournalError,
                format!("failed to serialize event rev {}: {e}", event.revision()),
            )
        })?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// Parse a JSONL event log back into typed [`Event`] records.
pub fn events_from_jsonl(jsonl: &str) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for (idx, raw) in jsonl.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(line).map_err(|e| {
            SubBerryError::new(
                ErrorCode::JournalError,
                format!("failed to parse JSONL line {}: {e}", idx + 1),
            )
        })?;
        events.push(event);
    }
    Ok(events)
}

/// Deterministically replay an append-only event log into a [`Session`],
/// verifying strictly monotonic revisions (`1, 2, 3, ...`) and all state
/// machine invariants.
pub fn replay_events(events: &[Event]) -> Result<Session> {
    let Some(first) = events.first() else {
        return Err(SubBerryError::new(
            ErrorCode::JournalError,
            "cannot replay empty event log",
        ));
    };

    let mut session = match first {
        Event::SessionCreated {
            revision,
            session_id,
            custody_id,
            generation,
            root_permissions,
            root_state_scope,
            root_deadline_ms,
            call_capacity,
            root_budget_limit,
            linkage_digest,
            timestamp_ms,
        } => {
            if *revision != 1 {
                return Err(SubBerryError::new(
                    ErrorCode::JournalError,
                    format!("expected initial revision 1, got {revision}"),
                ));
            }
            let mut budgets = BTreeMap::new();
            budgets.insert(
                "root".to_owned(),
                Budget::new("root", None, *root_budget_limit),
            );
            Session {
                id: session_id.clone(),
                custody_id: custody_id.clone(),
                generation: *generation,
                revision: 1,
                active: true,
                accepting_calls: true,
                call_capacity: *call_capacity,
                root_permissions: root_permissions.clone(),
                root_state_scope: root_state_scope.clone(),
                root_deadline: Deadline::new(*root_deadline_ms),
                linkage_digest: linkage_digest.clone(),
                ports: BTreeMap::new(),
                threads: BTreeMap::new(),
                calls: BTreeMap::new(),
                budgets,
                receipts: BTreeMap::new(),
                blobs: BTreeMap::new(),
                events: vec![first.clone()],
                next_call_seq: 1,
                next_thread_seq: 1,
                next_budget_seq: 1,
                waiting_since_ms: Some(*timestamp_ms),
            }
        }
        other => {
            return Err(SubBerryError::new(
                ErrorCode::JournalError,
                format!("first event must be session_created, got rev {}", other.revision()),
            ));
        }
    };

    for event in &events[1..] {
        let expected_rev = session.revision + 1;
        if event.revision() != expected_rev {
            return Err(SubBerryError::new(
                ErrorCode::JournalError,
                format!(
                    "non-monotonic event revision: expected {expected_rev}, got {}",
                    event.revision()
                ),
            ));
        }
        session.apply_event_for_replay(event)?;
        session.revision = expected_rev;
        session.events.push(event.clone());
    }

    Ok(session)
}

// ---------------------------------------------------------------------------
// Primitive: Session
// ---------------------------------------------------------------------------

/// One durable run of an agent graph owning journal revision, custody ID,
/// root authority, deadlines, hierarchical budgets, ports, threads, and calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub custody_id: String,
    pub generation: u64,
    pub revision: u64,
    pub active: bool,
    pub accepting_calls: bool,
    pub call_capacity: usize,
    pub root_permissions: Permissions,
    pub root_state_scope: StateScope,
    pub root_deadline: Deadline,
    pub linkage_digest: String,
    pub ports: BTreeMap<String, Port>,
    pub threads: BTreeMap<String, Thread>,
    pub calls: BTreeMap<String, Call>,
    pub budgets: BTreeMap<String, Budget>,
    pub receipts: BTreeMap<String, Receipt>,
    pub blobs: BTreeMap<String, String>,
    pub events: Vec<Event>,
    next_call_seq: u64,
    next_thread_seq: u64,
    next_budget_seq: u64,
    pub waiting_since_ms: Option<i64>,
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        custody_id: impl Into<String>,
        root_permissions: Permissions,
        root_deadline_ms: i64,
        call_capacity: usize,
        root_budget_limit: u64,
        created_at_ms: i64,
    ) -> Self {
        let id = id.into();
        let custody_id = custody_id.into();
        let root_state_scope = StateScope::default();
        let linkage_digest = sha256_hex(b"{}");
        let mut budgets = BTreeMap::new();
        budgets.insert(
            "root".to_owned(),
            Budget::new("root", None, root_budget_limit),
        );
        let init_event = Event::SessionCreated {
            revision: 1,
            session_id: id.clone(),
            custody_id: custody_id.clone(),
            generation: 1,
            root_permissions: root_permissions.clone(),
            root_state_scope: root_state_scope.clone(),
            root_deadline_ms,
            call_capacity,
            root_budget_limit,
            linkage_digest: linkage_digest.clone(),
            timestamp_ms: created_at_ms,
        };
        Self {
            id,
            custody_id,
            generation: 1,
            revision: 1,
            active: true,
            accepting_calls: true,
            call_capacity,
            root_permissions,
            root_state_scope,
            root_deadline: Deadline::new(root_deadline_ms),
            linkage_digest,
            ports: BTreeMap::new(),
            threads: BTreeMap::new(),
            calls: BTreeMap::new(),
            budgets,
            receipts: BTreeMap::new(),
            blobs: BTreeMap::new(),
            events: vec![init_event],
            next_call_seq: 1,
            next_thread_seq: 1,
            next_budget_seq: 1,
            waiting_since_ms: Some(created_at_ms),
        }
    }

    pub fn unfinished_call_count(&self) -> usize {
        self.calls.values().filter(|c| !c.is_terminal()).count()
    }

    pub fn register_port(&mut self, port: Port, now_ms: i64) -> Result<()> {
        if self.ports.contains_key(&port.id) {
            return Err(SubBerryError::new(
                ErrorCode::LinkageError,
                format!("duplicate port id '{}'", port.id),
            ));
        }
        let rev = self.revision + 1;
        self.events.push(Event::PortRegistered {
            revision: rev,
            session_id: self.id.clone(),
            port: port.clone(),
            timestamp_ms: now_ms,
        });
        self.ports.insert(port.id.clone(), port);
        self.revision = rev;
        self.recompute_linkage_digest();
        Ok(())
    }

    pub fn set_port_state(
        &mut self,
        port_id: &str,
        accepts_calls: bool,
        queue_closed: bool,
        now_ms: i64,
    ) -> Result<()> {
        let port = self.ports.get_mut(port_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("unknown port '{port_id}'"),
            )
        })?;
        port.accepts_calls = accepts_calls;
        if queue_closed {
            port.close_queue();
        }
        let rev = self.revision + 1;
        self.events.push(Event::PortStateChanged {
            revision: rev,
            session_id: self.id.clone(),
            port_id: port_id.to_owned(),
            accepts_calls,
            queue_closed: port.queue_closed,
            timestamp_ms: now_ms,
        });
        self.revision = rev;
        Ok(())
    }

    pub fn open_thread(
        &mut self,
        thread_id: impl Into<String>,
        parent_thread_id: Option<String>,
        permissions: Option<Permissions>,
        state_scope: Option<StateScope>,
        now_ms: i64,
    ) -> Result<String> {
        let tid = thread_id.into();
        if self.threads.contains_key(&tid) {
            return Err(SubBerryError::new(
                ErrorCode::LinkageError,
                format!("duplicate thread id '{tid}'"),
            ));
        }
        let (parent_perms, parent_scope) = if let Some(ref ptid) = parent_thread_id {
            let parent = self.threads.get(ptid).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("parent thread '{ptid}' not found"),
                )
            })?;
            (&parent.permissions, &parent.state_scope)
        } else {
            (&self.root_permissions, &self.root_state_scope)
        };
        let eff_perms = match permissions {
            Some(req) => parent_perms.delegate(&req)?,
            None => parent_perms.clone(),
        };
        let eff_scope = match state_scope {
            Some(req) => parent_scope.narrow(&req)?,
            None => parent_scope.clone(),
        };
        let rev = self.revision + 1;
        let thread = Thread {
            id: tid.clone(),
            session_id: self.id.clone(),
            parent_thread_id,
            root_call_id: None,
            active: true,
            accepting_calls: true,
            permissions: eff_perms,
            state_scope: eff_scope,
            call_ids: Vec::new(),
            created_revision: rev,
        };
        self.events.push(Event::ThreadOpened {
            revision: rev,
            session_id: self.id.clone(),
            thread: thread.clone(),
            timestamp_ms: now_ms,
        });
        self.threads.insert(tid.clone(), thread);
        self.next_thread_seq += 1;
        self.revision = rev;
        Ok(tid)
    }

    pub fn set_thread_state(
        &mut self,
        thread_id: &str,
        active: bool,
        accepting_calls: bool,
        now_ms: i64,
    ) -> Result<()> {
        let thread = self.threads.get_mut(thread_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("unknown thread '{thread_id}'"),
            )
        })?;
        thread.active = active;
        thread.accepting_calls = accepting_calls;
        let rev = self.revision + 1;
        self.events.push(Event::ThreadStateChanged {
            revision: rev,
            session_id: self.id.clone(),
            thread_id: thread_id.to_owned(),
            active,
            accepting_calls,
            timestamp_ms: now_ms,
        });
        self.revision = rev;
        Ok(())
    }

    /// **9-Step Pre-Execution Gate (Steps 1–8; Step 9 is [`Self::confirm_dispatch`]).**
    ///
    /// A rejected proposal allocates no Call ID, bumps no revision, and
    /// consumes no budget. Duplicate `request_id` with identical fingerprint
    /// returns the original [`Receipt`] idempotently; differing fingerprint
    /// returns [`ErrorCode::RequestConflict`].
    pub fn admit(&mut self, req: &AdmitRequest) -> Result<Receipt> {
        let canonical_bytes = canonical_json_bytes(&req.input)?;
        let input_digest = sha256_hex(&canonical_bytes);
        let fingerprint = req.fingerprint(&input_digest);

        // Idempotent admission receipt lookup.
        if let Some(existing) = self.receipts.get(&req.request_id) {
            if existing.fingerprint == fingerprint {
                return Ok(existing.clone());
            }
            return Err(SubBerryError::new(
                ErrorCode::RequestConflict,
                format!(
                    "request_id '{}' reused with conflicting fingerprint",
                    req.request_id
                ),
            ));
        }

        // Step 1: Admission / queue capacity check.
        if !self.active || !self.accepting_calls {
            return Err(SubBerryError::new(
                ErrorCode::SessionInactive,
                format!("session '{}' is not accepting calls", self.id),
            ));
        }
        if self.unfinished_call_count() >= self.call_capacity {
            return Err(SubBerryError::new(
                ErrorCode::CapacityExceeded,
                format!(
                    "session '{}' unfinished call capacity {} reached",
                    self.id, self.call_capacity
                ),
            ));
        }

        // Step 2: Session / thread / parent / port linkage check.
        let thread = self.threads.get(&req.thread_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("thread '{}' not found in session '{}'", req.thread_id, self.id),
            )
        })?;
        if thread.session_id != self.id {
            return Err(SubBerryError::new(
                ErrorCode::LinkageError,
                format!("thread '{}' does not belong to session '{}'", req.thread_id, self.id),
            ));
        }

        let parent_call = if let Some(ref pid) = req.parent_call_id {
            let parent = self.calls.get(pid).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("parent call '{pid}' not found in session '{}'", self.id),
                )
            })?;
            if parent.session_id != self.id || parent.thread_id != req.thread_id {
                return Err(SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!(
                        "parent call '{pid}' linkage mismatch (expected thread '{}')",
                        req.thread_id
                    ),
                ));
            }
            if parent.is_terminal() || parent.cancellation.is_some() {
                return Err(SubBerryError::new(
                    ErrorCode::CallCancelled,
                    format!("parent call '{pid}' is no longer open"),
                ));
            }
            Some(parent)
        } else {
            None
        };

        let port = self.ports.get(&req.port_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("port '{}' not registered in session '{}'", req.port_id, self.id),
            )
        })?;

        // Step 3: Monotonic permission check (child cannot widen; explicit deny wins).
        let base_perms = match parent_call {
            Some(p) => &p.permissions,
            None => &thread.permissions,
        };
        let mut effective_perms = match &req.permissions {
            Some(requested) => base_perms.delegate(requested)?,
            None => base_perms.clone(),
        };
        // Propagate port explicit denies monotonically.
        if !port.permissions.explicit_denies.is_empty() {
            effective_perms = effective_perms.without(port.permissions.explicit_denies.iter().cloned());
        }
        // Explicitly denied or ungranted target port fails immediately.
        effective_perms.check(&port.id)?;
        if port.permissions.explicit_denies.contains(&port.id) {
            return Err(SubBerryError::new(
                ErrorCode::PermissionDenied,
                format!("port '{}' explicitly denies invocation", port.id),
            ));
        }

        // Step 4: State narrowing check (thread & port active/accepting; read_only monotonic).
        if !thread.active || !thread.accepting_calls {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!("thread '{}' is not active/accepting calls", thread.id),
            ));
        }
        if !port.accepts_calls {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!("port '{}' is not accepting calls", port.id),
            ));
        }
        let base_scope = match parent_call {
            Some(p) => &p.state_scope,
            None => &thread.state_scope,
        };
        let requested_narrowed = match &req.state_scope {
            Some(requested) => base_scope.narrow(requested)?,
            None => base_scope.clone(),
        };
        let effective_scope = requested_narrowed.narrow(&port.state_scope)?;

        // Step 5: Absolute deadline clamping (child deadline <= parent deadline).
        let inherited_deadline = match parent_call {
            Some(p) => p.deadline,
            None => self.root_deadline,
        };
        let (effective_deadline, clamped_from_ms) = inherited_deadline.clamp_child(
            req.admitted_at_ms,
            req.requested_deadline_ms,
            req.timeout_ms,
        )?;

        // Step 6: Hierarchical Budget & TokenBudget check (read-only; consumed AFTER commit).
        let parent_budget_scope_id = match parent_call {
            Some(p) => p.budget_scope_id.clone(),
            None => "root".to_owned(),
        };
        let parent_budget = self.budgets.get(&parent_budget_scope_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::CallBudgetExhausted,
                format!("budget scope '{parent_budget_scope_id}' missing"),
            )
        })?;
        let child_budget_limit = req.budget_limit.unwrap_or(parent_budget.limit);
        if child_budget_limit > parent_budget.limit {
            return Err(SubBerryError::new(
                ErrorCode::CallBudgetExhausted,
                format!(
                    "child budget limit {child_budget_limit} exceeds parent limit {}",
                    parent_budget.limit
                ),
            ));
        }
        self.check_budget_chain(&parent_budget_scope_id, 1)?;

        // Check token budget monotonicity & exhaustion along ancestor call chain.
        let child_token_limit = if let Some(parent) = parent_call {
            match (parent.token_budget.limit, req.token_limit) {
                (Some(p_lim), Some(c_lim)) if c_lim > p_lim => {
                    return Err(SubBerryError::new(
                        ErrorCode::TokenBudgetExhausted,
                        format!("child token limit {c_lim} exceeds parent limit {p_lim}"),
                    ));
                }
                (Some(p_lim), None) => Some(p_lim),
                (_, c) => c,
            }
        } else {
            req.token_limit
        };
        self.check_ancestor_token_budgets(req.parent_call_id.as_deref(), 0)?;

        // Step 7: Immutable input schema validation & content-addressed blob check.
        if port.schema_validated {
            port.input_schema.validate(&req.input)?;
        } else if canonical_bytes.len() > port.input_schema.max_bytes {
            return Err(SubBerryError::new(
                ErrorCode::InvalidCallInput,
                format!(
                    "input size {} exceeds max_bytes {}",
                    canonical_bytes.len(),
                    port.input_schema.max_bytes
                ),
            ));
        }

        let input_blob_ref = if canonical_bytes.len() > MAX_INLINE_BLOB_BYTES {
            let ref_id = input_digest.clone();
            Some(ref_id)
        } else {
            None
        };

        // Step 8: Atomic journal commit BEFORE returning Call ID or consuming budget.
        let call_id = format!("{}-c{:06}", self.id, self.next_call_seq);
        let budget_scope_id = format!("b{:06}", self.next_budget_seq);
        let rev = self.revision + 1;
        let proposals_only = port.proposals_only;
        let receipt = Receipt {
            request_id: req.request_id.clone(),
            fingerprint: fingerprint.clone(),
            revision: rev,
            call_id: call_id.clone(),
            input_digest: input_digest.clone(),
        };

        let stored_input = if input_blob_ref.is_some() {
            Value::String(format!("blob:{input_digest}"))
        } else {
            req.input.clone()
        };

        let event = Event::CallAdmitted {
            revision: rev,
            receipt: receipt.clone(),
            thread_id: req.thread_id.clone(),
            parent_call_id: req.parent_call_id.clone(),
            port_id: req.port_id.clone(),
            proposals_only,
            input: stored_input.clone(),
            input_blob_ref: input_blob_ref.clone(),
            permissions: effective_perms.clone(),
            state_scope: effective_scope.clone(),
            deadline_ms: effective_deadline.absolute_ms,
            clamped_from_ms,
            budget_scope_id: budget_scope_id.clone(),
            parent_budget_scope_id: parent_budget_scope_id.clone(),
            budget_limit: child_budget_limit,
            token_limit: child_token_limit,
            timestamp_ms: req.admitted_at_ms,
        };

        let call = Call {
            id: call_id.clone(),
            session_id: self.id.clone(),
            thread_id: req.thread_id.clone(),
            parent_call_id: req.parent_call_id.clone(),
            port_id: req.port_id.clone(),
            request_id: req.request_id.clone(),
            request_fingerprint: fingerprint,
            input_digest,
            input: stored_input,
            input_blob_ref: input_blob_ref.clone(),
            output: None,
            failure_message: None,
            proposals_only,
            permissions: effective_perms,
            state_scope: effective_scope,
            deadline: effective_deadline,
            budget_scope_id: budget_scope_id.clone(),
            budget_limit: child_budget_limit,
            token_budget: TokenBudget::new(child_token_limit),
            child_call_ids: Vec::new(),
            admitted_revision: rev,
            started_revision: None,
            outcome_revision: None,
            admitted_at_ms: req.admitted_at_ms,
            cancellation: None,
            release: ReleaseState::Pending,
            waiting_for_input: false,
            phase: CallPhase::Admitted,
            outcome: Outcome::Pending,
            evidence: Vec::new(),
            restored: false,
        };

        // Commit state atomically.
        if let Some(blob_key) = input_blob_ref {
            self.blobs.insert(
                blob_key,
                String::from_utf8_lossy(&canonical_bytes).into_owned(),
            );
        }
        self.events.push(event);
        self.receipts.insert(req.request_id.clone(), receipt.clone());
        self.budgets.insert(
            budget_scope_id.clone(),
            Budget::new(
                budget_scope_id,
                Some(parent_budget_scope_id.clone()),
                child_budget_limit,
            ),
        );
        self.calls.insert(call_id.clone(), call);
        if let Some(thread) = self.threads.get_mut(&req.thread_id) {
            if thread.root_call_id.is_none() && req.parent_call_id.is_none() {
                thread.root_call_id = Some(call_id.clone());
            }
            thread.call_ids.push(call_id.clone());
        }
        if let Some(ref pid) = req.parent_call_id
            && let Some(parent) = self.calls.get_mut(pid)
        {
            parent.child_call_ids.push(call_id);
        }
        self.revision = rev;
        self.next_call_seq += 1;
        self.next_budget_seq += 1;
        self.waiting_since_ms = None;

        // Post-commit budget consumption (never mutated on rejected proposals).
        self.consume_budget_chain(&parent_budget_scope_id, 1);

        Ok(receipt)
    }

    /// **Step 9: Pre-dispatch re-fence check.**
    ///
    /// Re-verifies deadline, cancellation, active session/thread/port,
    /// permissions, and budget before transitioning to [`CallPhase::Running`].
    /// For `!proposals_only`, `CallPhase::Running` is durably journaled
    /// **before** returning the [`DispatchPermit`].
    pub fn confirm_dispatch(&mut self, call_id: &str, now_ms: i64) -> Result<DispatchPermit> {
        let (thread_id, port_id, deadline, perms, budget_scope_id, proposals_only, parent_call_id) = {
            let call = self.calls.get(call_id).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("call '{call_id}' not found"),
                )
            })?;
            if call.is_terminal() {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidTransition,
                    format!("call '{call_id}' is already settled ({:?})", call.outcome),
                ));
            }
            if call.phase == CallPhase::Running {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidTransition,
                    format!("call '{call_id}' is already running"),
                ));
            }
            if let Some(reason) = call.cancellation {
                return Err(SubBerryError::new(
                    ErrorCode::CallCancelled,
                    format!("call '{call_id}' was fenced ({reason:?}) before dispatch"),
                ));
            }
            (
                call.thread_id.clone(),
                call.port_id.clone(),
                call.deadline,
                call.permissions.clone(),
                call.budget_scope_id.clone(),
                call.proposals_only,
                call.parent_call_id.clone(),
            )
        };

        if deadline.is_expired(now_ms) {
            self.cancel_call(call_id, CancellationReason::Deadline, now_ms)?;
            return Err(SubBerryError::new(
                ErrorCode::DeadlineExceeded,
                format!(
                    "call '{call_id}' deadline {} expired at {now_ms} before dispatch",
                    deadline.absolute_ms
                ),
            ));
        }
        if let Some(ref pid) = parent_call_id {
            let parent = self.calls.get(pid).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("parent call '{pid}' missing before dispatch"),
                )
            })?;
            if parent.is_terminal() || parent.cancellation.is_some() {
                return Err(SubBerryError::new(
                    ErrorCode::CallCancelled,
                    format!("parent call '{pid}' is no longer open before dispatch"),
                ));
            }
        }
        if !self.active || !self.accepting_calls {
            return Err(SubBerryError::new(
                ErrorCode::SessionInactive,
                format!("session '{}' became inactive before dispatch", self.id),
            ));
        }
        let thread = self.threads.get(&thread_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("thread '{thread_id}' missing before dispatch"),
            )
        })?;
        if !thread.active || !thread.accepting_calls {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!("thread '{thread_id}' closed before dispatch"),
            ));
        }
        let port = self.ports.get(&port_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("port '{port_id}' missing before dispatch"),
            )
        })?;
        if !port.accepts_calls {
            return Err(SubBerryError::new(
                ErrorCode::StateNarrowed,
                format!("port '{port_id}' stopped accepting calls before dispatch"),
            ));
        }
        if port.permissions.explicit_denies.contains(&port.id) {
            return Err(SubBerryError::new(
                ErrorCode::PermissionDenied,
                format!("port '{}' explicitly denies invocation before dispatch", port.id),
            ));
        }
        for denied in &port.permissions.explicit_denies {
            if perms.bindings.contains(denied) {
                return Err(SubBerryError::new(
                    ErrorCode::PermissionDenied,
                    format!(
                        "call '{call_id}' binding '{denied}' is explicitly denied by port '{}' before dispatch",
                        port.id
                    ),
                ));
            }
        }
        perms.check(&port_id)?;
        // Verify budget chain has not been violated since admission (count=0).
        self.check_budget_chain(&budget_scope_id, 0)?;
        self.check_ancestor_token_budgets(parent_call_id.as_deref(), 0)?;

        // Persist `CallPhase::Running` BEFORE any dispatch (mandatory barrier for !proposals_only).
        let rev = self.revision + 1;
        let barrier = !proposals_only;
        self.events.push(Event::CallStarted {
            revision: rev,
            call_id: call_id.to_owned(),
            dispatch_barrier: barrier,
            timestamp_ms: now_ms,
        });
        if let Some(call) = self.calls.get_mut(call_id) {
            call.phase = CallPhase::Running;
            call.started_revision = Some(rev);
        }
        self.revision = rev;

        Ok(DispatchPermit {
            call_id: call_id.to_owned(),
            port_id,
            revision: rev,
            proposals_only,
            deadline_ms: deadline.absolute_ms,
            dispatch_barrier_journaled: barrier,
        })
    }

    /// Fence a non-terminal call as cancelled or deadline-exceeded.
    ///
    /// Idempotent if the call is already cancelled. Clears `waiting_for_input`,
    /// refunds held call-budget credit when cancelled prior to dispatch
    /// (`CallPhase::Admitted`), and cascades cancellation to non-terminal,
    /// uncancelled descendant calls.
    pub fn cancel_call(
        &mut self,
        call_id: &str,
        reason: CancellationReason,
        now_ms: i64,
    ) -> Result<()> {
        {
            let call = self.calls.get(call_id).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("call '{call_id}' not found"),
                )
            })?;
            if call.is_terminal() {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidTransition,
                    format!("cannot cancel settled call '{call_id}'"),
                ));
            }
            if call.cancellation.is_some() {
                return Ok(());
            }
        }

        let mut pending = VecDeque::new();
        pending.push_back(call_id.to_owned());

        while let Some(cid) = pending.pop_front() {
            let (should_refund, budget_scope_id, children) = {
                let Some(c) = self.calls.get_mut(&cid) else {
                    continue;
                };
                if c.is_terminal() || c.cancellation.is_some() {
                    continue;
                }
                let refund = c.phase == CallPhase::Admitted;
                c.cancellation = Some(reason);
                c.waiting_for_input = false;
                (refund, c.budget_scope_id.clone(), c.child_call_ids.clone())
            };

            let rev = self.revision + 1;
            self.events.push(Event::CallCancelled {
                revision: rev,
                call_id: cid,
                reason,
                timestamp_ms: now_ms,
            });
            self.revision = rev;

            if should_refund {
                if let Some(parent_scope) = self
                    .budgets
                    .get(&budget_scope_id)
                    .and_then(|b| b.parent_scope_id.clone())
                {
                    self.refund_budget_chain(&parent_scope, 1);
                }
            }

            for child_id in children {
                pending.push_back(child_id);
            }
        }
        Ok(())
    }

    /// Update `waiting_for_input` flag for a non-terminal call.
    pub fn set_call_waiting(
        &mut self,
        call_id: &str,
        waiting_for_input: bool,
        now_ms: i64,
    ) -> Result<()> {
        let call = self.calls.get(call_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("call '{call_id}' not found"),
            )
        })?;
        if call.is_terminal() {
            return Err(SubBerryError::new(
                ErrorCode::InvalidTransition,
                format!("cannot change waiting state on settled call '{call_id}'"),
            ));
        }
        let rev = self.revision + 1;
        self.events.push(Event::CallWaitingChanged {
            revision: rev,
            call_id: call_id.to_owned(),
            waiting_for_input,
            timestamp_ms: now_ms,
        });
        if let Some(c) = self.calls.get_mut(call_id) {
            c.waiting_for_input = waiting_for_input;
        }
        self.revision = rev;
        Ok(())
    }

    /// Settle a call with an immutable [`Outcome`].
    ///
    /// Enforces:
    /// - First accepted non-`Pending` outcome is permanent.
    /// - `!proposals_only` calls with `Outcome::Ok` or `Outcome::Err` MUST have
    ///   passed the pre-dispatch `CallPhase::Running` barrier first.
    /// - `Outcome::Ok` validates against the port's pinned `output_schema` when present.
    pub fn settle_call(
        &mut self,
        call_id: &str,
        outcome: Outcome,
        output: Option<Value>,
        failure_message: Option<String>,
        now_ms: i64,
    ) -> Result<()> {
        if outcome == Outcome::Pending {
            return Err(SubBerryError::new(
                ErrorCode::InvalidTransition,
                "cannot settle call to Outcome::Pending",
            ));
        }
        let (proposals_only, phase, port_id, has_children) = {
            let call = self.calls.get(call_id).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("call '{call_id}' not found"),
                )
            })?;
            if call.is_terminal() {
                return Err(SubBerryError::new(
                    ErrorCode::InvalidTransition,
                    format!("call '{call_id}' outcome {:?} is immutable", call.outcome),
                ));
            }
            (
                call.proposals_only,
                call.phase,
                call.port_id.clone(),
                !call.child_call_ids.is_empty(),
            )
        };

        if !proposals_only
            && matches!(outcome, Outcome::Ok | Outcome::Err)
            && phase != CallPhase::Running
        {
            return Err(SubBerryError::new(
                ErrorCode::InvalidTransition,
                format!(
                    "effectful call '{call_id}' cannot settle as {outcome:?} without CallPhase::Running barrier"
                ),
            ));
        }

        let port = self.ports.get(&port_id);
        if outcome == Outcome::Ok
            && let Some(p) = port
            && p.schema_validated
            && let Some(ref out_schema) = p.output_schema
        {
            let val = output.as_ref().unwrap_or(&Value::Null);
            out_schema.validate(val).map_err(|e| {
                SubBerryError::new(
                    ErrorCode::SchemaMismatch,
                    format!("output schema mismatch on port '{port_id}': {}", e.message),
                )
            })?;
        }

        let auto_release = port.is_some_and(|p| p.auto_release);
        let release = if auto_release && !has_children && outcome != Outcome::Unknown {
            ReleaseState::Released
        } else {
            ReleaseState::Pending
        };
        let sanitized_msg = failure_message.map(|m| truncate_chars(&m, MAX_FAILURE_MESSAGE_CHARS));

        let rev = self.revision + 1;
        self.events.push(Event::CallSettled {
            revision: rev,
            call_id: call_id.to_owned(),
            outcome,
            output: output.clone(),
            failure_message: sanitized_msg.clone(),
            release,
            timestamp_ms: now_ms,
        });
        if let Some(call) = self.calls.get_mut(call_id) {
            call.phase = CallPhase::Settled;
            call.outcome = outcome;
            call.output = output;
            call.failure_message = sanitized_msg;
            call.release = release;
            call.outcome_revision = Some(rev);
            call.waiting_for_input = false;
        }
        self.revision = rev;
        Ok(())
    }

    /// Map an execute-phase error to the contract-mandated [`Outcome`]:
    /// - If `phase == CallPhase::Running && !proposals_only` → `Outcome::Unknown`
    ///   (NEVER blind-retry!).
    /// - Otherwise → `Outcome::Cancelled` if fenced, else `Outcome::Err`.
    pub fn record_dispatch_error(
        &mut self,
        call_id: &str,
        error_msg: impl Into<String>,
        now_ms: i64,
    ) -> Result<Outcome> {
        let (phase, proposals_only, cancellation) = {
            let call = self.calls.get(call_id).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("call '{call_id}' not found"),
                )
            })?;
            (call.phase, call.proposals_only, call.cancellation)
        };
        let outcome = if phase == CallPhase::Running && !proposals_only {
            Outcome::Unknown
        } else if cancellation.is_some() {
            Outcome::Cancelled
        } else {
            Outcome::Err
        };
        self.settle_call(call_id, outcome, None, Some(error_msg.into()), now_ms)?;
        Ok(outcome)
    }

    /// Convenience helper: runs Step 9 re-fence, executes `f`, and settles
    /// automatically (mapping uncertain effectful errors to `Outcome::Unknown`).
    pub fn dispatch_with<F>(&mut self, call_id: &str, now_ms: i64, f: F) -> Result<Outcome>
    where
        F: FnOnce(&Value) -> std::result::Result<Value, String>,
    {
        self.confirm_dispatch(call_id, now_ms)?;
        let input = self
            .calls
            .get(call_id)
            .map(|c| c.input.clone())
            .unwrap_or(Value::Null);
        match f(&input) {
            Ok(val) => {
                self.settle_call(call_id, Outcome::Ok, Some(val), None, now_ms)?;
                Ok(Outcome::Ok)
            }
            Err(err) => self.record_dispatch_error(call_id, err, now_ms),
        }
    }

    /// Attach late reconciliation evidence to an `Outcome::Unknown` call via
    /// [`Event::CallEvidence`]. **Never** mutates the original `Outcome::Unknown`.
    pub fn attach_evidence(&mut self, call_id: &str, record: EvidenceRecord) -> Result<()> {
        let call = self.calls.get(call_id).ok_or_else(|| {
            SubBerryError::new(
                ErrorCode::LinkageError,
                format!("call '{call_id}' not found"),
            )
        })?;
        if call.outcome != Outcome::Unknown {
            return Err(SubBerryError::new(
                ErrorCode::InvalidTransition,
                format!(
                    "late evidence can only attach to Outcome::Unknown calls (call '{call_id}' is {:?})",
                    call.outcome
                ),
            ));
        }
        let rev = self.revision + 1;
        let ts = record.observed_at_ms;
        self.events.push(Event::CallEvidence {
            revision: rev,
            call_id: call_id.to_owned(),
            record: record.clone(),
            timestamp_ms: ts,
        });
        if let Some(c) = self.calls.get_mut(call_id) {
            c.evidence.push(record);
        }
        self.revision = rev;
        Ok(())
    }

    /// Record token usage **only on leaf calls** and roll up once to all
    /// ancestor calls. Returns `Ok(false)` (no-op) for non-leaf calls or
    /// calls whose leaf tokens were already recorded, preventing double-count.
    pub fn record_token_usage(
        &mut self,
        call_id: &str,
        usage: TokenUsage,
        now_ms: i64,
    ) -> Result<bool> {
        let (already_recorded, has_children, parent_id) = {
            let call = self.calls.get(call_id).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("call '{call_id}' not found"),
                )
            })?;
            (
                call.token_budget.recorded_leaf,
                !call.child_call_ids.is_empty(),
                call.parent_call_id.clone(),
            )
        };
        if already_recorded || has_children {
            return Ok(false);
        }

        let delta = usage.total();
        self.check_ancestor_token_budgets(Some(call_id), delta)?;

        let mut ancestors = Vec::new();
        let mut cursor = parent_id;
        while let Some(pid) = cursor {
            ancestors.push(pid.clone());
            cursor = self.calls.get(&pid).and_then(|p| p.parent_call_id.clone());
        }

        let rev = self.revision + 1;
        self.events.push(Event::TokensRecorded {
            revision: rev,
            call_id: call_id.to_owned(),
            usage,
            rolled_up_ancestors: ancestors.clone(),
            timestamp_ms: now_ms,
        });

        if let Some(call) = self.calls.get_mut(call_id) {
            call.token_budget.add_usage(usage);
            call.token_budget.recorded_leaf = true;
        }
        for aid in ancestors {
            if let Some(anc) = self.calls.get_mut(&aid) {
                anc.token_budget.add_usage(usage);
            }
        }
        self.revision = rev;
        Ok(true)
    }

    /// Apply crash recovery rules from `CONTRACT.md` §4:
    /// - `phase == Running && !proposals_only` → `Outcome::Unknown` (NEVER blind-retry!).
    /// - `phase == Running && proposals_only` → reset to `Admitted` if parent live.
    /// - Calls with pending release after outcome/cancellation → `ReleaseState::Failed`.
    pub fn recover_after_crash(&mut self, now_ms: i64) -> RecoveryReport {
        let mut marked_unknown = Vec::new();
        let mut reset_proposals = Vec::new();
        let mut cancelled_orphans = Vec::new();
        let mut unconfirmed_releases = Vec::new();

        let call_ids: Vec<String> = self.calls.keys().cloned().collect();
        for cid in &call_ids {
            let parent_terminal = self
                .calls
                .get(cid)
                .and_then(|c| c.parent_call_id.as_ref())
                .and_then(|pid| self.calls.get(pid))
                .is_some_and(Call::is_terminal);

            if let Some(call) = self.calls.get_mut(cid) {
                call.restored = true;
                if call.outcome == Outcome::Pending {
                    if call.phase == CallPhase::Running && !call.proposals_only {
                        call.phase = CallPhase::Settled;
                        call.outcome = Outcome::Unknown;
                        call.release = ReleaseState::Failed;
                        call.failure_message = Some("Previous native execution was lost".to_owned());
                        marked_unknown.push(cid.clone());
                        unconfirmed_releases.push(cid.clone());
                    } else if parent_terminal {
                        call.phase = CallPhase::Settled;
                        call.outcome = Outcome::Cancelled;
                        call.cancellation = Some(CancellationReason::Cancelled);
                        call.release = ReleaseState::Failed;
                        call.failure_message = Some("Parent call terminated before recovery".to_owned());
                        cancelled_orphans.push(cid.clone());
                        unconfirmed_releases.push(cid.clone());
                    } else if call.phase == CallPhase::Running && call.proposals_only {
                        call.phase = CallPhase::Admitted;
                        reset_proposals.push(cid.clone());
                    }
                } else if call.release == ReleaseState::Pending {
                    call.release = ReleaseState::Failed;
                    unconfirmed_releases.push(cid.clone());
                }
            }
        }

        let new_generation = self.generation + 1;
        let rev = self.revision + 1;
        for cid in &marked_unknown {
            if let Some(c) = self.calls.get_mut(cid) {
                c.outcome_revision = Some(rev);
            }
        }
        for cid in &cancelled_orphans {
            if let Some(c) = self.calls.get_mut(cid) {
                c.outcome_revision = Some(rev);
            }
        }
        self.events.push(Event::SessionRecovered {
            revision: rev,
            session_id: self.id.clone(),
            new_generation,
            marked_unknown: marked_unknown.clone(),
            reset_proposals: reset_proposals.clone(),
            cancelled_orphans: cancelled_orphans.clone(),
            unconfirmed_releases: unconfirmed_releases.clone(),
            timestamp_ms: now_ms,
        });
        self.generation = new_generation;
        self.revision = rev;

        RecoveryReport {
            generation: new_generation,
            marked_unknown,
            reset_proposals,
            cancelled_orphans,
            unconfirmed_releases,
        }
    }

    pub fn to_jsonl(&self) -> Result<String> {
        events_to_jsonl(&self.events)
    }

    fn check_budget_chain(&self, scope_id: &str, count: u64) -> Result<()> {
        let mut cursor = Some(scope_id);
        while let Some(sid) = cursor {
            let scope = self.budgets.get(sid).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::CallBudgetExhausted,
                    format!("budget scope '{sid}' not found"),
                )
            })?;
            scope.check(count)?;
            cursor = scope.parent_scope_id.as_deref();
        }
        Ok(())
    }

    fn consume_budget_chain(&mut self, scope_id: &str, count: u64) {
        let mut cursor = Some(scope_id.to_owned());
        while let Some(sid) = cursor {
            if let Some(scope) = self.budgets.get_mut(&sid) {
                scope.used = scope.used.saturating_add(count);
                cursor = scope.parent_scope_id.clone();
            } else {
                break;
            }
        }
    }

    fn refund_budget_chain(&mut self, scope_id: &str, count: u64) {
        let mut cursor = Some(scope_id.to_owned());
        while let Some(sid) = cursor {
            if let Some(scope) = self.budgets.get_mut(&sid) {
                scope.used = scope.used.saturating_sub(count);
                cursor = scope.parent_scope_id.clone();
            } else {
                break;
            }
        }
    }

    fn check_ancestor_token_budgets(
        &self,
        start_call_id: Option<&str>,
        additional_tokens: u64,
    ) -> Result<()> {
        let mut cursor = start_call_id;
        while let Some(cid) = cursor {
            let call = self.calls.get(cid).ok_or_else(|| {
                SubBerryError::new(
                    ErrorCode::LinkageError,
                    format!("ancestor call '{cid}' not found"),
                )
            })?;
            call.token_budget.check_additional(additional_tokens)?;
            cursor = call.parent_call_id.as_deref();
        }
        Ok(())
    }

    fn recompute_linkage_digest(&mut self) {
        let mut entries: BTreeMap<&str, &Port> = BTreeMap::new();
        for (k, v) in &self.ports {
            entries.insert(k.as_str(), v);
        }
        let val = serde_json::to_value(entries).unwrap_or(Value::Null);
        self.linkage_digest = content_digest(&val);
    }

    fn apply_event_for_replay(&mut self, event: &Event) -> Result<()> {
        match event {
            Event::SessionCreated { .. } => {
                return Err(SubBerryError::new(
                    ErrorCode::JournalError,
                    "duplicate session_created event during replay",
                ));
            }
            Event::PortRegistered { port, .. } => {
                self.ports.insert(port.id.clone(), port.clone());
                self.recompute_linkage_digest();
            }
            Event::PortStateChanged {
                port_id,
                accepts_calls,
                queue_closed,
                ..
            } => {
                let port = self.ports.get_mut(port_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay port '{port_id}' missing"),
                    )
                })?;
                port.accepts_calls = *accepts_calls;
                if *queue_closed {
                    port.close_queue();
                }
            }
            Event::ThreadOpened { thread, .. } => {
                self.threads.insert(thread.id.clone(), thread.clone());
                self.next_thread_seq += 1;
            }
            Event::ThreadStateChanged {
                thread_id,
                active,
                accepting_calls,
                ..
            } => {
                let thread = self.threads.get_mut(thread_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay thread '{thread_id}' missing"),
                    )
                })?;
                thread.active = *active;
                thread.accepting_calls = *accepting_calls;
            }
            Event::CallAdmitted {
                revision,
                receipt,
                thread_id,
                parent_call_id,
                port_id,
                proposals_only,
                input,
                input_blob_ref,
                permissions,
                state_scope,
                deadline_ms,
                budget_scope_id,
                parent_budget_scope_id,
                budget_limit,
                token_limit,
                timestamp_ms,
                ..
            } => {
                let call = Call {
                    id: receipt.call_id.clone(),
                    session_id: self.id.clone(),
                    thread_id: thread_id.clone(),
                    parent_call_id: parent_call_id.clone(),
                    port_id: port_id.clone(),
                    request_id: receipt.request_id.clone(),
                    request_fingerprint: receipt.fingerprint.clone(),
                    input_digest: receipt.input_digest.clone(),
                    input: input.clone(),
                    input_blob_ref: input_blob_ref.clone(),
                    output: None,
                    failure_message: None,
                    proposals_only: *proposals_only,
                    permissions: permissions.clone(),
                    state_scope: state_scope.clone(),
                    deadline: Deadline::new(*deadline_ms),
                    budget_scope_id: budget_scope_id.clone(),
                    budget_limit: *budget_limit,
                    token_budget: TokenBudget::new(*token_limit),
                    child_call_ids: Vec::new(),
                    admitted_revision: *revision,
                    started_revision: None,
                    outcome_revision: None,
                    admitted_at_ms: *timestamp_ms,
                    cancellation: None,
                    release: ReleaseState::Pending,
                    waiting_for_input: false,
                    phase: CallPhase::Admitted,
                    outcome: Outcome::Pending,
                    evidence: Vec::new(),
                    restored: false,
                };
                self.receipts
                    .insert(receipt.request_id.clone(), receipt.clone());
                self.budgets.insert(
                    budget_scope_id.clone(),
                    Budget::new(
                        budget_scope_id.clone(),
                        Some(parent_budget_scope_id.clone()),
                        *budget_limit,
                    ),
                );
                self.calls.insert(receipt.call_id.clone(), call);
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    if thread.root_call_id.is_none() && parent_call_id.is_none() {
                        thread.root_call_id = Some(receipt.call_id.clone());
                    }
                    thread.call_ids.push(receipt.call_id.clone());
                }
                if let Some(pid) = parent_call_id
                    && let Some(parent) = self.calls.get_mut(pid)
                {
                    parent.child_call_ids.push(receipt.call_id.clone());
                }
                self.consume_budget_chain(parent_budget_scope_id, 1);
                self.next_call_seq += 1;
                self.next_budget_seq += 1;
                self.waiting_since_ms = None;
            }
            Event::CallStarted {
                revision, call_id, ..
            } => {
                let call = self.calls.get_mut(call_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay call '{call_id}' missing on start"),
                    )
                })?;
                call.phase = CallPhase::Running;
                call.started_revision = Some(*revision);
            }
            Event::CallWaitingChanged {
                call_id,
                waiting_for_input,
                ..
            } => {
                let call = self.calls.get_mut(call_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay call '{call_id}' missing on waiting change"),
                    )
                })?;
                call.waiting_for_input = *waiting_for_input;
            }
            Event::CallCancelled {
                call_id, reason, ..
            } => {
                let (should_refund, budget_scope_id) = {
                    let call = self.calls.get_mut(call_id).ok_or_else(|| {
                        SubBerryError::new(
                            ErrorCode::JournalError,
                            format!("replay call '{call_id}' missing on cancel"),
                        )
                    })?;
                    let refund = call.cancellation.is_none() && call.phase == CallPhase::Admitted;
                    call.cancellation = Some(*reason);
                    call.waiting_for_input = false;
                    (refund, call.budget_scope_id.clone())
                };
                if should_refund {
                    if let Some(parent_scope) = self
                        .budgets
                        .get(&budget_scope_id)
                        .and_then(|b| b.parent_scope_id.clone())
                    {
                        self.refund_budget_chain(&parent_scope, 1);
                    }
                }
            }
            Event::CallSettled {
                revision,
                call_id,
                outcome,
                output,
                failure_message,
                release,
                ..
            } => {
                let call = self.calls.get_mut(call_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay call '{call_id}' missing on settle"),
                    )
                })?;
                if call.is_terminal() {
                    return Err(SubBerryError::new(
                        ErrorCode::InvalidTransition,
                        format!("replay attempted to overwrite terminal call '{call_id}'"),
                    ));
                }
                call.phase = CallPhase::Settled;
                call.outcome = *outcome;
                call.output = output.clone();
                call.failure_message = failure_message.clone();
                call.release = *release;
                call.outcome_revision = Some(*revision);
                call.waiting_for_input = false;
            }
            Event::CallEvidence {
                call_id, record, ..
            } => {
                let call = self.calls.get_mut(call_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay call '{call_id}' missing on evidence"),
                    )
                })?;
                if call.outcome != Outcome::Unknown {
                    return Err(SubBerryError::new(
                        ErrorCode::InvalidTransition,
                        format!("replay evidence attached to non-unknown call '{call_id}'"),
                    ));
                }
                call.evidence.push(record.clone());
            }
            Event::TokensRecorded {
                call_id,
                usage,
                rolled_up_ancestors,
                ..
            } => {
                let call = self.calls.get_mut(call_id).ok_or_else(|| {
                    SubBerryError::new(
                        ErrorCode::JournalError,
                        format!("replay call '{call_id}' missing on tokens"),
                    )
                })?;
                call.token_budget.add_usage(*usage);
                call.token_budget.recorded_leaf = true;
                for aid in rolled_up_ancestors {
                    if let Some(anc) = self.calls.get_mut(aid) {
                        anc.token_budget.add_usage(*usage);
                    }
                }
            }
            Event::SessionRecovered {
                revision,
                new_generation,
                marked_unknown,
                reset_proposals,
                cancelled_orphans,
                unconfirmed_releases,
                ..
            } => {
                self.generation = *new_generation;
                for cid in marked_unknown {
                    if let Some(c) = self.calls.get_mut(cid) {
                        c.restored = true;
                        c.phase = CallPhase::Settled;
                        c.outcome = Outcome::Unknown;
                        c.outcome_revision = Some(*revision);
                        c.failure_message = Some("Previous native execution was lost".to_owned());
                    }
                }
                for cid in reset_proposals {
                    if let Some(c) = self.calls.get_mut(cid) {
                        c.restored = true;
                        c.phase = CallPhase::Admitted;
                    }
                }
                for cid in cancelled_orphans {
                    if let Some(c) = self.calls.get_mut(cid) {
                        c.restored = true;
                        c.phase = CallPhase::Settled;
                        c.outcome = Outcome::Cancelled;
                        c.cancellation = Some(CancellationReason::Cancelled);
                        c.outcome_revision = Some(*revision);
                        c.failure_message =
                            Some("Parent call terminated before recovery".to_owned());
                    }
                }
                for cid in unconfirmed_releases {
                    if let Some(c) = self.calls.get_mut(cid) {
                        c.release = ReleaseState::Failed;
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Host Concurrency Lanes (Calibrated for i9-14900KF: 24C/32T, 31.8 GB RAM)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneKind {
    Waiting,
    LlmApi,
    StaticScan,
    HeavyBuild,
    Reviewer,
}

impl LaneKind {
    pub const ALL: [Self; 5] = [
        Self::Waiting,
        Self::LlmApi,
        Self::StaticScan,
        Self::HeavyBuild,
        Self::Reviewer,
    ];
}

/// Calibrated concurrency limits for i9-14900KF (24C/32T, 31.8 GB RAM).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneConfig {
    /// Lightweight suspended/queued sessions (1,000+ supported; default 2048).
    pub waiting_limit: usize,
    /// I/O-bound LLM/API calls (calibrated range 8..=24).
    pub llm_api: usize,
    /// Deterministic static scan / AST / PE chunk workers (range 12..=24).
    pub static_scan: usize,
    /// Heavy builds (`cargo`, `cl.exe`, PE recompile/replay; range 2..=4).
    pub heavy_build: usize,
    /// Read-only Reviewer / AutoFA trace-mining workers (range 4..=8).
    pub reviewer: usize,
}

impl Default for LaneConfig {
    fn default() -> Self {
        Self {
            waiting_limit: 2_048,
            llm_api: 16,
            static_scan: 16,
            heavy_build: 2,
            reviewer: 6,
        }
    }
}

impl LaneConfig {
    /// Clamp values into the calibrated i9-14900KF preset envelopes.
    pub fn calibrated(self) -> Self {
        Self {
            waiting_limit: self.waiting_limit.max(1_000),
            llm_api: self.llm_api.clamp(8, 24),
            static_scan: self.static_scan.clamp(12, 24),
            heavy_build: self.heavy_build.clamp(2, 4),
            reviewer: self.reviewer.clamp(4, 8),
        }
    }

    pub const fn limit_for(self, lane: LaneKind) -> usize {
        match lane {
            LaneKind::Waiting => self.waiting_limit,
            LaneKind::LlmApi => self.llm_api,
            LaneKind::StaticScan => self.static_scan,
            LaneKind::HeavyBuild => self.heavy_build,
            LaneKind::Reviewer => self.reviewer,
        }
    }
}

/// Lock-free atomic backpressure pool enforcing per-lane concurrency caps.
#[derive(Debug)]
pub struct LanePool {
    config: LaneConfig,
    waiting_in_use: AtomicUsize,
    llm_api_in_use: AtomicUsize,
    static_scan_in_use: AtomicUsize,
    heavy_build_in_use: AtomicUsize,
    reviewer_in_use: AtomicUsize,
}

impl LanePool {
    pub fn new(config: LaneConfig) -> Self {
        Self {
            config,
            waiting_in_use: AtomicUsize::new(0),
            llm_api_in_use: AtomicUsize::new(0),
            static_scan_in_use: AtomicUsize::new(0),
            heavy_build_in_use: AtomicUsize::new(0),
            reviewer_in_use: AtomicUsize::new(0),
        }
    }

    pub fn config(&self) -> LaneConfig {
        self.config
    }

    pub fn limit(&self, lane: LaneKind) -> usize {
        self.config.limit_for(lane)
    }

    pub fn in_use(&self, lane: LaneKind) -> usize {
        self.counter(lane).load(Ordering::Acquire)
    }

    pub fn available(&self, lane: LaneKind) -> usize {
        self.limit(lane).saturating_sub(self.in_use(lane))
    }

    /// Checked atomic acquire. Returns `true` if a slot was reserved.
    pub fn try_acquire(&self, lane: LaneKind) -> bool {
        let limit = self.limit(lane);
        let counter = self.counter(lane);
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur >= limit {
                return false;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Checked atomic release. Returns `false` if already at zero (prevents underflow).
    pub fn release(&self, lane: LaneKind) -> bool {
        let counter = self.counter(lane);
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur == 0 {
                return false;
            }
            match counter.compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    /// RAII permit that releases its lane automatically on drop.
    pub fn acquire_guard(&self, lane: LaneKind) -> Option<LaneGuard<'_>> {
        if self.try_acquire(lane) {
            Some(LaneGuard { pool: self, lane })
        } else {
            None
        }
    }

    fn counter(&self, lane: LaneKind) -> &AtomicUsize {
        match lane {
            LaneKind::Waiting => &self.waiting_in_use,
            LaneKind::LlmApi => &self.llm_api_in_use,
            LaneKind::StaticScan => &self.static_scan_in_use,
            LaneKind::HeavyBuild => &self.heavy_build_in_use,
            LaneKind::Reviewer => &self.reviewer_in_use,
        }
    }
}

/// RAII handle holding one permit inside a [`LanePool`].
pub struct LaneGuard<'a> {
    pool: &'a LanePool,
    lane: LaneKind,
}

impl<'a> LaneGuard<'a> {
    pub fn lane(&self) -> LaneKind {
        self.lane
    }
}

impl Drop for LaneGuard<'_> {
    fn drop(&mut self) {
        self.pool.release(self.lane);
    }
}

// ---------------------------------------------------------------------------
// SessionManager (scales to 1,000+ lightweight waiting sessions)
// ---------------------------------------------------------------------------

pub struct SessionManager {
    pub sessions: BTreeMap<String, Session>,
    pub lane_pool: LanePool,
}

impl SessionManager {
    pub fn new(lane_config: LaneConfig) -> Self {
        Self {
            sessions: BTreeMap::new(),
            lane_pool: LanePool::new(lane_config),
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(LaneConfig::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_waiting_session(
        &mut self,
        id: impl Into<String>,
        custody_id: impl Into<String>,
        root_permissions: Permissions,
        root_deadline_ms: i64,
        call_capacity: usize,
        root_budget_limit: u64,
        now_ms: i64,
    ) -> Result<String> {
        let id = id.into();
        if self.sessions.contains_key(&id) {
            return Err(SubBerryError::new(
                ErrorCode::LinkageError,
                format!("duplicate session id '{id}'"),
            ));
        }
        if !self.lane_pool.try_acquire(LaneKind::Waiting) {
            return Err(SubBerryError::new(
                ErrorCode::CapacityExceeded,
                format!(
                    "waiting session lane limit {} reached",
                    self.lane_pool.limit(LaneKind::Waiting)
                ),
            ));
        }
        let session = Session::new(
            id.clone(),
            custody_id,
            root_permissions,
            root_deadline_ms,
            call_capacity,
            root_budget_limit,
            now_ms,
        );
        self.sessions.insert(id.clone(), session);
        Ok(id)
    }

    pub fn get(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.get_mut(id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Session> {
        let removed = self.sessions.remove(id);
        if removed.is_some() {
            self.lane_pool.release(LaneKind::Waiting);
        }
        removed
    }

    pub fn waiting_count(&self) -> usize {
        self.sessions
            .values()
            .filter(|s| s.waiting_since_ms.is_some())
            .count()
    }

    pub fn total_events(&self) -> usize {
        self.sessions.values().map(|s| s.events.len()).sum()
    }
}

// ---------------------------------------------------------------------------
// Deterministic 34-Entry Pattern Router (`docs/subberry/PATTERNS.md`)
// ---------------------------------------------------------------------------

/// Recommended concurrency mix across the 5 host lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LaneMix {
    pub waiting: usize,
    pub llm_api: usize,
    pub static_scan: usize,
    pub heavy_build: usize,
    pub reviewer: usize,
}

impl LaneMix {
    pub const fn new(
        waiting: usize,
        llm_api: usize,
        static_scan: usize,
        heavy_build: usize,
        reviewer: usize,
    ) -> Self {
        Self {
            waiting,
            llm_api,
            static_scan,
            heavy_build,
            reviewer,
        }
    }
}

/// Exact 34-entry catalog from `docs/subberry/PATTERNS.md` (1 catalog + 33 patterns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternId {
    // Catalog (1)
    CompositionPatterns,
    // Action and Planning (8)
    React,
    LeastToMost,
    PlanAndSolve,
    PlanAndAct,
    Rewoo,
    LlmCompiler,
    CodeAct,
    Pal,
    // Candidate Generation and Search (7)
    ChainOfThought,
    SelfConsistency,
    BestOfN,
    TreeOfThoughts,
    GraphOfThoughts,
    Lats,
    AlphaEvolve,
    // Verification and Refinement (4)
    SelfRefine,
    Reflexion,
    Critic,
    ChainOfVerification,
    // Retrieval (3)
    RetrievalAugmentedGeneration,
    Ircot,
    SelfRag,
    // Multiple Model Participants (2)
    MultiagentDebate,
    MixtureOfAgents,
    // Memory and Reuse (4)
    MemGpt,
    Voyager,
    AgenticContextEngineering,
    RecursiveLanguageModels,
    // Connecting Routines (5)
    PromptChaining,
    Routing,
    Parallelization,
    OrchestratorWorkers,
    EvaluatorOptimizer,
}

impl PatternId {
    pub const ALL: [Self; 34] = [
        Self::CompositionPatterns,
        Self::React,
        Self::LeastToMost,
        Self::PlanAndSolve,
        Self::PlanAndAct,
        Self::Rewoo,
        Self::LlmCompiler,
        Self::CodeAct,
        Self::Pal,
        Self::ChainOfThought,
        Self::SelfConsistency,
        Self::BestOfN,
        Self::TreeOfThoughts,
        Self::GraphOfThoughts,
        Self::Lats,
        Self::AlphaEvolve,
        Self::SelfRefine,
        Self::Reflexion,
        Self::Critic,
        Self::ChainOfVerification,
        Self::RetrievalAugmentedGeneration,
        Self::Ircot,
        Self::SelfRag,
        Self::MultiagentDebate,
        Self::MixtureOfAgents,
        Self::MemGpt,
        Self::Voyager,
        Self::AgenticContextEngineering,
        Self::RecursiveLanguageModels,
        Self::PromptChaining,
        Self::Routing,
        Self::Parallelization,
        Self::OrchestratorWorkers,
        Self::EvaluatorOptimizer,
    ];

    pub const fn guide_path(self) -> &'static str {
        match self {
            Self::CompositionPatterns => "patterns/composition_patterns.md",
            Self::React => "patterns/react.md",
            Self::LeastToMost => "patterns/least_to_most.md",
            Self::PlanAndSolve => "patterns/plan_and_solve.md",
            Self::PlanAndAct => "patterns/plan_and_act.md",
            Self::Rewoo => "patterns/rewoo.md",
            Self::LlmCompiler => "patterns/llm_compiler.md",
            Self::CodeAct => "patterns/code_act.md",
            Self::Pal => "patterns/pal.md",
            Self::ChainOfThought => "patterns/chain_of_thought.md",
            Self::SelfConsistency => "patterns/self_consistency.md",
            Self::BestOfN => "patterns/best_of_n.md",
            Self::TreeOfThoughts => "patterns/tree_of_thoughts.md",
            Self::GraphOfThoughts => "patterns/graph_of_thoughts.md",
            Self::Lats => "patterns/lats.md",
            Self::AlphaEvolve => "patterns/alphaevolve.md",
            Self::SelfRefine => "patterns/self_refine.md",
            Self::Reflexion => "patterns/reflexion.md",
            Self::Critic => "patterns/critic.md",
            Self::ChainOfVerification => "patterns/chain_of_verification.md",
            Self::RetrievalAugmentedGeneration => "patterns/retrieval_augmented_generation.md",
            Self::Ircot => "patterns/ircot.md",
            Self::SelfRag => "patterns/self_rag.md",
            Self::MultiagentDebate => "patterns/multiagent_debate.md",
            Self::MixtureOfAgents => "patterns/mixture_of_agents.md",
            Self::MemGpt => "patterns/memgpt.md",
            Self::Voyager => "patterns/voyager.md",
            Self::AgenticContextEngineering => "patterns/agentic_context_engineering.md",
            Self::RecursiveLanguageModels => "patterns/recursive_language_models.md",
            Self::PromptChaining => "patterns/prompt_chaining.md",
            Self::Routing => "patterns/routing.md",
            Self::Parallelization => "patterns/parallelization.md",
            Self::OrchestratorWorkers => "patterns/orchestrator_workers.md",
            Self::EvaluatorOptimizer => "patterns/evaluator_optimizer.md",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::CompositionPatterns => "composition_patterns",
            Self::React => "react",
            Self::LeastToMost => "least_to_most",
            Self::PlanAndSolve => "plan_and_solve",
            Self::PlanAndAct => "plan_and_act",
            Self::Rewoo => "rewoo",
            Self::LlmCompiler => "llm_compiler",
            Self::CodeAct => "code_act",
            Self::Pal => "pal",
            Self::ChainOfThought => "chain_of_thought",
            Self::SelfConsistency => "self_consistency",
            Self::BestOfN => "best_of_n",
            Self::TreeOfThoughts => "tree_of_thoughts",
            Self::GraphOfThoughts => "graph_of_thoughts",
            Self::Lats => "lats",
            Self::AlphaEvolve => "alphaevolve",
            Self::SelfRefine => "self_refine",
            Self::Reflexion => "reflexion",
            Self::Critic => "critic",
            Self::ChainOfVerification => "chain_of_verification",
            Self::RetrievalAugmentedGeneration => "retrieval_augmented_generation",
            Self::Ircot => "ircot",
            Self::SelfRag => "self_rag",
            Self::MultiagentDebate => "multiagent_debate",
            Self::MixtureOfAgents => "mixture_of_agents",
            Self::MemGpt => "memgpt",
            Self::Voyager => "voyager",
            Self::AgenticContextEngineering => "agentic_context_engineering",
            Self::RecursiveLanguageModels => "recursive_language_models",
            Self::PromptChaining => "prompt_chaining",
            Self::Routing => "routing",
            Self::Parallelization => "parallelization",
            Self::OrchestratorWorkers => "orchestrator_workers",
            Self::EvaluatorOptimizer => "evaluator_optimizer",
        }
    }

    pub const fn primary_lane(self) -> LaneKind {
        match self {
            Self::CompositionPatterns | Self::Routing | Self::PromptChaining => LaneKind::LlmApi,
            Self::OrchestratorWorkers
            | Self::React
            | Self::LeastToMost
            | Self::PlanAndSolve
            | Self::PlanAndAct
            | Self::ChainOfThought
            | Self::SelfConsistency
            | Self::TreeOfThoughts
            | Self::GraphOfThoughts
            | Self::SelfRefine
            | Self::MultiagentDebate
            | Self::MixtureOfAgents => LaneKind::LlmApi,
            Self::Rewoo
            | Self::LlmCompiler
            | Self::RetrievalAugmentedGeneration
            | Self::Ircot
            | Self::SelfRag
            | Self::RecursiveLanguageModels
            | Self::Parallelization => LaneKind::StaticScan,
            Self::CodeAct
            | Self::Pal
            | Self::BestOfN
            | Self::Lats
            | Self::AlphaEvolve
            | Self::Critic
            | Self::Voyager => LaneKind::HeavyBuild,
            Self::Reflexion
            | Self::ChainOfVerification
            | Self::AgenticContextEngineering
            | Self::EvaluatorOptimizer => LaneKind::Reviewer,
            Self::MemGpt => LaneKind::Waiting,
        }
    }

    pub const fn recommended_lane_mix(self) -> LaneMix {
        match self {
            Self::Parallelization | Self::LlmCompiler => LaneMix::new(64, 8, 16, 2, 2),
            Self::OrchestratorWorkers | Self::PlanAndAct => LaneMix::new(128, 16, 8, 2, 4),
            Self::EvaluatorOptimizer | Self::Critic => LaneMix::new(32, 8, 4, 2, 6),
            Self::ChainOfVerification | Self::Reflexion | Self::AgenticContextEngineering => {
                LaneMix::new(32, 8, 6, 1, 6)
            }
            Self::CodeAct | Self::Pal | Self::Lats | Self::AlphaEvolve | Self::Voyager => {
                LaneMix::new(16, 8, 4, 2, 4)
            }
            Self::BestOfN => LaneMix::new(32, 16, 4, 2, 4),
            Self::MemGpt => LaneMix::new(1_024, 4, 4, 0, 2),
            Self::RetrievalAugmentedGeneration
            | Self::Ircot
            | Self::SelfRag
            | Self::RecursiveLanguageModels
            | Self::Rewoo => LaneMix::new(64, 12, 16, 0, 2),
            _ => LaneMix::new(64, 16, 8, 0, 4),
        }
    }
}

/// Deterministic output of [`select_pattern`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternSelection {
    pub pattern: PatternId,
    pub pattern_name: String,
    pub guide_path: String,
    pub primary_lane: LaneKind,
    pub lane_mix: LaneMix,
    pub rationale: String,
}

impl PatternSelection {
    fn from_pattern(pattern: PatternId, rationale: impl Into<String>) -> Self {
        Self {
            pattern,
            pattern_name: pattern.name().to_owned(),
            guide_path: pattern.guide_path().to_owned(),
            primary_lane: pattern.primary_lane(),
            lane_mix: pattern.recommended_lane_mix(),
            rationale: rationale.into(),
        }
    }

    fn with_override(
        pattern: PatternId,
        primary_lane: LaneKind,
        lane_mix: LaneMix,
        rationale: impl Into<String>,
    ) -> Self {
        Self {
            pattern,
            pattern_name: pattern.name().to_owned(),
            guide_path: pattern.guide_path().to_owned(),
            primary_lane,
            lane_mix,
            rationale: rationale.into(),
        }
    }
}

/// Deterministic, zero-LLM-cost pattern & concurrency lane classifier matching
/// `docs/subberry/PATTERNS.md`.
pub fn select_pattern(hint: &str) -> PatternSelection {
    let h = hint.to_ascii_lowercase();
    let has = |needle: &str| has_word(&h, needle);

    // 1. Overview / explicit comparison / multi-pattern combination.
    if has("compare")
        || has("overview")
        || has("which pattern")
        || has("combine patterns")
        || has("composition_patterns")
    {
        return PatternSelection::from_pattern(
            PatternId::CompositionPatterns,
            "overview, comparison, or multi-pattern composition request",
        );
    }

    // 2. Reference Berry benchmark compositions mapped to harness lanes.
    if has("map-reduce") || has("map reduce") || has("analysis-map-reduce") {
        return PatternSelection::with_override(
            PatternId::Parallelization,
            LaneKind::StaticScan,
            LaneMix::new(64, 8, 16, 0, 2),
            "map-reduce fan-out/fan-in mapped to StaticScan lane (12-24)",
        );
    }
    if has("implement-review")
        || has("implement review")
        || has("code-composition")
        || has("generator-critic")
        || has("generator critic")
    {
        return PatternSelection::with_override(
            PatternId::EvaluatorOptimizer,
            LaneKind::HeavyBuild,
            LaneMix::new(32, 8, 4, 2, 6),
            "implement-review loop mapped to HeavyBuild (2-4) + Reviewer (4-8)",
        );
    }
    if has("inspect-verify-synthesize")
        || has("audit-composition")
        || (has("inspect") && has("verify") && has("synthesize"))
    {
        return PatternSelection::with_override(
            PatternId::ChainOfVerification,
            LaneKind::Reviewer,
            LaneMix::new(64, 6, 8, 0, 6),
            "inspect-verify-synthesize audit flow mapped to Reviewer lane (4-8)",
        );
    }
    if has("locodiff") || has("patch diff") || has("semantic diff") {
        return PatternSelection::with_override(
            PatternId::Parallelization,
            LaneKind::StaticScan,
            LaneMix::new(64, 6, 16, 0, 2),
            "locodiff parallel patch parsing mapped to StaticScan lane (12-24)",
        );
    }
    if has("nolima") || has("anomaly scan") {
        return PatternSelection::with_override(
            PatternId::Parallelization,
            LaneKind::StaticScan,
            LaneMix::new(64, 6, 16, 0, 6),
            "nolima anomaly scan -> resolve -> verify mapped to StaticScan + Reviewer",
        );
    }
    if has("oolong") || has("autofa") || has("trace taxonomy") {
        return PatternSelection::with_override(
            PatternId::AgenticContextEngineering,
            LaneKind::Reviewer,
            LaneMix::new(64, 4, 6, 0, 6),
            "deterministic trace metadata + taxonomy mapped to Reviewer/AutoFA lane (4-8)",
        );
    }

    // 3. Specific single pattern names & aliases (PATTERNS.md §1–§2).
    if has("orchestrator-workers")
        || has("orchestrator workers")
        || has("orchestrator_workers")
        || ((has("orchestrator")
            || has("orchestrate")
            || has("orchestrating")
            || has("orchestration"))
            && (has("worker") || has("workers")))
        || (has("delegate") && (has("specialist") || has("specialists")))
    {
        return PatternSelection::from_pattern(
            PatternId::OrchestratorWorkers,
            "dynamic decomposition and delegation to specialist workers",
        );
    }
    if has("least-to-most") || has("least to most") || has("least_to_most") {
        return PatternSelection::from_pattern(
            PatternId::LeastToMost,
            "dependent subproblem decomposition solved in order",
        );
    }
    if has("plan-and-solve") || has("plan and solve") || has("plan_and_solve") {
        return PatternSelection::from_pattern(
            PatternId::PlanAndSolve,
            "explicit plan followed by a single solving phase",
        );
    }
    if has("plan-and-act") || has("plan and act") || has("plan_and_act") {
        return PatternSelection::from_pattern(
            PatternId::PlanAndAct,
            "separate planner and executor with replanning after feedback",
        );
    }
    if has("rewoo") {
        return PatternSelection::from_pattern(
            PatternId::Rewoo,
            "prewritten tool blueprint with symbolic refs solved by joiner",
        );
    }
    if has("llm_compiler") || has("llm compiler") || has("dag of tool calls") {
        return PatternSelection::from_pattern(
            PatternId::LlmCompiler,
            "concurrent tool DAG scheduled as dependencies resolve",
        );
    }
    if has("code_act") || has("codeact") || has("code act") {
        return PatternSelection::from_pattern(
            PatternId::CodeAct,
            "executable code used as interactive environment action",
        );
    }
    if has("program-aided") || has("symbolic math") || has_word(&h, "pal") {
        return PatternSelection::from_pattern(
            PatternId::Pal,
            "translate symbolic task into exact interpreter program",
        );
    }
    if has("react") || has("tool loop") || has("observe-act") {
        return PatternSelection::from_pattern(
            PatternId::React,
            "observation-driven named tool execution loop",
        );
    }
    if has("best-of-n") || has("best of n") || has("best_of_n") {
        return PatternSelection::from_pattern(
            PatternId::BestOfN,
            "generate N candidates and rank with verifier score",
        );
    }
    if has("self-consistency") || has("self consistency") || has("self_consistency") || has("majority vote") {
        return PatternSelection::from_pattern(
            PatternId::SelfConsistency,
            "independent samples aggregated by majority vote",
        );
    }
    if has("tree of thoughts") || has("tree_of_thoughts") || has_word(&h, "tot") {
        return PatternSelection::from_pattern(
            PatternId::TreeOfThoughts,
            "branching partial-state search with pruning/backtracking",
        );
    }
    if has("graph of thoughts") || has("graph_of_thoughts") || has_word(&h, "got") {
        return PatternSelection::from_pattern(
            PatternId::GraphOfThoughts,
            "DAG of partial artifacts supporting merge and reuse",
        );
    }
    if has("chain of thought") || has("chain_of_thought") || has_word(&h, "cot") {
        return PatternSelection::from_pattern(
            PatternId::ChainOfThought,
            "single-pass intermediate reasoning steps",
        );
    }
    if has("lats") || has("mcts") {
        return PatternSelection::from_pattern(
            PatternId::Lats,
            "tree search over action trajectories with real feedback",
        );
    }
    if has("alphaevolve") || has("evolutionary") || has("fitness archive") {
        return PatternSelection::from_pattern(
            PatternId::AlphaEvolve,
            "population mutation with objective fitness evaluation",
        );
    }
    if has("self-refine") || has("self refine") || has("self_refine") {
        return PatternSelection::from_pattern(
            PatternId::SelfRefine,
            "single-draft in-attempt critique and revision",
        );
    }
    if has("reflexion") || has("persist lessons") {
        return PatternSelection::from_pattern(
            PatternId::Reflexion,
            "persist trial lessons across attempts in memory",
        );
    }
    if has("chain of verification") || has("chain_of_verification") || has_word(&h, "cove") {
        return PatternSelection::from_pattern(
            PatternId::ChainOfVerification,
            "independent verification Q&A with draft withheld",
        );
    }
    if has("critic") {
        return PatternSelection::from_pattern(
            PatternId::Critic,
            "external tools substantiate critique before revision",
        );
    }
    if has("ircot") {
        return PatternSelection::from_pattern(
            PatternId::Ircot,
            "multi-hop alternating reasoning and retrieval",
        );
    }
    if has("self-rag") || has("self_rag") {
        return PatternSelection::from_pattern(
            PatternId::SelfRag,
            "reflective retrieval-need, relevance, and support checks",
        );
    }
    if has("retrieval augmented") || has("retrieval_augmented") || has_word(&h, "rag") {
        return PatternSelection::from_pattern(
            PatternId::RetrievalAugmentedGeneration,
            "query -> retrieve source material -> grounded answer",
        );
    }
    if has("debate") || has("multiagent_debate") {
        return PatternSelection::from_pattern(
            PatternId::MultiagentDebate,
            "independent positions with peer critique rounds",
        );
    }
    if has("mixture of agents") || has("mixture_of_agents") || has_word(&h, "moa") {
        return PatternSelection::from_pattern(
            PatternId::MixtureOfAgents,
            "layered proposers feeding aggregator synthesis",
        );
    }
    if has("memgpt") || has("waiting session") || has("archival memory") {
        return PatternSelection::from_pattern(
            PatternId::MemGpt,
            "explicit working context with durable archival/recall memory",
        );
    }
    if has("voyager") || has("skill library") {
        return PatternSelection::from_pattern(
            PatternId::Voyager,
            "acquire, verify, store, and reuse executable skills",
        );
    }
    if has("agentic context") || has("agentic_context_engineering") || has_word(&h, "ace") {
        return PatternSelection::from_pattern(
            PatternId::AgenticContextEngineering,
            "evidence-based incremental curation of task playbook",
        );
    }
    if has("recursive language") || has("recursive_language_models") || has_word(&h, "rlm") {
        return PatternSelection::from_pattern(
            PatternId::RecursiveLanguageModels,
            "inspect large external input via code and recursive delegation",
        );
    }
    if has("prompt chaining") || has("prompt_chaining") || has("fixed pipeline") {
        return PatternSelection::from_pattern(
            PatternId::PromptChaining,
            "fixed ordered stages with explicit contracts and gates",
        );
    }
    if has("routing") || has("classify request") {
        return PatternSelection::from_pattern(
            PatternId::Routing,
            "classify request and dispatch to one specialist path",
        );
    }
    if has("parallel") || has("fan-out") || has("fan out") || has("pe chunk") {
        return PatternSelection::from_pattern(
            PatternId::Parallelization,
            "fan-out independent branches with fan-in join",
        );
    }
    if has("evaluator") || has("review") {
        return PatternSelection::from_pattern(
            PatternId::EvaluatorOptimizer,
            "separate generator and evaluator acceptance loop",
        );
    }
    if has("cargo build") || has("cl.exe") || has("compile") || has("pe recompile") {
        return PatternSelection::with_override(
            PatternId::CodeAct,
            LaneKind::HeavyBuild,
            LaneMix::new(16, 4, 4, 2, 4),
            "build/compile verification pinned to HeavyBuild lane (2-4)",
        );
    }

    PatternSelection::from_pattern(
        PatternId::CompositionPatterns,
        "no single defining workflow matched; defaulting to composition catalog",
    )
}

fn has_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut offset = 0;
    while let Some(rel) = haystack[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        let left_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let right_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        offset = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn base_session() -> Session {
        let perms = Permissions::allow_only(["tool.read", "tool.write", "model.chat", "exec.pe"]);
        let mut s = Session::new("s1", "custody-1", perms, 10_000, 16, 10, 1_000);
        s.register_port(
            Port::new("tool.read", PortKind::Tool, "read-only tool", true)
                .with_input_schema(InputSchema::object(
                    4_096,
                    ["path"],
                    [("path", JsonType::String)],
                ))
                .with_output_schema(InputSchema::object(
                    4_096,
                    ["ok"],
                    [("ok", JsonType::Bool)],
                )),
            1_000,
        )
        .unwrap();
        s.register_port(
            Port::new("exec.pe", PortKind::Executor, "effectful PE tool", false)
                .with_input_schema(InputSchema::object(
                    4_096,
                    ["cmd"],
                    [("cmd", JsonType::String)],
                )),
            1_000,
        )
        .unwrap();
        s.register_port(
            Port::new("model.chat", PortKind::Model, "LLM proposal", true),
            1_000,
        )
        .unwrap();
        s.open_thread("main", None, None, None, 1_000).unwrap();
        s
    }

    #[test]
    fn gate_step1_capacity_and_inactive_reject_without_side_effects() {
        let perms = Permissions::allow_only(["model.chat"]);
        let mut s = Session::new("cap", "c1", perms, 10_000, 1, 10, 1_000);
        s.register_port(
            Port::new("model.chat", PortKind::Model, "model", true),
            1_000,
        )
        .unwrap();
        s.open_thread("main", None, None, None, 1_000).unwrap();

        let r1 = s
            .admit(&AdmitRequest::new("r1", "main", "model.chat", json!({"q": 1}), 1_000))
            .unwrap();
        let rev_after_r1 = s.revision;
        let used_after_r1 = s.budgets["root"].used;

        let err = s
            .admit(&AdmitRequest::new("r2", "main", "model.chat", json!({"q": 2}), 1_001))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::CapacityExceeded);
        assert_eq!(s.revision, rev_after_r1);
        assert_eq!(s.budgets["root"].used, used_after_r1);
        assert_eq!(s.calls.len(), 1);
        assert_eq!(s.receipts.len(), 1);

        // Idempotent replay of r1 still returns original receipt.
        let r1_dup = s
            .admit(&AdmitRequest::new("r1", "main", "model.chat", json!({"q": 1}), 1_002))
            .unwrap();
        assert_eq!(r1_dup, r1);

        // Conflicting reuse of r1 rejects with REQUEST_CONFLICT.
        let conflict = s
            .admit(&AdmitRequest::new("r1", "main", "model.chat", json!({"q": 999}), 1_002))
            .unwrap_err();
        assert_eq!(conflict.code, ErrorCode::RequestConflict);

        s.active = false;
        let inactive = s
            .admit(&AdmitRequest::new("r3", "main", "model.chat", json!({}), 1_003))
            .unwrap_err();
        assert_eq!(inactive.code, ErrorCode::SessionInactive);
    }

    #[test]
    fn gate_step2_linkage_check() {
        let mut s = base_session();
        let bad_thread = s
            .admit(&AdmitRequest::new("r1", "missing", "tool.read", json!({"path": "a"}), 1_001))
            .unwrap_err();
        assert_eq!(bad_thread.code, ErrorCode::LinkageError);

        let bad_parent = s
            .admit(
                &AdmitRequest::new("r2", "main", "tool.read", json!({"path": "a"}), 1_001)
                    .with_parent("nonexistent"),
            )
            .unwrap_err();
        assert_eq!(bad_parent.code, ErrorCode::LinkageError);

        let bad_port = s
            .admit(&AdmitRequest::new("r3", "main", "missing.port", json!({}), 1_001))
            .unwrap_err();
        assert_eq!(bad_port.code, ErrorCode::LinkageError);
        assert_eq!(s.calls.len(), 0);
    }

    #[test]
    fn gate_step3_monotonic_permissions_and_explicit_deny_wins() {
        let mut s = base_session();
        let parent_req = AdmitRequest::new("p1", "main", "model.chat", json!({}), 1_001)
            .with_permissions(Permissions::new(["model.chat", "tool.read"], ["exec.pe"]));
        let parent_receipt = s.admit(&parent_req).unwrap();

        // Child attempts to widen with `tool.write` (not in parent).
        let widen_err = s
            .admit(
                &AdmitRequest::new("c1", "main", "tool.read", json!({"path": "x"}), 1_002)
                    .with_parent(&parent_receipt.call_id)
                    .with_permissions(Permissions::allow_only(["tool.read", "tool.write"])),
            )
            .unwrap_err();
        assert_eq!(widen_err.code, ErrorCode::PermissionDenied);

        // Child attempts to re-enable explicitly denied `exec.pe`.
        let deny_err = s
            .admit(
                &AdmitRequest::new("c2", "main", "exec.pe", json!({"cmd": "run"}), 1_002)
                    .with_parent(&parent_receipt.call_id)
                    .with_permissions(Permissions::allow_only(["exec.pe"])),
            )
            .unwrap_err();
        assert_eq!(deny_err.code, ErrorCode::PermissionDenied);

        // Child narrowing to `tool.read` succeeds.
        let ok = s
            .admit(
                &AdmitRequest::new("c3", "main", "tool.read", json!({"path": "ok"}), 1_002)
                    .with_parent(&parent_receipt.call_id)
                    .with_permissions(Permissions::allow_only(["tool.read"])),
            )
            .unwrap();
        assert_eq!(s.calls[&ok.call_id].permissions.bindings.len(), 1);
    }

    #[test]
    fn gate_step4_state_narrowing_blocks_inactive_and_widening() {
        let mut s = base_session();
        s.open_thread(
            "ro_thread",
            None,
            Some(Permissions::allow_only(["tool.read"])),
            Some(StateScope::new("root/sub", true)),
            1_001,
        )
        .unwrap();

        // Attempt to widen read_only back to writable.
        let err = s
            .admit(
                &AdmitRequest::new("r1", "ro_thread", "tool.read", json!({"path": "a"}), 1_002)
                    .with_state_scope(StateScope::new("root/sub", false)),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::StateNarrowed);

        // Attempt to escape namespace prefix.
        let esc = s
            .admit(
                &AdmitRequest::new("r2", "ro_thread", "tool.read", json!({"path": "a"}), 1_002)
                    .with_state_scope(StateScope::new("other", true)),
            )
            .unwrap_err();
        assert_eq!(esc.code, ErrorCode::StateNarrowed);

        // Disable port accepting calls.
        s.set_port_state("tool.read", false, false, 1_003).unwrap();
        let closed_port = s
            .admit(&AdmitRequest::new("r3", "main", "tool.read", json!({"path": "a"}), 1_004))
            .unwrap_err();
        assert_eq!(closed_port.code, ErrorCode::StateNarrowed);

        // Disable thread accepting calls.
        s.set_thread_state("main", true, false, 1_005).unwrap();
        let closed_thread = s
            .admit(&AdmitRequest::new("r4", "main", "model.chat", json!({}), 1_006))
            .unwrap_err();
        assert_eq!(closed_thread.code, ErrorCode::StateNarrowed);
    }

    #[test]
    fn gate_step5_absolute_deadline_clamping() {
        let mut s = base_session(); // root_deadline = 10_000
        let parent = s
            .admit(
                &AdmitRequest::new("p1", "main", "model.chat", json!({}), 1_000)
                    .with_deadline(5_000),
            )
            .unwrap();
        assert_eq!(s.calls[&parent.call_id].deadline.absolute_ms, 5_000);

        // Child asks for deadline 99_999 -> clamped to parent's 5_000.
        let child = s
            .admit(
                &AdmitRequest::new("c1", "main", "model.chat", json!({}), 1_500)
                    .with_parent(&parent.call_id)
                    .with_deadline(99_999),
            )
            .unwrap();
        assert_eq!(s.calls[&child.call_id].deadline.absolute_ms, 5_000);

        // Child relative timeout extending beyond parent -> clamped to 5_000.
        let child_timeout = s
            .admit(
                &AdmitRequest::new("c2", "main", "model.chat", json!({}), 2_000)
                    .with_parent(&parent.call_id)
                    .with_timeout(10_000),
            )
            .unwrap();
        assert_eq!(s.calls[&child_timeout.call_id].deadline.absolute_ms, 5_000);

        // Shorter timeout wins.
        let shorter = s
            .admit(
                &AdmitRequest::new("c3", "main", "model.chat", json!({}), 2_000)
                    .with_parent(&parent.call_id)
                    .with_timeout(500),
            )
            .unwrap();
        assert_eq!(s.calls[&shorter.call_id].deadline.absolute_ms, 2_500);

        // Deadline in the past rejected.
        let bad = s
            .admit(
                &AdmitRequest::new("c4", "main", "model.chat", json!({}), 2_000)
                    .with_deadline(1_999),
            )
            .unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidDeadline);
    }

    #[test]
    fn gate_step6_budget_exhaustion_and_leaf_only_token_rollup() {
        let perms = Permissions::allow_only(["model.chat"]);
        let mut s = Session::new("bud", "c1", perms, 10_000, 16, 2, 1_000);
        s.register_port(
            Port::new("model.chat", PortKind::Model, "model", true),
            1_000,
        )
        .unwrap();
        s.open_thread("main", None, None, None, 1_000).unwrap();

        let p = s
            .admit(
                &AdmitRequest::new("p", "main", "model.chat", json!({}), 1_000)
                    .with_budget_limit(2)
                    .with_token_limit(500),
            )
            .unwrap();
        assert_eq!(s.budgets["root"].used, 1);

        // Widening budget rejected without consuming.
        let widen = s
            .admit(
                &AdmitRequest::new("w", "main", "model.chat", json!({}), 1_001)
                    .with_parent(&p.call_id)
                    .with_budget_limit(99),
            )
            .unwrap_err();
        assert_eq!(widen.code, ErrorCode::CallBudgetExhausted);
        assert_eq!(s.budgets["root"].used, 1);

        let c = s
            .admit(
                &AdmitRequest::new("c", "main", "model.chat", json!({}), 1_002)
                    .with_parent(&p.call_id),
            )
            .unwrap();
        assert_eq!(s.budgets["root"].used, 2);

        // Next call hits root budget exhaustion.
        let exhausted = s
            .admit(&AdmitRequest::new("e", "main", "model.chat", json!({}), 1_003))
            .unwrap_err();
        assert_eq!(exhausted.code, ErrorCode::CallBudgetExhausted);

        // Leaf records tokens -> rolls up once to parent.
        assert!(
            s.record_token_usage(&c.call_id, TokenUsage::new(120, 80), 1_004)
                .unwrap()
        );
        assert_eq!(s.calls[&c.call_id].token_budget.total_used(), 200);
        assert_eq!(s.calls[&p.call_id].token_budget.total_used(), 200);

        // Re-recording on leaf is ignored (no double-count).
        assert!(
            !s.record_token_usage(&c.call_id, TokenUsage::new(50, 50), 1_005)
                .unwrap()
        );
        // Recording on non-leaf parent is ignored (no double-count).
        assert!(
            !s.record_token_usage(&p.call_id, TokenUsage::new(120, 80), 1_006)
                .unwrap()
        );
        assert_eq!(s.calls[&p.call_id].token_budget.total_used(), 200);
    }

    #[test]
    fn gate_step7_schema_validation_rejects_bad_input_and_output() {
        let mut s = base_session();
        let rev0 = s.revision;

        // Missing required field.
        let missing = s
            .admit(&AdmitRequest::new("r1", "main", "tool.read", json!({}), 1_001))
            .unwrap_err();
        assert_eq!(missing.code, ErrorCode::InvalidCallInput);

        // Wrong field JSON type.
        let wrong_type = s
            .admit(&AdmitRequest::new("r2", "main", "tool.read", json!({"path": 42}), 1_001))
            .unwrap_err();
        assert_eq!(wrong_type.code, ErrorCode::InvalidCallInput);

        // Oversized input.
        let big = "x".repeat(5_000);
        let too_big = s
            .admit(&AdmitRequest::new("r3", "main", "tool.read", json!({"path": big}), 1_001))
            .unwrap_err();
        assert_eq!(too_big.code, ErrorCode::InvalidCallInput);
        assert_eq!(s.revision, rev0);

        // Valid input admits; bad output rejected.
        let ok = s
            .admit(&AdmitRequest::new("r4", "main", "tool.read", json!({"path": "ok.rs"}), 1_002))
            .unwrap();
        s.confirm_dispatch(&ok.call_id, 1_003).unwrap();
        let bad_out = s
            .settle_call(&ok.call_id, Outcome::Ok, Some(json!({"ok": "nope"})), None, 1_004)
            .unwrap_err();
        assert_eq!(bad_out.code, ErrorCode::SchemaMismatch);
        s.settle_call(&ok.call_id, Outcome::Ok, Some(json!({"ok": true})), None, 1_005)
            .unwrap();
        assert_eq!(call_status(&s.calls[&ok.call_id]), CallStatus::Ok);
    }

    #[test]
    fn gate_step9_cancel_and_deadline_before_dispatch_and_running_barrier() {
        let mut s = base_session();
        let r = s
            .admit(&AdmitRequest::new("exec1", "main", "exec.pe", json!({"cmd": "patch"}), 1_000))
            .unwrap();

        // Effectful call CANNOT settle Ok without Running barrier.
        let skip = s
            .settle_call(&r.call_id, Outcome::Ok, Some(json!({})), None, 1_001)
            .unwrap_err();
        assert_eq!(skip.code, ErrorCode::InvalidTransition);

        // Cancel before dispatch blocks confirm_dispatch.
        s.cancel_call(&r.call_id, CancellationReason::Cancelled, 1_002)
            .unwrap();
        let blocked = s.confirm_dispatch(&r.call_id, 1_003).unwrap_err();
        assert_eq!(blocked.code, ErrorCode::CallCancelled);

        // Deadline expired before dispatch blocks confirm_dispatch.
        let r2 = s
            .admit(
                &AdmitRequest::new("exec2", "main", "exec.pe", json!({"cmd": "patch"}), 1_000)
                    .with_deadline(2_000),
            )
            .unwrap();
        let expired = s.confirm_dispatch(&r2.call_id, 2_500).unwrap_err();
        assert_eq!(expired.code, ErrorCode::DeadlineExceeded);
        assert_eq!(
            s.calls[&r2.call_id].cancellation,
            Some(CancellationReason::Deadline)
        );
    }

    #[test]
    fn crash_recovery_unknown_evidence_and_jsonl_replay_roundtrip() {
        let mut s = base_session();
        let eff = s
            .admit(&AdmitRequest::new("e1", "main", "exec.pe", json!({"cmd": "build"}), 1_000))
            .unwrap();
        let prop = s
            .admit(&AdmitRequest::new("p1", "main", "model.chat", json!({"prompt": "hi"}), 1_000))
            .unwrap();

        let eff_permit = s.confirm_dispatch(&eff.call_id, 1_001).unwrap();
        assert!(eff_permit.dispatch_barrier_journaled);
        let prop_permit = s.confirm_dispatch(&prop.call_id, 1_001).unwrap();
        assert!(!prop_permit.dispatch_barrier_journaled);

        let report = s.recover_after_crash(2_000);
        assert_eq!(report.marked_unknown, vec![eff.call_id.clone()]);
        assert_eq!(report.reset_proposals, vec![prop.call_id.clone()]);

        let eff_call = &s.calls[&eff.call_id];
        assert_eq!(eff_call.phase, CallPhase::Settled);
        assert_eq!(eff_call.outcome, Outcome::Unknown);
        assert_eq!(eff_call.release, ReleaseState::Failed);
        assert!(eff_call.is_uncertain());
        assert_eq!(call_status(eff_call), CallStatus::Unknown);

        // Proposals-only safely resets to Admitted without blind-retry of effects.
        assert_eq!(s.calls[&prop.call_id].phase, CallPhase::Admitted);
        assert_eq!(s.calls[&prop.call_id].outcome, Outcome::Pending);

        // Late reconciliation attaches via Event::CallEvidence; outcome stays Unknown.
        s.attach_evidence(
            &eff.call_id,
            EvidenceRecord::new(
                "pe.lookup",
                2_100,
                Outcome::Ok,
                json!({"artifact_sha256": "abc123"}),
            ),
        )
        .unwrap();
        assert_eq!(s.calls[&eff.call_id].outcome, Outcome::Unknown);
        assert_eq!(s.calls[&eff.call_id].evidence.len(), 1);
        assert!(!s.calls[&eff.call_id].is_uncertain());
        assert_eq!(call_status(&s.calls[&eff.call_id]), CallStatus::UnknownReconciled);

        // Execute-phase error on !proposals_only call becomes Outcome::Unknown.
        let eff2 = s
            .admit(&AdmitRequest::new("e2", "main", "exec.pe", json!({"cmd": "run"}), 2_200))
            .unwrap();
        let outcome = s
            .dispatch_with(&eff2.call_id, 2_201, |_| Err("transport dropped".to_owned()))
            .unwrap();
        assert_eq!(outcome, Outcome::Unknown);

        // Cannot attach evidence to non-Unknown call.
        s.confirm_dispatch(&prop.call_id, 2_202).unwrap();
        s.settle_call(&prop.call_id, Outcome::Ok, Some(json!({"ans": 1})), None, 2_203)
            .unwrap();
        let bad_ev = s
            .attach_evidence(
                &prop.call_id,
                EvidenceRecord::new("x", 2_204, Outcome::Ok, json!({})),
            )
            .unwrap_err();
        assert_eq!(bad_ev.code, ErrorCode::InvalidTransition);

        // JSONL serialization + strict replay reproduces identical state.
        let jsonl = s.to_jsonl().unwrap();
        let parsed = events_from_jsonl(&jsonl).unwrap();
        let replayed = replay_events(&parsed).unwrap();
        assert_eq!(replayed.revision, s.revision);
        assert_eq!(replayed.generation, s.generation);
        assert_eq!(replayed.calls, s.calls);
        assert_eq!(replayed.budgets, s.budgets);
        assert_eq!(replayed.receipts, s.receipts);
    }

    #[test]
    fn port_queue_monotonic_read_and_null_payload() {
        let mut port = Port::new("io", PortKind::IoStream, "stream", true);
        port.queue_capacity = 2;
        let p1 = port.write(Value::Null).unwrap();
        let p2 = port.write(json!({"k": "v"})).unwrap();
        assert_eq!((p1, p2), (1, 2));
        assert_eq!(
            port.write(json!(3)).unwrap_err().code,
            ErrorCode::CapacityExceeded
        );
        let r1 = port.read_after(0).unwrap();
        assert!(!r1.done);
        assert_eq!(r1.value, Some(Value::Null));
        let r2 = port.read_after(1).unwrap();
        assert_eq!(r2.value, Some(json!({"k": "v"})));
        assert!(port.read_after(2).is_none());
        port.close_queue();
        assert!(port.read_after(2).unwrap().done);
    }

    #[test]
    fn pattern_router_catalog_and_lanepool_backpressure() {
        assert_eq!(PatternId::ALL.len(), 34);
        assert_eq!(
            select_pattern("use orchestrator-workers to delegate specialists").pattern,
            PatternId::OrchestratorWorkers
        );
        let mr = select_pattern("run analysis-map-reduce over PE chunks");
        assert_eq!(mr.pattern, PatternId::Parallelization);
        assert_eq!(mr.primary_lane, LaneKind::StaticScan);
        let ir = select_pattern("implement-review loop with compile check");
        assert_eq!(ir.pattern, PatternId::EvaluatorOptimizer);
        assert_eq!(ir.primary_lane, LaneKind::HeavyBuild);
        let ivs = select_pattern("inspect-verify-synthesize audit docs");
        assert_eq!(ivs.pattern, PatternId::ChainOfVerification);
        assert_eq!(ivs.primary_lane, LaneKind::Reviewer);
        assert_eq!(
            select_pattern("ReAct tool loop").pattern,
            PatternId::React
        );
        assert_eq!(
            select_pattern("plan-and-solve the task").pattern,
            PatternId::PlanAndSolve
        );
        assert_eq!(
            select_pattern("least-to-most decomposition").pattern,
            PatternId::LeastToMost
        );
        assert_eq!(
            select_pattern("compare CoT and ToT").pattern,
            PatternId::CompositionPatterns
        );

        let cfg = LaneConfig::default();
        assert!(cfg.waiting_limit >= 1_000);
        assert!((8..=24).contains(&cfg.llm_api));
        assert!((12..=24).contains(&cfg.static_scan));
        assert!((2..=4).contains(&cfg.heavy_build));
        assert!((4..=8).contains(&cfg.reviewer));

        let pool = LanePool::new(cfg);
        assert!(pool.try_acquire(LaneKind::HeavyBuild));
        assert!(pool.try_acquire(LaneKind::HeavyBuild));
        assert!(!pool.try_acquire(LaneKind::HeavyBuild));
        assert_eq!(pool.available(LaneKind::HeavyBuild), 0);
        assert!(pool.release(LaneKind::HeavyBuild));
        assert_eq!(pool.available(LaneKind::HeavyBuild), 1);
        {
            let _g = pool.acquire_guard(LaneKind::HeavyBuild).unwrap();
            assert!(!pool.try_acquire(LaneKind::HeavyBuild));
        }
        assert_eq!(pool.in_use(LaneKind::HeavyBuild), 1);
        assert!(pool.release(LaneKind::HeavyBuild));
        assert!(!pool.release(LaneKind::HeavyBuild)); // checked underflow protection
    }

    #[test]
    fn benchmark_1000_waiting_sessions() {
        let count = 1_000usize;
        let perms = Permissions::allow_only(["model.chat", "tool.read"]);
        let mut mgr = SessionManager::with_defaults();
        let start = Instant::now();
        let mut serialized_bytes = 0usize;

        for i in 0..count {
            let sid = mgr
                .create_waiting_session(
                    format!("ws-{i:04}"),
                    format!("cust-{i:04}"),
                    perms.clone(),
                    86_400_000,
                    64,
                    64,
                    1_000 + i as i64,
                )
                .unwrap();
            let s = mgr.get(&sid).unwrap();
            serialized_bytes += s.to_jsonl().unwrap().len();
        }
        let elapsed = start.elapsed();

        assert_eq!(mgr.sessions.len(), count);
        assert_eq!(mgr.waiting_count(), count);
        assert_eq!(mgr.total_events(), count);
        assert_eq!(mgr.lane_pool.in_use(LaneKind::Waiting), count);

        // Verify a sample roundtrip replay.
        let sample_jsonl = mgr.get("ws-0500").unwrap().to_jsonl().unwrap();
        let replayed = replay_events(&events_from_jsonl(&sample_jsonl).unwrap()).unwrap();
        assert_eq!(replayed.id, "ws-0500");

        eprintln!(
            "[subberry bench] {count} waiting sessions admitted & serialized in {:.2} ms (~{} bytes, {} bytes/session)",
            elapsed.as_secs_f64() * 1_000.0,
            serialized_bytes,
            serialized_bytes / count
        );
    }

    #[test]
    fn pattern_router_uses_word_boundaries() {
        let cases = [
            ("reactive UI component", PatternId::React),
            ("apartments and flats", PatternId::Lats),
            ("critical bug fix", PatternId::Critic),
            ("troubleshooting steps", PatternId::Routing),
            ("unparalleled performance", PatternId::Parallelization),
            ("preview of the document", PatternId::EvaluatorOptimizer),
            ("compiler optimization pass", PatternId::CodeAct),
        ];
        for (input, forbidden) in cases {
            assert_ne!(
                select_pattern(input).pattern,
                forbidden,
                "input `{input}` must not falsely match {forbidden:?}"
            );
        }
    }

    #[test]
    fn port_queue_drains_consumed_messages_past_capacity() {
        let mut port = Port::new("io", PortKind::IoStream, "stream", true);
        assert_eq!(port.queue_capacity, DEFAULT_PORT_QUEUE_CAPACITY);

        for i in 1..=200u64 {
            let pos = port.write(json!({ "seq": i })).expect("write should succeed");
            assert_eq!(pos, i);
            let read = port.read_next(i - 1).expect("message should be readable");
            assert_eq!(read.position, Some(i));
            assert_eq!(read.value, Some(json!({ "seq": i })));
            // Also verify explicit drain frees the last slot immediately.
            assert_eq!(port.drain_read(i), 1);
        }
        assert!(port.queue.is_empty());
        assert_eq!(port.next_position, 201);
    }

    #[test]
    fn confirm_dispatch_rechecks_parent_and_port_explicit_denies() {
        let mut s = base_session();
        let parent = s
            .admit(&AdmitRequest::new("parent", "main", "model.chat", json!({}), 1_000))
            .unwrap();
        let child = s
            .admit(
                &AdmitRequest::new("child", "main", "tool.read", json!({"path": "a"}), 1_001)
                    .with_parent(&parent.call_id),
            )
            .unwrap();

        // Cancel parent -> cascades to child and blocks confirm_dispatch on child.
        let used_before = s.budgets["root"].used;
        s.cancel_call(&parent.call_id, CancellationReason::Cancelled, 1_002)
            .unwrap();
        // Idempotent second cancel must succeed without double-refunding.
        let used_after = s.budgets["root"].used;
        assert!(used_after < used_before);
        s.cancel_call(&parent.call_id, CancellationReason::Cancelled, 1_003)
            .unwrap();
        assert_eq!(s.budgets["root"].used, used_after);

        let err = s.confirm_dispatch(&child.call_id, 1_004).unwrap_err();
        assert_eq!(err.code, ErrorCode::CallCancelled);

        // Fresh call blocked when port gains an explicit deny before dispatch.
        let c2 = s
            .admit(&AdmitRequest::new("c2", "main", "tool.read", json!({"path": "b"}), 1_005))
            .unwrap();
        s.ports
            .get_mut("tool.read")
            .unwrap()
            .permissions
            .explicit_denies
            .insert("tool.read".to_owned());
        let deny_err = s.confirm_dispatch(&c2.call_id, 1_006).unwrap_err();
        assert_eq!(deny_err.code, ErrorCode::PermissionDenied);

        // Replay preserves exact budget and cancellation state.
        let jsonl = s.to_jsonl().unwrap();
        let replayed = replay_events(&events_from_jsonl(&jsonl).unwrap()).unwrap();
        assert_eq!(replayed.budgets, s.budgets);
        assert_eq!(replayed.calls, s.calls);
    }
}
