//! Closed-catalog A2UI v0.9.1 protocol validator, generative surface builders,
//! and self-contained single-viewer HTML renderer for Sub Nano Rust.
//!
//! Strictly pure Rust (`serde`, `serde_json`, `std`), zero `unsafe`, zero JS/Python runtime.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Required A2UI wire version per Berry / SubBerry spec.
pub const A2UI_VERSION: &str = "v0.9.1";

/// Built-in closed forms/display catalog ID.
pub const FORMS_CATALOG_ID: &str = "urn:berry:a2ui:forms:1";

/// Hard protocol & catalog limits from `A2UI-SPEC.md`.
pub const MAX_TOTAL_BYTES: usize = 262_144;
pub const MAX_MESSAGES: usize = 256;
pub const MAX_COMPONENTS_PER_SURFACE: usize = 256;
pub const MAX_SURFACE_ID_LEN: usize = 128;
pub const MAX_COMPONENT_ID_LEN: usize = 128;
pub const MAX_CHILDREN: usize = 256;
pub const MAX_STRING_LITERAL_LEN: usize = 16_000;
pub const MAX_POINTER_LEN: usize = 512;
pub const MAX_POINTER_DEPTH: usize = 32;
pub const MAX_DFS_NODES: usize = 1_024;
pub const MAX_TREE_DEPTH: usize = 32;
pub const MAX_DATA_MODEL_NODES: usize = 1_024;
pub const MAX_DATA_MODEL_DEPTH: usize = 32;
pub const MAX_ACTION_NAME_LEN: usize = 128;
pub const MAX_ACTION_CONTEXT_ENTRIES: usize = 32;
pub const MIN_CHOICE_OPTIONS: usize = 1;
pub const MAX_CHOICE_OPTIONS: usize = 64;
pub const MAX_CHOICE_VALUE_LEN: usize = 256;

const LEGACY_OPERATIONS: &[&str] = &["componentUpdate", "dataModelUpdate", "beginRendering"];
const SERVER_OPERATIONS: &[&str] = &[
    "createSurface",
    "updateComponents",
    "updateDataModel",
    "deleteSurface",
];
const CLIENT_OPERATIONS: &[&str] = &["action", "error"];

/// Typed validation and state-machine errors for A2UI v0.9.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum A2uiError {
    InvalidUtf8(String),
    InvalidJson(String),
    TotalBytesExceeded {
        attempted: usize,
        limit: usize,
    },
    MessageLimitExceeded {
        limit: usize,
    },
    UnsupportedVersion {
        found: Option<String>,
    },
    InvalidEnvelope(String),
    LegacyOperation(String),
    UnknownField {
        context: String,
        field: String,
    },
    InvalidSurfaceId(String),
    InvalidCatalogId(String),
    SurfaceAlreadyExists(String),
    SurfaceNotFound(String),
    CreateSurfaceMustBeFirst,
    ComponentLimitExceeded {
        count: usize,
        limit: usize,
    },
    InvalidComponentId(String),
    DuplicateComponentId(String),
    MissingRootComponent,
    UnresolvedComponentRef {
        from: String,
        target: String,
    },
    ComponentCycle {
        component_id: String,
    },
    InvalidButtonDescendant {
        button_id: String,
        child_id: String,
        component: String,
    },
    TreeDepthExceeded {
        limit: usize,
    },
    TreeNodeLimitExceeded {
        limit: usize,
    },
    DataModelDepthExceeded {
        limit: usize,
    },
    DataModelNodeLimitExceeded {
        limit: usize,
    },
    InvalidPointer {
        path: String,
        reason: String,
    },
    RootDeletionForbidden,
    DataModelUpdateFailed(String),
    InvalidStringLength {
        field: String,
        len: usize,
        limit: usize,
    },
    InvalidChildrenCount {
        component_id: String,
        count: usize,
        limit: usize,
    },
    InvalidActionName(String),
    ActionContextLimitExceeded {
        count: usize,
        limit: usize,
    },
    InvalidChoiceOptions(String),
    InvalidTheme(String),
    InvalidDataBindingType {
        component_id: String,
        expected: &'static str,
        found: String,
    },
    ActionValidationFailed(String),
}

impl fmt::Display for A2uiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8(msg) => write!(f, "invalid UTF-8: {msg}"),
            Self::InvalidJson(msg) => write!(f, "invalid JSON: {msg}"),
            Self::TotalBytesExceeded { attempted, limit } => {
                write!(f, "total byte cap exceeded: {attempted} > {limit}")
            }
            Self::MessageLimitExceeded { limit } => {
                write!(f, "message limit exceeded: max {limit} messages")
            }
            Self::UnsupportedVersion { found } => match found {
                Some(v) => write!(f, "unsupported A2UI version '{v}'; expected '{A2UI_VERSION}'"),
                None => write!(f, "missing required 'version': '{A2UI_VERSION}'"),
            },
            Self::InvalidEnvelope(msg) => write!(f, "invalid A2UI envelope: {msg}"),
            Self::LegacyOperation(op) => {
                write!(f, "legacy A2UI operation '{op}' is explicitly rejected")
            }
            Self::UnknownField { context, field } => {
                write!(f, "unknown field '{field}' in {context}")
            }
            Self::InvalidSurfaceId(msg) => write!(f, "invalid surfaceId: {msg}"),
            Self::InvalidCatalogId(id) => write!(f, "unsupported catalogId: '{id}'"),
            Self::SurfaceAlreadyExists(id) => {
                write!(
                    f,
                    "surface '{id}' already exists; delete before recreating"
                )
            }
            Self::SurfaceNotFound(id) => write!(f, "surface '{id}' does not exist"),
            Self::CreateSurfaceMustBeFirst => {
                write!(f, "createSurface must be the first message in a document")
            }
            Self::ComponentLimitExceeded { count, limit } => {
                write!(f, "component count {count} exceeds limit {limit}")
            }
            Self::InvalidComponentId(msg) => write!(f, "invalid component id: {msg}"),
            Self::DuplicateComponentId(id) => {
                write!(f, "duplicate component id '{id}' in updateComponents")
            }
            Self::MissingRootComponent => write!(f, "surface snapshot missing 'root' component"),
            Self::UnresolvedComponentRef { from, target } => {
                write!(
                    f,
                    "component '{from}' references missing component '{target}'"
                )
            }
            Self::ComponentCycle { component_id } => {
                write!(f, "component cycle detected at '{component_id}'")
            }
            Self::InvalidButtonDescendant {
                button_id,
                child_id,
                component,
            } => write!(
                f,
                "button '{button_id}' may only contain Text descendants; found '{child_id}' ({component})"
            ),
            Self::TreeDepthExceeded { limit } => {
                write!(f, "rendered tree depth must be < {limit}")
            }
            Self::TreeNodeLimitExceeded { limit } => {
                write!(f, "rendered tree DFS visited nodes exceeded {limit}")
            }
            Self::DataModelDepthExceeded { limit } => {
                write!(f, "data model nesting depth must be < {limit}")
            }
            Self::DataModelNodeLimitExceeded { limit } => {
                write!(f, "data model node count exceeded {limit}")
            }
            Self::InvalidPointer { path, reason } => {
                write!(f, "invalid RFC 6901 JSON Pointer '{path}': {reason}")
            }
            Self::RootDeletionForbidden => {
                write!(f, "root data model deletion ('/' without value) is forbidden")
            }
            Self::DataModelUpdateFailed(msg) => write!(f, "data model update failed: {msg}"),
            Self::InvalidStringLength { field, len, limit } => {
                write!(f, "field '{field}' length {len} exceeds limit {limit}")
            }
            Self::InvalidChildrenCount {
                component_id,
                count,
                limit,
            } => write!(
                f,
                "component '{component_id}' children count {count} exceeds limit {limit}"
            ),
            Self::InvalidActionName(name) => write!(f, "invalid action event name '{name}'"),
            Self::ActionContextLimitExceeded { count, limit } => {
                write!(f, "action context entry count {count} exceeds limit {limit}")
            }
            Self::InvalidChoiceOptions(msg) => write!(f, "invalid ChoicePicker options: {msg}"),
            Self::InvalidTheme(msg) => write!(f, "invalid theme: {msg}"),
            Self::InvalidDataBindingType {
                component_id,
                expected,
                found,
            } => write!(
                f,
                "component '{component_id}' data binding expected {expected}, found {found}"
            ),
            Self::ActionValidationFailed(msg) => write!(f, "action validation failed: {msg}"),
        }
    }
}

impl std::error::Error for A2uiError {}

// ---------------------------------------------------------------------------
// RFC 6901 JSON Pointer validation, resolution & mutation
// ---------------------------------------------------------------------------

/// Validates and parses an RFC 6901 JSON Pointer under A2UI limits:
/// - length `<= 512` chars
/// - must begin with `'/'`
/// - depth `<= 32` segments (`"/"` has depth 0)
/// - only `~0` (`~`) and `~1` (`/`) escapes permitted
pub fn parse_json_pointer(path: &str) -> Result<Vec<String>, A2uiError> {
    let char_len = path.chars().count();
    if char_len > MAX_POINTER_LEN {
        return Err(A2uiError::InvalidPointer {
            path: path.to_owned(),
            reason: format!("length {char_len} exceeds max {MAX_POINTER_LEN}"),
        });
    }
    if !path.starts_with('/') {
        return Err(A2uiError::InvalidPointer {
            path: path.to_owned(),
            reason: "must start with '/'".to_owned(),
        });
    }
    if path == "/" {
        return Ok(Vec::new());
    }

    let raw_segments: Vec<&str> = path[1..].split('/').collect();
    if raw_segments.len() > MAX_POINTER_DEPTH {
        return Err(A2uiError::InvalidPointer {
            path: path.to_owned(),
            reason: format!(
                "depth {} exceeds max {MAX_POINTER_DEPTH}",
                raw_segments.len()
            ),
        });
    }

    let mut segments = Vec::with_capacity(raw_segments.len());
    for raw in raw_segments {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' {
                match chars.next() {
                    Some('0') => out.push('~'),
                    Some('1') => out.push('/'),
                    Some(other) => {
                        return Err(A2uiError::InvalidPointer {
                            path: path.to_owned(),
                            reason: format!("invalid escape '~{other}'"),
                        });
                    }
                    None => {
                        return Err(A2uiError::InvalidPointer {
                            path: path.to_owned(),
                            reason: "trailing '~' escape".to_owned(),
                        });
                    }
                }
            } else {
                out.push(ch);
            }
        }
        segments.push(out);
    }

    Ok(segments)
}

fn parse_canonical_array_index(seg: &str) -> Option<usize> {
    if seg == "0" {
        return Some(0);
    }
    if seg.is_empty() || seg.starts_with('0') || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seg.parse::<usize>().ok()
}

fn resolve_pointer<'a>(root: &'a Value, path: &str) -> Result<Option<&'a Value>, A2uiError> {
    let segments = parse_json_pointer(path)?;
    let mut cur = root;
    for seg in segments {
        match cur {
            Value::Object(map) => match map.get(&seg) {
                Some(next) => cur = next,
                None => return Ok(None),
            },
            Value::Array(arr) => match parse_canonical_array_index(&seg) {
                Some(idx) if idx < arr.len() => cur = &arr[idx],
                _ => return Ok(None),
            },
            _ => return Ok(None),
        }
    }
    Ok(Some(cur))
}

fn validate_value_limits(value: &Value) -> Result<(), A2uiError> {
    let mut visited = 0usize;
    let mut stack = vec![(value, 0usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= MAX_DATA_MODEL_DEPTH {
            return Err(A2uiError::DataModelDepthExceeded {
                limit: MAX_DATA_MODEL_DEPTH,
            });
        }
        visited += 1;
        if visited > MAX_DATA_MODEL_NODES {
            return Err(A2uiError::DataModelNodeLimitExceeded {
                limit: MAX_DATA_MODEL_NODES,
            });
        }
        match node {
            Value::Object(map) => {
                for v in map.values() {
                    stack.push((v, depth + 1));
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    stack.push((v, depth + 1));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_data_model_update(
    root: &mut Value,
    path: &str,
    update: &DataModelUpdateValue,
) -> Result<(), A2uiError> {
    let segments = parse_json_pointer(path)?;
    if segments.is_empty() {
        return match update {
            DataModelUpdateValue::Delete => Err(A2uiError::RootDeletionForbidden),
            DataModelUpdateValue::Set(val) => {
                validate_value_limits(val)?;
                if !val.is_object() {
                    return Err(A2uiError::DataModelUpdateFailed(
                        "root data model value must be a JSON object".to_owned(),
                    ));
                }
                *root = val.clone();
                Ok(())
            }
        };
    }

    if let DataModelUpdateValue::Set(val) = update {
        validate_value_limits(val)?;
    }

    // Clone to guarantee atomic failure (never leave half-mutated model).
    let mut next_root = root.clone();
    let mut cur = &mut next_root;
    let last_idx = segments.len() - 1;

    for seg in &segments[..last_idx] {
        match cur {
            Value::Object(map) => {
                cur = map
                    .entry(seg.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
            }
            Value::Array(arr) => {
                let idx = parse_canonical_array_index(seg).ok_or_else(|| {
                    A2uiError::DataModelUpdateFailed(format!("invalid array index '{seg}'"))
                })?;
                if idx >= arr.len() {
                    return Err(A2uiError::DataModelUpdateFailed(format!(
                        "sparse array traversal at index {idx} (len {})",
                        arr.len()
                    )));
                }
                cur = &mut arr[idx];
            }
            _ => {
                return Err(A2uiError::DataModelUpdateFailed(format!(
                    "cannot traverse through non-container at segment '{seg}'"
                )));
            }
        }
    }

    let leaf = &segments[last_idx];
    match (cur, update) {
        (Value::Object(map), DataModelUpdateValue::Set(val)) => {
            map.insert(leaf.clone(), val.clone());
        }
        (Value::Object(map), DataModelUpdateValue::Delete) => {
            map.remove(leaf);
        }
        (Value::Array(_), DataModelUpdateValue::Delete) => {
            return Err(A2uiError::DataModelUpdateFailed(
                "array deletions are rejected".to_owned(),
            ));
        }
        (Value::Array(arr), DataModelUpdateValue::Set(val)) => {
            let idx = parse_canonical_array_index(leaf).ok_or_else(|| {
                A2uiError::DataModelUpdateFailed(format!("invalid array index '{leaf}'"))
            })?;
            if idx > arr.len() {
                return Err(A2uiError::DataModelUpdateFailed(format!(
                    "sparse array update at index {idx} (len {})",
                    arr.len()
                )));
            }
            if idx == arr.len() {
                arr.push(val.clone());
            } else {
                arr[idx] = val.clone();
            }
        }
        _ => {
            return Err(A2uiError::DataModelUpdateFailed(format!(
                "cannot set/delete key '{leaf}' on non-container value"
            )));
        }
    }

    validate_value_limits(&next_root)?;
    *root = next_root;
    Ok(())
}

// ---------------------------------------------------------------------------
// Primitive validators
// ---------------------------------------------------------------------------

fn validate_surface_id(id: &str) -> Result<(), A2uiError> {
    let len = id.chars().count();
    if id.is_empty() || id.trim().is_empty() {
        return Err(A2uiError::InvalidSurfaceId("must be non-empty".to_owned()));
    }
    if len > MAX_SURFACE_ID_LEN {
        return Err(A2uiError::InvalidSurfaceId(format!(
            "length {len} exceeds max {MAX_SURFACE_ID_LEN}"
        )));
    }
    if id.chars().any(|c| c.is_control()) {
        return Err(A2uiError::InvalidSurfaceId(
            "must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

fn validate_component_id(id: &str) -> Result<(), A2uiError> {
    let len = id.chars().count();
    if id.is_empty() || id.trim().is_empty() {
        return Err(A2uiError::InvalidComponentId(
            "must be non-empty".to_owned(),
        ));
    }
    if len > MAX_COMPONENT_ID_LEN {
        return Err(A2uiError::InvalidComponentId(format!(
            "length {len} exceeds max {MAX_COMPONENT_ID_LEN}"
        )));
    }
    Ok(())
}

fn validate_string_literal(field: &str, value: &str) -> Result<(), A2uiError> {
    let len = value.chars().count();
    if len > MAX_STRING_LITERAL_LEN {
        return Err(A2uiError::InvalidStringLength {
            field: field.to_owned(),
            len,
            limit: MAX_STRING_LITERAL_LEN,
        });
    }
    Ok(())
}

fn validate_action_name(name: &str) -> Result<(), A2uiError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_ACTION_NAME_LEN {
        return Err(A2uiError::InvalidActionName(name.to_owned()));
    }
    if !bytes[0].is_ascii_alphabetic() {
        return Err(A2uiError::InvalidActionName(name.to_owned()));
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Err(A2uiError::InvalidActionName(name.to_owned()));
    }
    Ok(())
}

fn validate_string_or_path(field: &str, value: &StringOrPath) -> Result<(), A2uiError> {
    match value {
        StringOrPath::Literal(s) => validate_string_literal(field, s),
        StringOrPath::Path(p) => {
            parse_json_pointer(&p.path)?;
            Ok(())
        }
    }
}

fn validate_iso_timestamp(ts: &str) -> Result<(), A2uiError> {
    // RFC 3339 date-time validation (calendar bounds + required timezone) without extra deps.
    let err = || A2uiError::InvalidEnvelope(format!("invalid ISO 8601 timestamp '{ts}'"));
    let b = ts.as_bytes();
    if b.len() < 20 {
        return Err(err());
    }
    let digit_positions = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if !digit_positions.iter().all(|&i| b[i].is_ascii_digit())
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return Err(err());
    }
    let parse_num = |start: usize, end: usize| -> u32 {
        b[start..end]
            .iter()
            .fold(0u32, |acc, &ch| acc * 10 + u32::from(ch - b'0'))
    };
    let year = parse_num(0, 4);
    let month = parse_num(5, 7);
    let day = parse_num(8, 10);
    let hour = parse_num(11, 13);
    let minute = parse_num(14, 16);
    let second = parse_num(17, 19);

    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(err());
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return Err(err()),
    };
    if !(1..=max_day).contains(&day) {
        return Err(err());
    }

    let mut pos = 19;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == frac_start {
            return Err(err());
        }
    }
    match &b[pos..] {
        [b'Z'] => Ok(()),
        [sign, h1, h2, b':', m1, m2]
            if matches!(*sign, b'+' | b'-')
                && h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit() =>
        {
            let tz_hour = u32::from(h1 - b'0') * 10 + u32::from(h2 - b'0');
            let tz_min = u32::from(m1 - b'0') * 10 + u32::from(m2 - b'0');
            if tz_hour <= 23 && tz_min <= 59 {
                Ok(())
            } else {
                Err(err())
            }
        }
        _ => Err(err()),
    }
}

fn json_type_name(val: &Value) -> &'static str {
    match val {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

// ---------------------------------------------------------------------------
// Closed-catalog A2UI v0.9.1 schema types
// ---------------------------------------------------------------------------

/// Binding reference to a surface data-model RFC 6901 JSON Pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathBinding {
    pub path: String,
}

/// Property value that is either a literal string or a `{ "path": "..." }` binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StringOrPath {
    Literal(String),
    Path(PathBinding),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextVariant {
    #[serde(rename = "h1")]
    H1,
    #[serde(rename = "h2")]
    H2,
    #[serde(rename = "h3")]
    H3,
    #[serde(rename = "h4")]
    H4,
    #[serde(rename = "h5")]
    H5,
    #[serde(rename = "caption")]
    Caption,
    #[serde(rename = "body")]
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextFieldVariant {
    #[serde(rename = "shortText")]
    ShortText,
    #[serde(rename = "longText")]
    LongText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChoicePickerVariant {
    #[serde(rename = "mutuallyExclusive")]
    MutuallyExclusive,
    #[serde(rename = "multipleSelection")]
    MultipleSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChoiceOption {
    pub label: StringOrPath,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonVariant {
    #[serde(rename = "default")]
    Default,
    #[serde(rename = "primary")]
    Primary,
    #[serde(rename = "borderless")]
    Borderless,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ActionContextValue {
    // Keep Array before Path because serde_json allows a 1-element JSON array to deserialize
    // into a single-field struct (PathBinding) via visit_seq.
    Array(Vec<String>),
    Path(PathBinding),
    String(String),
    Bool(bool),
    Number(Number),
    Null,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionEvent {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<BTreeMap<String, ActionContextValue>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ButtonAction {
    pub event: ActionEvent,
}

/// Closed catalog of allowed components in `urn:berry:a2ui:forms:1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "component", deny_unknown_fields)]
pub enum Component {
    Text {
        id: String,
        text: StringOrPath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<TextVariant>,
    },
    Column {
        id: String,
        children: Vec<String>,
    },
    Row {
        id: String,
        children: Vec<String>,
    },
    Card {
        id: String,
        child: String,
    },
    Divider {
        id: String,
    },
    TextField {
        id: String,
        label: StringOrPath,
        value: PathBinding,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<TextFieldVariant>,
    },
    CheckBox {
        id: String,
        label: StringOrPath,
        value: PathBinding,
    },
    ChoicePicker {
        id: String,
        value: PathBinding,
        variant: ChoicePickerVariant,
        options: Vec<ChoiceOption>,
    },
    Button {
        id: String,
        child: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<ButtonVariant>,
        action: ButtonAction,
    },
}

impl Component {
    pub fn id(&self) -> &str {
        match self {
            Self::Text { id, .. }
            | Self::Column { id, .. }
            | Self::Row { id, .. }
            | Self::Card { id, .. }
            | Self::Divider { id }
            | Self::TextField { id, .. }
            | Self::CheckBox { id, .. }
            | Self::ChoicePicker { id, .. }
            | Self::Button { id, .. } => id,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "Text",
            Self::Column { .. } => "Column",
            Self::Row { .. } => "Row",
            Self::Card { .. } => "Card",
            Self::Divider { .. } => "Divider",
            Self::TextField { .. } => "TextField",
            Self::CheckBox { .. } => "CheckBox",
            Self::ChoicePicker { .. } => "ChoicePicker",
            Self::Button { .. } => "Button",
        }
    }

    fn child_ids(&self) -> Vec<&str> {
        match self {
            Self::Column { children, .. } | Self::Row { children, .. } => {
                children.iter().map(String::as_str).collect()
            }
            Self::Card { child, .. } | Self::Button { child, .. } => vec![child.as_str()],
            Self::Text { .. }
            | Self::Divider { .. }
            | Self::TextField { .. }
            | Self::CheckBox { .. }
            | Self::ChoicePicker { .. } => Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), A2uiError> {
        validate_component_id(self.id())?;
        match self {
            Self::Text { text, .. } => validate_string_or_path("text", text),
            Self::Column { id, children } | Self::Row { id, children } => {
                if children.len() > MAX_CHILDREN {
                    return Err(A2uiError::InvalidChildrenCount {
                        component_id: id.clone(),
                        count: children.len(),
                        limit: MAX_CHILDREN,
                    });
                }
                for child in children {
                    validate_component_id(child)?;
                }
                Ok(())
            }
            Self::Card { child, .. } => validate_component_id(child),
            Self::Divider { .. } => Ok(()),
            Self::TextField { label, value, .. } | Self::CheckBox { label, value, .. } => {
                validate_string_or_path("label", label)?;
                parse_json_pointer(&value.path)?;
                Ok(())
            }
            Self::ChoicePicker { value, options, .. } => {
                parse_json_pointer(&value.path)?;
                if options.len() < MIN_CHOICE_OPTIONS || options.len() > MAX_CHOICE_OPTIONS {
                    return Err(A2uiError::InvalidChoiceOptions(format!(
                        "expected {MIN_CHOICE_OPTIONS}..={MAX_CHOICE_OPTIONS} options, got {}",
                        options.len()
                    )));
                }
                let mut seen = BTreeSet::new();
                for opt in options {
                    validate_string_or_path("option.label", &opt.label)?;
                    let vlen = opt.value.chars().count();
                    if opt.value.is_empty() || vlen > MAX_CHOICE_VALUE_LEN {
                        return Err(A2uiError::InvalidChoiceOptions(format!(
                            "option value length {vlen} must be in 1..={MAX_CHOICE_VALUE_LEN}"
                        )));
                    }
                    if !seen.insert(opt.value.as_str()) {
                        return Err(A2uiError::InvalidChoiceOptions(format!(
                            "duplicate option value '{}'",
                            opt.value
                        )));
                    }
                }
                Ok(())
            }
            Self::Button { child, action, .. } => {
                validate_component_id(child)?;
                validate_action_name(&action.event.name)?;
                if let Some(ctx) = &action.event.context {
                    if ctx.len() > MAX_ACTION_CONTEXT_ENTRIES {
                        return Err(A2uiError::ActionContextLimitExceeded {
                            count: ctx.len(),
                            limit: MAX_ACTION_CONTEXT_ENTRIES,
                        });
                    }
                    for (k, v) in ctx {
                        validate_string_literal("action.context.key", k)?;
                        match v {
                            ActionContextValue::Path(p) => {
                                parse_json_pointer(&p.path)?;
                            }
                            ActionContextValue::Array(items) => {
                                if items.len() > MAX_CHOICE_OPTIONS {
                                    return Err(A2uiError::InvalidEnvelope(format!(
                                        "action.context array has {} entries (max {MAX_CHOICE_OPTIONS})",
                                        items.len()
                                    )));
                                }
                                for item in items {
                                    validate_string_literal("action.context.value", item)?;
                                }
                            }
                            ActionContextValue::String(s) => {
                                validate_string_literal("action.context.value", s)?;
                            }
                            ActionContextValue::Bool(_)
                            | ActionContextValue::Number(_)
                            | ActionContextValue::Null => {}
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Server -> Client and Client -> Server messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSurfacePayload {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    #[serde(rename = "catalogId")]
    pub catalog_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Map<String, Value>>,
    #[serde(rename = "sendDataModel", default, skip_serializing_if = "Option::is_none")]
    pub send_data_model: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateComponentsPayload {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    pub components: Vec<Component>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataModelUpdateValue {
    Set(Value),
    Delete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateDataModelPayload {
    pub surface_id: String,
    pub path: String,
    pub value: DataModelUpdateValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSurfacePayload {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    CreateSurface(CreateSurfacePayload),
    UpdateComponents(UpdateComponentsPayload),
    UpdateDataModel(UpdateDataModelPayload),
    DeleteSurface(DeleteSurfacePayload),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientActionPayload {
    pub name: String,
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    #[serde(rename = "sourceComponentId")]
    pub source_component_id: String,
    pub timestamp: String,
    pub context: BTreeMap<String, ActionContextValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientErrorPayload {
    ValidationFailed {
        surface_id: String,
        path: String,
        message: String,
    },
    Generic {
        code: String,
        surface_id: String,
        message: String,
        extra: Map<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientMessage {
    Action(ClientActionPayload),
    Error(ClientErrorPayload),
}

fn check_envelope_header(
    obj: &Map<String, Value>,
    allowed_ops: &[&str],
    context: &str,
) -> Result<String, A2uiError> {
    for key in obj.keys() {
        if LEGACY_OPERATIONS.contains(&key.as_str()) {
            return Err(A2uiError::LegacyOperation(key.clone()));
        }
    }

    match obj.get("version") {
        Some(Value::String(v)) if v == A2UI_VERSION => {}
        Some(Value::String(v)) => {
            return Err(A2uiError::UnsupportedVersion {
                found: Some(v.clone()),
            });
        }
        Some(other) => {
            return Err(A2uiError::UnsupportedVersion {
                found: Some(other.to_string()),
            });
        }
        None => return Err(A2uiError::UnsupportedVersion { found: None }),
    }

    let mut found_op: Option<String> = None;
    for key in obj.keys() {
        if key == "version" {
            continue;
        }
        if !allowed_ops.contains(&key.as_str()) {
            return Err(A2uiError::UnknownField {
                context: context.to_owned(),
                field: key.clone(),
            });
        }
        if found_op.is_some() {
            return Err(A2uiError::InvalidEnvelope(
                "envelope must contain exactly one operation key".to_owned(),
            ));
        }
        found_op = Some(key.clone());
    }

    found_op.ok_or_else(|| {
        A2uiError::InvalidEnvelope("envelope missing operation key".to_owned())
    })
}

/// Parses and validates a single A2UI `v0.9.1` Server -> Client JSON message.
pub fn parse_server_message(raw_json: &str) -> Result<ServerMessage, A2uiError> {
    if raw_json.len() > MAX_TOTAL_BYTES {
        return Err(A2uiError::TotalBytesExceeded {
            attempted: raw_json.len(),
            limit: MAX_TOTAL_BYTES,
        });
    }
    let val: Value =
        serde_json::from_str(raw_json).map_err(|e| A2uiError::InvalidJson(e.to_string()))?;
    let obj = val
        .as_object()
        .ok_or_else(|| A2uiError::InvalidEnvelope("message must be a JSON object".to_owned()))?;

    let op = check_envelope_header(obj, SERVER_OPERATIONS, "server envelope")?;
    let payload_val = &obj[&op];

    match op.as_str() {
        "createSurface" => {
            let payload: CreateSurfacePayload = serde_json::from_value(payload_val.clone())
                .map_err(|e| A2uiError::InvalidEnvelope(format!("createSurface: {e}")))?;
            validate_surface_id(&payload.surface_id)?;
            if payload.catalog_id != FORMS_CATALOG_ID {
                return Err(A2uiError::InvalidCatalogId(payload.catalog_id));
            }
            if let Some(theme) = &payload.theme
                && !theme.is_empty()
            {
                return Err(A2uiError::InvalidTheme(
                    "theme object must be empty in urn:berry:a2ui:forms:1".to_owned(),
                ));
            }
            Ok(ServerMessage::CreateSurface(payload))
        }
        "updateComponents" => {
            let payload: UpdateComponentsPayload = serde_json::from_value(payload_val.clone())
                .map_err(|e| A2uiError::InvalidEnvelope(format!("updateComponents: {e}")))?;
            validate_surface_id(&payload.surface_id)?;
            if payload.components.is_empty() {
                return Err(A2uiError::InvalidEnvelope(
                    "updateComponents.components must be non-empty".to_owned(),
                ));
            }
            if payload.components.len() > MAX_COMPONENTS_PER_SURFACE {
                return Err(A2uiError::ComponentLimitExceeded {
                    count: payload.components.len(),
                    limit: MAX_COMPONENTS_PER_SURFACE,
                });
            }
            let mut seen = BTreeSet::new();
            for comp in &payload.components {
                comp.validate()?;
                if !seen.insert(comp.id()) {
                    return Err(A2uiError::DuplicateComponentId(comp.id().to_owned()));
                }
            }
            Ok(ServerMessage::UpdateComponents(payload))
        }
        "updateDataModel" => {
            let p_obj = payload_val.as_object().ok_or_else(|| {
                A2uiError::InvalidEnvelope("updateDataModel must be a JSON object".to_owned())
            })?;
            for key in p_obj.keys() {
                if !matches!(key.as_str(), "surfaceId" | "path" | "value") {
                    return Err(A2uiError::UnknownField {
                        context: "updateDataModel".to_owned(),
                        field: key.clone(),
                    });
                }
            }
            let surface_id = p_obj
                .get("surfaceId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    A2uiError::InvalidEnvelope(
                        "updateDataModel missing string 'surfaceId'".to_owned(),
                    )
                })?
                .to_owned();
            validate_surface_id(&surface_id)?;

            let path = match p_obj.get("path") {
                Some(Value::String(s)) => s.clone(),
                Some(_) => {
                    return Err(A2uiError::InvalidEnvelope(
                        "updateDataModel.path must be a string".to_owned(),
                    ));
                }
                None => "/".to_owned(),
            };
            parse_json_pointer(&path)?;

            let value = if let Some(v) = p_obj.get("value") {
                validate_value_limits(v)?;
                DataModelUpdateValue::Set(v.clone())
            } else {
                if path == "/" {
                    return Err(A2uiError::RootDeletionForbidden);
                }
                DataModelUpdateValue::Delete
            };

            Ok(ServerMessage::UpdateDataModel(UpdateDataModelPayload {
                surface_id,
                path,
                value,
            }))
        }
        "deleteSurface" => {
            let payload: DeleteSurfacePayload = serde_json::from_value(payload_val.clone())
                .map_err(|e| A2uiError::InvalidEnvelope(format!("deleteSurface: {e}")))?;
            validate_surface_id(&payload.surface_id)?;
            Ok(ServerMessage::DeleteSurface(payload))
        }
        other => Err(A2uiError::InvalidEnvelope(format!(
            "unexpected operation '{other}'"
        ))),
    }
}

/// Parses and validates a single A2UI `v0.9.1` Client -> Server JSON message.
pub fn parse_client_message(raw_json: &str) -> Result<ClientMessage, A2uiError> {
    if raw_json.len() > MAX_TOTAL_BYTES {
        return Err(A2uiError::TotalBytesExceeded {
            attempted: raw_json.len(),
            limit: MAX_TOTAL_BYTES,
        });
    }
    let val: Value =
        serde_json::from_str(raw_json).map_err(|e| A2uiError::InvalidJson(e.to_string()))?;
    let obj = val
        .as_object()
        .ok_or_else(|| A2uiError::InvalidEnvelope("message must be a JSON object".to_owned()))?;

    let op = check_envelope_header(obj, CLIENT_OPERATIONS, "client envelope")?;
    let payload_val = &obj[&op];

    match op.as_str() {
        "action" => {
            let payload: ClientActionPayload = serde_json::from_value(payload_val.clone())
                .map_err(|e| A2uiError::InvalidEnvelope(format!("action: {e}")))?;
            validate_action_name(&payload.name)?;
            validate_surface_id(&payload.surface_id)?;
            validate_component_id(&payload.source_component_id)?;
            validate_iso_timestamp(&payload.timestamp)?;
            if payload.context.len() > MAX_ACTION_CONTEXT_ENTRIES {
                return Err(A2uiError::ActionContextLimitExceeded {
                    count: payload.context.len(),
                    limit: MAX_ACTION_CONTEXT_ENTRIES,
                });
            }
            for (k, v) in &payload.context {
                validate_string_literal("action.context.key", k)?;
                match v {
                    ActionContextValue::String(s) => {
                        validate_string_literal("action.context.value", s)?;
                    }
                    ActionContextValue::Path(p) => {
                        parse_json_pointer(&p.path)?;
                    }
                    ActionContextValue::Array(items) => {
                        if items.len() > MAX_CHOICE_OPTIONS {
                            return Err(A2uiError::InvalidEnvelope(format!(
                                "action.context array has {} entries (max {MAX_CHOICE_OPTIONS})",
                                items.len()
                            )));
                        }
                        for item in items {
                            validate_string_literal("action.context.value", item)?;
                        }
                    }
                    ActionContextValue::Bool(_)
                    | ActionContextValue::Number(_)
                    | ActionContextValue::Null => {}
                }
            }
            Ok(ClientMessage::Action(payload))
        }
        "error" => {
            let e_obj = payload_val.as_object().ok_or_else(|| {
                A2uiError::InvalidEnvelope("error must be a JSON object".to_owned())
            })?;
            let code = e_obj
                .get("code")
                .and_then(Value::as_str)
                .ok_or_else(|| A2uiError::InvalidEnvelope("error missing string 'code'".to_owned()))?
                .to_owned();
            let surface_id = e_obj
                .get("surfaceId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    A2uiError::InvalidEnvelope("error missing string 'surfaceId'".to_owned())
                })?
                .to_owned();
            validate_surface_id(&surface_id)?;
            let message = e_obj
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    A2uiError::InvalidEnvelope("error missing string 'message'".to_owned())
                })?
                .to_owned();

            if code == "VALIDATION_FAILED" {
                for key in e_obj.keys() {
                    if !matches!(key.as_str(), "code" | "surfaceId" | "path" | "message") {
                        return Err(A2uiError::UnknownField {
                            context: "VALIDATION_FAILED error".to_owned(),
                            field: key.clone(),
                        });
                    }
                }
                let path = e_obj
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        A2uiError::InvalidEnvelope(
                            "VALIDATION_FAILED error missing string 'path'".to_owned(),
                        )
                    })?
                    .to_owned();
                parse_json_pointer(&path)?;
                Ok(ClientMessage::Error(ClientErrorPayload::ValidationFailed {
                    surface_id,
                    path,
                    message,
                }))
            } else {
                let mut extra = Map::new();
                for (k, v) in e_obj {
                    if !matches!(k.as_str(), "code" | "surfaceId" | "message") {
                        extra.insert(k.clone(), v.clone());
                    }
                }
                Ok(ClientMessage::Error(ClientErrorPayload::Generic {
                    code,
                    surface_id,
                    message,
                    extra,
                }))
            }
        }
        other => Err(A2uiError::InvalidEnvelope(format!(
            "unexpected client operation '{other}'"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Surface state machine & immutable snapshot
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SurfaceState {
    surface_id: String,
    catalog_id: String,
    components: BTreeMap<String, Component>,
    data_model: Value,
}

/// Deeply owned, validated, immutable snapshot of an A2UI surface.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceSnapshot {
    pub surface_id: String,
    pub catalog_id: String,
    pub components: BTreeMap<String, Component>,
    pub data_model: Value,
}

impl SurfaceSnapshot {
    /// Resolves a `StringOrPath` against this snapshot's data model.
    pub fn resolve_string_or_path(&self, value: &StringOrPath) -> Option<String> {
        match value {
            StringOrPath::Literal(s) => Some(s.clone()),
            StringOrPath::Path(p) => resolve_pointer(&self.data_model, &p.path)
                .ok()
                .flatten()
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    /// Resolves a raw RFC 6901 pointer against this snapshot's data model.
    pub fn resolve_value(&self, path: &str) -> Result<Option<&Value>, A2uiError> {
        resolve_pointer(&self.data_model, path)
    }
}

fn validate_surface_snapshot(surface: &SurfaceState) -> Result<SurfaceSnapshot, A2uiError> {
    if !surface.components.contains_key("root") {
        return Err(A2uiError::MissingRootComponent);
    }
    if surface.components.len() > MAX_COMPONENTS_PER_SURFACE {
        return Err(A2uiError::ComponentLimitExceeded {
            count: surface.components.len(),
            limit: MAX_COMPONENTS_PER_SURFACE,
        });
    }

    validate_value_limits(&surface.data_model)?;

    let mut visited = 0usize;
    let mut ancestors: Vec<String> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn dfs(
        components: &BTreeMap<String, Component>,
        data_model: &Value,
        id: &str,
        button_id: Option<&str>,
        ancestors: &mut Vec<String>,
        visited: &mut usize,
    ) -> Result<(), A2uiError> {
        if ancestors.len() >= MAX_TREE_DEPTH {
            return Err(A2uiError::TreeDepthExceeded {
                limit: MAX_TREE_DEPTH,
            });
        }
        if ancestors.iter().any(|a| a == id) {
            return Err(A2uiError::ComponentCycle {
                component_id: id.to_owned(),
            });
        }
        *visited += 1;
        if *visited > MAX_DFS_NODES {
            return Err(A2uiError::TreeNodeLimitExceeded {
                limit: MAX_DFS_NODES,
            });
        }

        let comp = components.get(id).ok_or_else(|| A2uiError::UnresolvedComponentRef {
            from: ancestors
                .last()
                .cloned()
                .unwrap_or_else(|| "<root>".to_owned()),
            target: id.to_owned(),
        })?;

        if let Some(btn) = button_id
            && !matches!(comp, Component::Text { .. })
        {
            return Err(A2uiError::InvalidButtonDescendant {
                button_id: btn.to_owned(),
                child_id: id.to_owned(),
                component: comp.kind().to_owned(),
            });
        }

        // Validate data-model binding types when resolved values exist.
        match comp {
            Component::Text { id, text, .. } => {
                if let StringOrPath::Path(p) = text
                    && let Some(val) = resolve_pointer(data_model, &p.path)?
                    && !val.is_string()
                {
                    return Err(A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "string",
                        found: json_type_name(val).to_owned(),
                    });
                }
            }
            Component::TextField { id, label, value, .. } => {
                if let StringOrPath::Path(p) = label
                    && let Some(val) = resolve_pointer(data_model, &p.path)?
                    && !val.is_string()
                {
                    return Err(A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "string",
                        found: json_type_name(val).to_owned(),
                    });
                }
                if let Some(val) = resolve_pointer(data_model, &value.path)?
                    && !val.is_string()
                {
                    return Err(A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "string",
                        found: json_type_name(val).to_owned(),
                    });
                }
            }
            Component::CheckBox { id, label, value } => {
                if let StringOrPath::Path(p) = label
                    && let Some(val) = resolve_pointer(data_model, &p.path)?
                    && !val.is_string()
                {
                    return Err(A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "string",
                        found: json_type_name(val).to_owned(),
                    });
                }
                if let Some(val) = resolve_pointer(data_model, &value.path)?
                    && !val.is_boolean()
                {
                    return Err(A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "boolean",
                        found: json_type_name(val).to_owned(),
                    });
                }
            }
            Component::ChoicePicker {
                id,
                value,
                variant,
                options,
            } => {
                for opt in options {
                    if let StringOrPath::Path(p) = &opt.label
                        && let Some(val) = resolve_pointer(data_model, &p.path)?
                        && !val.is_string()
                    {
                        return Err(A2uiError::InvalidDataBindingType {
                            component_id: id.clone(),
                            expected: "string",
                            found: json_type_name(val).to_owned(),
                        });
                    }
                }
                if let Some(val) = resolve_pointer(data_model, &value.path)? {
                    let arr = val.as_array().ok_or_else(|| A2uiError::InvalidDataBindingType {
                        component_id: id.clone(),
                        expected: "string[]",
                        found: json_type_name(val).to_owned(),
                    })?;
                    let allowed: BTreeSet<&str> =
                        options.iter().map(|o| o.value.as_str()).collect();
                    let mut chosen = BTreeSet::new();
                    if *variant == ChoicePickerVariant::MutuallyExclusive && arr.len() > 1 {
                        return Err(A2uiError::InvalidChoiceOptions(format!(
                            "mutuallyExclusive ChoicePicker '{id}' resolved {} values (max 1)",
                            arr.len()
                        )));
                    }
                    for item in arr {
                        let s = item.as_str().ok_or_else(|| A2uiError::InvalidDataBindingType {
                            component_id: id.clone(),
                            expected: "string[]",
                            found: format!("array containing {}", json_type_name(item)),
                        })?;
                        if !allowed.contains(s) {
                            return Err(A2uiError::InvalidChoiceOptions(format!(
                                "ChoicePicker '{id}' resolved undeclared value '{s}'"
                            )));
                        }
                        if !chosen.insert(s) {
                            return Err(A2uiError::InvalidChoiceOptions(format!(
                                "ChoicePicker '{id}' resolved duplicate value '{s}'"
                            )));
                        }
                    }
                }
            }
            Component::Column { .. }
            | Component::Row { .. }
            | Component::Card { .. }
            | Component::Divider { .. }
            | Component::Button { .. } => {}
        }

        let next_button = match comp {
            Component::Button { id, .. } => Some(id.as_str()),
            _ => button_id,
        };

        ancestors.push(id.to_owned());
        for child in comp.child_ids() {
            dfs(
                components,
                data_model,
                child,
                next_button,
                ancestors,
                visited,
            )?;
        }
        ancestors.pop();
        Ok(())
    }

    dfs(
        &surface.components,
        &surface.data_model,
        "root",
        None,
        &mut ancestors,
        &mut visited,
    )?;

    Ok(SurfaceSnapshot {
        surface_id: surface.surface_id.clone(),
        catalog_id: surface.catalog_id.clone(),
        components: surface.components.clone(),
        data_model: surface.data_model.clone(),
    })
}

/// Stateful A2UI `v0.9.1` session managing active surfaces and ingress caps.
#[derive(Debug, Default, Clone)]
pub struct A2uiSession {
    surfaces: BTreeMap<String, SurfaceState>,
    messages_applied: usize,
    total_bytes: usize,
}

fn server_message_byte_len(msg: &ServerMessage) -> Result<usize, A2uiError> {
    fn encoded_len<T: Serialize>(val: &T) -> Result<usize, A2uiError> {
        serde_json::to_vec(val)
            .map(|b| b.len())
            .map_err(|e| A2uiError::InvalidJson(e.to_string()))
    }
    let len = match msg {
        ServerMessage::CreateSurface(p) => r#"{"version":"v0.9.1","createSurface":"#
            .len()
            .saturating_add(encoded_len(p)?)
            .saturating_add(1),
        ServerMessage::UpdateComponents(p) => r#"{"version":"v0.9.1","updateComponents":"#
            .len()
            .saturating_add(encoded_len(p)?)
            .saturating_add(1),
        ServerMessage::UpdateDataModel(p) => {
            let mut n = r#"{"version":"v0.9.1","updateDataModel":{"surfaceId":"#
                .len()
                .saturating_add(encoded_len(&p.surface_id)?)
                .saturating_add(r#","path":"#.len())
                .saturating_add(encoded_len(&p.path)?)
                .saturating_add(2);
            if let DataModelUpdateValue::Set(v) = &p.value {
                n = n
                    .saturating_add(r#","value":"#.len())
                    .saturating_add(encoded_len(v)?);
            }
            n
        }
        ServerMessage::DeleteSurface(p) => r#"{"version":"v0.9.1","deleteSurface":"#
            .len()
            .saturating_add(encoded_len(p)?)
            .saturating_add(1),
    };
    Ok(len)
}

impl A2uiSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn message_count(&self) -> usize {
        self.messages_applied
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn active_surface_ids(&self) -> Vec<&str> {
        self.surfaces.keys().map(String::as_str).collect()
    }

    pub fn reset(&mut self) {
        self.surfaces.clear();
        self.messages_applied = 0;
        self.total_bytes = 0;
    }

    /// Parses, validates, and applies a single JSON-encoded A2UI `v0.9.1` message.
    pub fn apply(&mut self, raw_json: &str) -> Result<(), A2uiError> {
        if self.messages_applied >= MAX_MESSAGES {
            return Err(A2uiError::MessageLimitExceeded {
                limit: MAX_MESSAGES,
            });
        }
        let next_bytes = self
            .total_bytes
            .checked_add(raw_json.len())
            .unwrap_or(usize::MAX);
        if next_bytes > MAX_TOTAL_BYTES {
            return Err(A2uiError::TotalBytesExceeded {
                attempted: next_bytes,
                limit: MAX_TOTAL_BYTES,
            });
        }
        let msg = parse_server_message(raw_json)?;
        self.apply_parsed(msg)?;
        self.messages_applied += 1;
        self.total_bytes = next_bytes;
        Ok(())
    }

    /// Applies an already-parsed `ServerMessage` (still enforces message, byte, and component caps).
    pub fn apply_message(&mut self, msg: ServerMessage) -> Result<(), A2uiError> {
        if self.messages_applied >= MAX_MESSAGES {
            return Err(A2uiError::MessageLimitExceeded {
                limit: MAX_MESSAGES,
            });
        }
        let msg_bytes = server_message_byte_len(&msg)?;
        let next_bytes = self
            .total_bytes
            .checked_add(msg_bytes)
            .unwrap_or(usize::MAX);
        if next_bytes > MAX_TOTAL_BYTES {
            return Err(A2uiError::TotalBytesExceeded {
                attempted: next_bytes,
                limit: MAX_TOTAL_BYTES,
            });
        }
        self.apply_parsed(msg)?;
        self.messages_applied += 1;
        self.total_bytes = next_bytes;
        Ok(())
    }

    /// Convenience helper to apply a sequence of encoded JSON envelopes.
    pub fn apply_all(&mut self, messages: &[String]) -> Result<(), A2uiError> {
        for msg in messages {
            self.apply(msg)?;
        }
        Ok(())
    }

    /// Validates a standalone JSONL A2UI `v0.9.1` document strictly per `A2UI-SPEC.md`:
    /// - total bytes `<= 262_144`
    /// - messages `<= 256`
    /// - `createSurface` must be the first message
    /// - one active surface at a time (delete before creating another)
    /// Returns the deeply owned validated `SurfaceSnapshot` of the active surface.
    pub fn validate_document(jsonl: &str) -> Result<SurfaceSnapshot, A2uiError> {
        if jsonl.len() > MAX_TOTAL_BYTES {
            return Err(A2uiError::TotalBytesExceeded {
                attempted: jsonl.len(),
                limit: MAX_TOTAL_BYTES,
            });
        }
        let lines: Vec<&str> = jsonl.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            return Err(A2uiError::InvalidEnvelope("empty A2UI document".to_owned()));
        }
        if lines.len() > MAX_MESSAGES {
            return Err(A2uiError::MessageLimitExceeded {
                limit: MAX_MESSAGES,
            });
        }

        let mut doc_session = A2uiSession::new();
        let mut last_surface_id: Option<String> = None;
        for (idx, line) in lines.iter().enumerate() {
            let msg = parse_server_message(line)?;
            if idx == 0 && !matches!(msg, ServerMessage::CreateSurface(_)) {
                return Err(A2uiError::CreateSurfaceMustBeFirst);
            }
            match &msg {
                ServerMessage::CreateSurface(c) => {
                    if !doc_session.surfaces.is_empty() {
                        return Err(A2uiError::InvalidEnvelope(
                            "only one active surface allowed per document; deleteSurface first"
                                .to_owned(),
                        ));
                    }
                    last_surface_id = Some(c.surface_id.clone());
                }
                ServerMessage::DeleteSurface(_) => {
                    last_surface_id = None;
                }
                _ => {}
            }
            doc_session.apply_parsed(msg)?;
            doc_session.messages_applied += 1;
        }
        doc_session.total_bytes = jsonl.len();

        let active_id = last_surface_id.ok_or_else(|| {
            A2uiError::InvalidEnvelope("document ended without an active surface".to_owned())
        })?;
        doc_session.snapshot(&active_id)
    }

    fn apply_parsed(&mut self, msg: ServerMessage) -> Result<(), A2uiError> {
        match msg {
            ServerMessage::CreateSurface(payload) => {
                validate_surface_id(&payload.surface_id)?;
                if payload.catalog_id != FORMS_CATALOG_ID {
                    return Err(A2uiError::InvalidCatalogId(payload.catalog_id));
                }
                if let Some(theme) = &payload.theme
                    && !theme.is_empty()
                {
                    return Err(A2uiError::InvalidTheme(
                        "theme object must be empty in urn:berry:a2ui:forms:1".to_owned(),
                    ));
                }
                if self.surfaces.contains_key(&payload.surface_id) {
                    return Err(A2uiError::SurfaceAlreadyExists(payload.surface_id));
                }
                self.surfaces.insert(
                    payload.surface_id.clone(),
                    SurfaceState {
                        surface_id: payload.surface_id,
                        catalog_id: payload.catalog_id,
                        components: BTreeMap::new(),
                        data_model: Value::Object(Map::new()),
                    },
                );
                Ok(())
            }
            ServerMessage::UpdateComponents(payload) => {
                validate_surface_id(&payload.surface_id)?;
                if payload.components.is_empty() {
                    return Err(A2uiError::InvalidEnvelope(
                        "updateComponents.components must be non-empty".to_owned(),
                    ));
                }
                let surface = self
                    .surfaces
                    .get_mut(&payload.surface_id)
                    .ok_or_else(|| A2uiError::SurfaceNotFound(payload.surface_id.clone()))?;

                let mut seen = BTreeSet::new();
                for comp in &payload.components {
                    comp.validate()?;
                    if !seen.insert(comp.id()) {
                        return Err(A2uiError::DuplicateComponentId(comp.id().to_owned()));
                    }
                }

                // Compute resulting component count before mutating.
                let mut next = surface.components.clone();
                for comp in payload.components {
                    next.insert(comp.id().to_owned(), comp);
                }
                if next.len() > MAX_COMPONENTS_PER_SURFACE {
                    return Err(A2uiError::ComponentLimitExceeded {
                        count: next.len(),
                        limit: MAX_COMPONENTS_PER_SURFACE,
                    });
                }
                surface.components = next;
                Ok(())
            }
            ServerMessage::UpdateDataModel(payload) => {
                validate_surface_id(&payload.surface_id)?;
                let surface = self
                    .surfaces
                    .get_mut(&payload.surface_id)
                    .ok_or_else(|| A2uiError::SurfaceNotFound(payload.surface_id.clone()))?;
                apply_data_model_update(&mut surface.data_model, &payload.path, &payload.value)
            }
            ServerMessage::DeleteSurface(payload) => {
                validate_surface_id(&payload.surface_id)?;
                if self.surfaces.remove(&payload.surface_id).is_none() {
                    return Err(A2uiError::SurfaceNotFound(payload.surface_id));
                }
                Ok(())
            }
        }
    }

    /// Exports a validated, deeply owned immutable snapshot of `surface_id`.
    pub fn snapshot(&self, surface_id: &str) -> Result<SurfaceSnapshot, A2uiError> {
        let surface = self
            .surfaces
            .get(surface_id)
            .ok_or_else(|| A2uiError::SurfaceNotFound(surface_id.to_owned()))?;
        validate_surface_snapshot(surface)
    }

    /// Exports snapshots for every active surface in deterministic ID order.
    pub fn snapshots(&self) -> Vec<Result<SurfaceSnapshot, A2uiError>> {
        self.surfaces
            .values()
            .map(validate_surface_snapshot)
            .collect()
    }

    /// Validates an incoming client action against the live surface snapshot per `A2UI-SPEC.md`.
    pub fn validate_action(
        &self,
        action: &ClientActionPayload,
        handler_name: &str,
    ) -> Result<SurfaceSnapshot, A2uiError> {
        let snap = self.snapshot(&action.surface_id)?;
        if action.name != handler_name {
            return Err(A2uiError::ActionValidationFailed(format!(
                "action name '{}' does not match handler '{handler_name}'",
                action.name
            )));
        }
        let comp = snap
            .components
            .get(&action.source_component_id)
            .ok_or_else(|| {
                A2uiError::ActionValidationFailed(format!(
                    "sourceComponentId '{}' not found in surface '{}'",
                    action.source_component_id, snap.surface_id
                ))
            })?;
        match comp {
            Component::Button {
                action: btn_action, ..
            } => {
                if btn_action.event.name != handler_name {
                    return Err(A2uiError::ActionValidationFailed(format!(
                        "button event name '{}' does not match handler '{handler_name}'",
                        btn_action.event.name
                    )));
                }
                Ok(snap)
            }
            other => Err(A2uiError::ActionValidationFailed(format!(
                "sourceComponentId '{}' is {}, expected Button",
                action.source_component_id,
                other.kind()
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Built-in Live Basics (`HarnessSnapshot`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleStatus {
    pub role: String,
    pub active: usize,
    pub queued: usize,
    pub completed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageStatus {
    pub name: String,
    pub state: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneUsage {
    pub name: String,
    pub active: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetStatus {
    pub spend_usd: f64,
    pub limit_usd: f64,
    pub tokens_used: u64,
    pub token_limit: u64,
    pub lanes: Vec<LaneUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PcStats {
    pub host_label: String,
    pub logical_threads: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_used_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_total_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_drive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_total_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_used_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_total_gb: Option<f64>,
}

fn parse_finite_f64(raw: Option<&str>) -> Option<f64> {
    raw.map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("n/a")
                && !s.eq_ignore_ascii_case("[n/a]")
                && !s.eq_ignore_ascii_case("not supported")
                && !s.eq_ignore_ascii_case("[not supported]")
        })
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn round_to_2dp(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Parses `"cpu_percent|total_ram_kb|free_ram_kb|disk_drive|disk_free_bytes|disk_total_bytes"`
/// emitted by the safe Windows CIM query, and also accepts the legacy 3-field format
/// `"cpu_percent|total_ram_kb|free_ram_kb"`.
/// Returns `(cpu_percent, ram_used_gb, ram_total_gb, disk_drive, disk_free_gb, disk_total_gb)`.
pub fn parse_windows_system_stats(
    line: &str,
) -> (
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<f64>,
    Option<f64>,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (None, None, None, None, None, None);
    }
    let mut parts = trimmed.split('|').map(str::trim);
    let cpu_str = parts.next();
    let total_str = parts.next();
    let free_str = parts.next();
    let disk_drive_str = parts.next();
    let disk_free_str = parts.next();
    let disk_total_str = parts.next();

    let cpu_percent =
        parse_finite_f64(cpu_str).map(|v| (v.clamp(0.0, 100.0) * 10.0).round() / 10.0);

    let (ram_used_gb, ram_total_gb) =
        match (parse_finite_f64(total_str), parse_finite_f64(free_str)) {
            (Some(total_kb), Some(free_kb)) if total_kb > 0.0 && free_kb >= 0.0 => {
                const KB_PER_GB: f64 = 1024.0 * 1024.0;
                let total_gb = total_kb / KB_PER_GB;
                let used_gb = (total_kb - free_kb).max(0.0) / KB_PER_GB;
                (Some(round_to_2dp(used_gb)), Some(round_to_2dp(total_gb)))
            }
            _ => (None, None),
        };

    let disk_drive = disk_drive_str
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (disk_free_gb, disk_total_gb) = match (
        parse_finite_f64(disk_free_str),
        parse_finite_f64(disk_total_str),
    ) {
        (Some(free_bytes), Some(total_bytes)) if total_bytes > 0.0 && free_bytes >= 0.0 => {
            const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            let free_gb = free_bytes.min(total_bytes) / BYTES_PER_GIB;
            let total_gb = total_bytes / BYTES_PER_GIB;
            (Some(round_to_2dp(free_gb)), Some(round_to_2dp(total_gb)))
        }
        _ => (None, None),
    };

    (
        cpu_percent,
        ram_used_gb,
        ram_total_gb,
        disk_drive,
        disk_free_gb,
        disk_total_gb,
    )
}

/// Parses `"cpu_percent|total_kb|free_kb"` emitted by the safe Windows CIM query.
/// Returns `(cpu_percent, ram_used_gb, ram_total_gb)` falling back cleanly to `None`
/// for malformed, partial, non-finite, or zero-total-memory inputs.
pub fn parse_windows_pc_stats(line: &str) -> (Option<f64>, Option<f64>, Option<f64>) {
    let (cpu_percent, ram_used_gb, ram_total_gb, _, _, _) = parse_windows_system_stats(line);
    (cpu_percent, ram_used_gb, ram_total_gb)
}

/// Parses `"name, util_pct, mem_used_mib, mem_total_mib, temp_c"` emitted by
/// `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv,noheader,nounits`.
/// Converts MiB to GiB rounded to 0.01, clamps GPU utilization to `0..=100`, and handles
/// empty, malformed, partial, or `N/A` fields gracefully.
/// Returns `(gpu_name, gpu_percent, vram_used_gb, vram_total_gb, gpu_temp_c)`.
pub fn parse_nvidia_smi_stats(
    line: &str,
) -> (
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.contains(',') {
        return (None, None, None, None, None);
    }
    let mut parts = trimmed.split(',').map(str::trim);
    let name_str = parts.next();
    let util_str = parts.next();
    let mem_used_str = parts.next();
    let mem_total_str = parts.next();
    let temp_str = parts.next();

    let gpu_name = name_str
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("n/a")
                && !s.eq_ignore_ascii_case("[n/a]")
                && !s.eq_ignore_ascii_case("not supported")
                && !s.eq_ignore_ascii_case("[not supported]")
        })
        .map(str::to_owned);

    let gpu_percent =
        parse_finite_f64(util_str).map(|v| (v.clamp(0.0, 100.0) * 10.0).round() / 10.0);

    let (vram_used_gb, vram_total_gb) = match (
        parse_finite_f64(mem_used_str),
        parse_finite_f64(mem_total_str),
    ) {
        (Some(used_mib), Some(total_mib)) if total_mib > 0.0 && used_mib >= 0.0 => {
            const MIB_PER_GIB: f64 = 1024.0;
            (
                Some(round_to_2dp(used_mib.min(total_mib) / MIB_PER_GIB)),
                Some(round_to_2dp(total_mib / MIB_PER_GIB)),
            )
        }
        _ => (None, None),
    };

    let gpu_temp_c = parse_finite_f64(temp_str).map(round_to_2dp);

    (
        gpu_name,
        gpu_percent,
        vram_used_gb,
        vram_total_gb,
        gpu_temp_c,
    )
}

#[derive(Debug, Clone, Default, PartialEq)]
struct LivePcTelemetry {
    cpu_percent: Option<f64>,
    ram_used_gb: Option<f64>,
    ram_total_gb: Option<f64>,
    disk_drive: Option<String>,
    disk_free_gb: Option<f64>,
    disk_total_gb: Option<f64>,
    gpu_name: Option<String>,
    gpu_percent: Option<f64>,
    gpu_temp_c: Option<f64>,
    vram_used_gb: Option<f64>,
    vram_total_gb: Option<f64>,
}

#[cfg(windows)]
fn query_windows_pc_stats() -> LivePcTelemetry {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CACHE_TTL: Duration = Duration::from_secs(5);
    const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
    const PS_SCRIPT: &str = r#"$os=Get-CimInstance Win32_OperatingSystem; $cpu=(Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average; $d=Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='C:'"; Write-Output "$cpu|$($os.TotalVisibleMemorySize)|$($os.FreePhysicalMemory)|$($d.DeviceID)|$($d.FreeSpace)|$($d.Size)""#;

    fn run_with_timeout(cmd: &mut Command, timeout: Duration, max_bytes: u64) -> Option<String> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn().ok()?;
        let deadline = Instant::now() + timeout;
        let exited_ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        if !exited_ok {
            return None;
        }
        let stdout = child.stdout.take()?;
        let mut buf = Vec::with_capacity(128);
        stdout.take(max_bytes).read_to_end(&mut buf).ok()?;
        String::from_utf8(buf).ok()
    }

    type CachedStats = (Instant, LivePcTelemetry);
    static CACHE: OnceLock<Mutex<Option<CachedStats>>> = OnceLock::new();

    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((captured_at, stats)) = guard.as_ref()
        && captured_at.elapsed() < CACHE_TTL
    {
        return stats.clone();
    }

    let mut stats = LivePcTelemetry::default();

    let mut ps_cmd = Command::new("powershell");
    ps_cmd.args(["-NoProfile", "-NonInteractive", "-Command", PS_SCRIPT]);
    if let Some(text) = run_with_timeout(&mut ps_cmd, QUERY_TIMEOUT, 1024) {
        let last_line = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        let (cpu, ram_used, ram_total, disk_drive, disk_free, disk_total) =
            parse_windows_system_stats(last_line);
        stats.cpu_percent = cpu;
        stats.ram_used_gb = ram_used;
        stats.ram_total_gb = ram_total;
        stats.disk_drive = disk_drive;
        stats.disk_free_gb = disk_free;
        stats.disk_total_gb = disk_total;
    }

    let mut gpu_cmd = Command::new("nvidia-smi");
    gpu_cmd.args([
        "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
        "--format=csv,noheader,nounits",
    ]);
    if let Some(text) = run_with_timeout(&mut gpu_cmd, QUERY_TIMEOUT, 1024) {
        let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let (gpu_name, gpu_percent, vram_used_gb, vram_total_gb, gpu_temp_c) =
            parse_nvidia_smi_stats(first_line);
        stats.gpu_name = gpu_name;
        stats.gpu_percent = gpu_percent;
        stats.vram_used_gb = vram_used_gb;
        stats.vram_total_gb = vram_total_gb;
        stats.gpu_temp_c = gpu_temp_c;
    }

    *guard = Some((Instant::now(), stats.clone()));
    stats
}

#[cfg(not(windows))]
fn query_windows_pc_stats() -> LivePcTelemetry {
    LivePcTelemetry::default()
}

impl PcStats {
    /// Detects logical thread count cleanly in pure safe Rust (`std::thread::available_parallelism`)
    /// and populates cached CPU / RAM / Disk / GPU / VRAM telemetry on Windows without `unsafe`.
    pub fn detect_local(host_label: impl Into<String>) -> Self {
        let logical_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let live = query_windows_pc_stats();
        Self {
            host_label: host_label.into(),
            logical_threads,
            cpu_percent: live.cpu_percent,
            ram_used_gb: live.ram_used_gb,
            ram_total_gb: live.ram_total_gb,
            disk_drive: live.disk_drive,
            disk_free_gb: live.disk_free_gb,
            disk_total_gb: live.disk_total_gb,
            gpu_name: live.gpu_name,
            gpu_percent: live.gpu_percent,
            gpu_temp_c: live.gpu_temp_c,
            vram_used_gb: live.vram_used_gb,
            vram_total_gb: live.vram_total_gb,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApproval {
    pub id: String,
    pub title: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
}

/// Built-in always-on live basics header rendered above generative A2UI surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessSnapshot {
    pub title: String,
    pub run_id: String,
    pub roles: Vec<RoleStatus>,
    pub stages: Vec<StageStatus>,
    pub budget: BudgetStatus,
    pub pc: PcStats,
    pub pending_approvals: Vec<PendingApproval>,
    pub recent_errors: Vec<String>,
}

impl HarnessSnapshot {
    pub fn new(title: impl Into<String>, run_id: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            run_id: run_id.into(),
            roles: Vec::new(),
            stages: Vec::new(),
            budget: BudgetStatus {
                spend_usd: 0.0,
                limit_usd: 0.0,
                tokens_used: 0,
                token_limit: 0,
                lanes: Vec::new(),
            },
            pc: PcStats::detect_local("local"),
            pending_approvals: Vec::new(),
            recent_errors: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Reusable Generative Surface Builders (A2UI v0.9.1)
// ---------------------------------------------------------------------------

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

fn envelope_create_surface(surface_id: &str) -> String {
    json!({
        "version": A2UI_VERSION,
        "createSurface": {
            "surfaceId": surface_id,
            "catalogId": FORMS_CATALOG_ID,
            "sendDataModel": true
        }
    })
    .to_string()
}

fn envelope_update_components(surface_id: &str, components: Vec<Value>) -> String {
    json!({
        "version": A2UI_VERSION,
        "updateComponents": {
            "surfaceId": surface_id,
            "components": components
        }
    })
    .to_string()
}

fn envelope_update_data_model(surface_id: &str, path: &str, value: Value) -> String {
    json!({
        "version": A2UI_VERSION,
        "updateDataModel": {
            "surfaceId": surface_id,
            "path": path,
            "value": value
        }
    })
    .to_string()
}

/// Builds a validated A2UI `v0.9.1` surface displaying Zword binary inspection results.
pub fn zword_inspection_surface(
    surface_id: &str,
    binary_name: &str,
    summary: &str,
    exports: &[&str],
    decompile_snippet: &str,
    xrefs: &[&str],
) -> Vec<String> {
    let components = vec![
        json!({ "id": "root", "component": "Card", "child": "body" }),
        json!({
            "id": "body",
            "component": "Column",
            "children": [
                "title",
                "summary_text",
                "div_exports",
                "exports_hdr",
                "exports_val",
                "div_code",
                "code_hdr",
                "code_val",
                "div_xrefs",
                "xrefs_hdr",
                "xrefs_val"
            ]
        }),
        json!({ "id": "title", "component": "Text", "variant": "h2", "text": { "path": "/title" } }),
        json!({ "id": "summary_text", "component": "Text", "variant": "body", "text": { "path": "/summary" } }),
        json!({ "id": "div_exports", "component": "Divider" }),
        json!({ "id": "exports_hdr", "component": "Text", "variant": "h4", "text": "Exports" }),
        json!({ "id": "exports_val", "component": "Text", "variant": "caption", "text": { "path": "/exports" } }),
        json!({ "id": "div_code", "component": "Divider" }),
        json!({ "id": "code_hdr", "component": "Text", "variant": "h4", "text": "Decompiled Pseudocode" }),
        json!({ "id": "code_val", "component": "Text", "variant": "body", "text": { "path": "/decompile" } }),
        json!({ "id": "div_xrefs", "component": "Divider" }),
        json!({ "id": "xrefs_hdr", "component": "Text", "variant": "h4", "text": "Cross-References" }),
        json!({ "id": "xrefs_val", "component": "Text", "variant": "caption", "text": { "path": "/xrefs" } }),
    ];

    let exports_text = if exports.is_empty() {
        "(none)".to_owned()
    } else {
        truncate_chars(&exports.join("\n"), MAX_STRING_LITERAL_LEN)
    };
    let xrefs_text = if xrefs.is_empty() {
        "(none)".to_owned()
    } else {
        truncate_chars(&xrefs.join("\n"), MAX_STRING_LITERAL_LEN)
    };

    let data = json!({
        "title": truncate_chars(&format!("Zword Inspection — {binary_name}"), MAX_STRING_LITERAL_LEN),
        "summary": truncate_chars(summary, MAX_STRING_LITERAL_LEN),
        "exports": exports_text,
        "decompile": truncate_chars(decompile_snippet, MAX_STRING_LITERAL_LEN),
        "xrefs": xrefs_text,
    });

    vec![
        envelope_create_surface(surface_id),
        envelope_update_components(surface_id, components),
        envelope_update_data_model(surface_id, "/", data),
    ]
}

fn extract_winner(entry: &Value) -> String {
    for key in ["winner", "backend", "selected", "impl", "source", "target"] {
        if let Some(s) = entry.get(key).and_then(Value::as_str) {
            return s.to_ascii_lowercase();
        }
    }
    if let Some(s) = entry.as_str() {
        return s.to_ascii_lowercase();
    }
    "unknown".to_owned()
}

fn format_pe_metrics(entry: &Value) -> String {
    let mut parts = Vec::new();
    for (k, label) in [
        ("wall_ms", "wall"),
        ("cpu_ms", "cpu"),
        ("rss_kb", "rss"),
        ("size_bytes", "size"),
        ("speedup", "speedup"),
        ("status", "status"),
        ("reason", "reason"),
    ] {
        if let Some(v) = entry.get(k) {
            let rendered = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            parts.push(format!("{label}={rendered}"));
        }
    }
    if let Some(metrics) = entry.get("metrics").and_then(Value::as_object) {
        for (k, v) in metrics {
            if parts.len() >= 8 {
                break;
            }
            let rendered = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            parts.push(format!("{k}={rendered}"));
        }
    }
    if parts.is_empty() {
        "no metrics".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// Builds a validated A2UI `v0.9.1` surface summarizing PE gate `original`/`rust`/`cpp`
/// winner counts and per-function metrics from `selection.json`.
pub fn pe_gate_surface(surface_id: &str, selection_json_value: &Value) -> Vec<String> {
    let mut rows: Vec<(String, String, String)> = Vec::new();

    if let Some(arr) = selection_json_value
        .get("functions")
        .or_else(|| selection_json_value.get("selections"))
        .or_else(|| selection_json_value.get("entries"))
        .and_then(Value::as_array)
        .or_else(|| selection_json_value.as_array())
    {
        for (idx, item) in arr.iter().enumerate() {
            let name = item
                .get("name")
                .or_else(|| item.get("function"))
                .or_else(|| item.get("symbol"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("fn_{idx}"));
            rows.push((name, extract_winner(item), format_pe_metrics(item)));
        }
    } else if let Some(map) = selection_json_value
        .get("functions")
        .or_else(|| selection_json_value.get("selections"))
        .and_then(Value::as_object)
        .or_else(|| selection_json_value.as_object())
    {
        for (name, item) in map {
            if matches!(
                name.as_str(),
                "summary" | "counts" | "totals" | "meta" | "version"
            ) {
                continue;
            }
            if !item.is_object() && !item.is_string() {
                continue;
            }
            rows.push((name.clone(), extract_winner(item), format_pe_metrics(item)));
        }
    }

    let mut original_count = 0usize;
    let mut rust_count = 0usize;
    let mut cpp_count = 0usize;
    let mut other_count = 0usize;
    for (_, winner, _) in &rows {
        match winner.as_str() {
            "original" | "orig" => original_count += 1,
            "rust" | "rs" => rust_count += 1,
            "cpp" | "c++" => cpp_count += 1,
            _ => other_count += 1,
        }
    }

    // Reserve capacity safely under MAX_COMPONENTS_PER_SURFACE (256).
    let max_rows = 60.min(rows.len());
    let mut children = vec!["title".to_owned(), "counts_row".to_owned(), "div_top".to_owned()];
    let mut components = vec![
        json!({ "id": "root", "component": "Card", "child": "body" }),
        json!({ "id": "title", "component": "Text", "variant": "h2", "text": { "path": "/title" } }),
        json!({
            "id": "counts_row",
            "component": "Row",
            "children": ["cnt_orig", "cnt_rust", "cnt_cpp", "cnt_other"]
        }),
        json!({ "id": "cnt_orig", "component": "Text", "variant": "h4", "text": { "path": "/counts/original" } }),
        json!({ "id": "cnt_rust", "component": "Text", "variant": "h4", "text": { "path": "/counts/rust" } }),
        json!({ "id": "cnt_cpp", "component": "Text", "variant": "h4", "text": { "path": "/counts/cpp" } }),
        json!({ "id": "cnt_other", "component": "Text", "variant": "h4", "text": { "path": "/counts/other" } }),
        json!({ "id": "div_top", "component": "Divider" }),
    ];

    let mut fn_data = Map::new();
    for (idx, (name, winner, metrics)) in rows.iter().take(max_rows).enumerate() {
        let row_id = format!("r{idx}");
        let fn_id = format!("fn{idx}");
        let win_id = format!("wn{idx}");
        let met_id = format!("mt{idx}");
        let key = format!("f{idx}");
        children.push(row_id.clone());
        components.push(json!({
            "id": row_id,
            "component": "Row",
            "children": [fn_id, win_id, met_id]
        }));
        components.push(json!({
            "id": fn_id,
            "component": "Text",
            "variant": "body",
            "text": { "path": format!("/rows/{key}/name") }
        }));
        components.push(json!({
            "id": win_id,
            "component": "Text",
            "variant": "caption",
            "text": { "path": format!("/rows/{key}/winner") }
        }));
        components.push(json!({
            "id": met_id,
            "component": "Text",
            "variant": "caption",
            "text": { "path": format!("/rows/{key}/metrics") }
        }));
        fn_data.insert(
            key,
            json!({
                "name": truncate_chars(name, MAX_STRING_LITERAL_LEN),
                "winner": truncate_chars(winner, MAX_STRING_LITERAL_LEN),
                "metrics": truncate_chars(metrics, MAX_STRING_LITERAL_LEN),
            }),
        );
    }

    if rows.len() > max_rows {
        children.push("truncated_note".to_owned());
        components.push(json!({
            "id": "truncated_note",
            "component": "Text",
            "variant": "caption",
            "text": format!("... {} more functions omitted to respect surface component cap", rows.len() - max_rows)
        }));
    } else if rows.is_empty() {
        children.push("empty_note".to_owned());
        components.push(json!({
            "id": "empty_note",
            "component": "Text",
            "variant": "caption",
            "text": "No function selections recorded."
        }));
    }

    components.insert(
        1,
        json!({
            "id": "body",
            "component": "Column",
            "children": children
        }),
    );

    let data = json!({
        "title": "PE Gate Selection Matrix",
        "counts": {
            "original": format!("original: {original_count}"),
            "rust": format!("rust: {rust_count}"),
            "cpp": format!("cpp: {cpp_count}"),
            "other": format!("other: {other_count}"),
        },
        "rows": fn_data,
    });

    vec![
        envelope_create_surface(surface_id),
        envelope_update_components(surface_id, components),
        envelope_update_data_model(surface_id, "/", data),
    ]
}

/// Builds a validated A2UI `v0.9.1` AutoFA failure card surface.
pub fn autofa_failure_card_surface(
    surface_id: &str,
    card_id: &str,
    fault_kind: &str,
    summary: &str,
    evidence_lines: &[&str],
) -> Vec<String> {
    let mut children = vec![
        "hdr_row".to_owned(),
        "summary".to_owned(),
        "div".to_owned(),
        "ev_hdr".to_owned(),
    ];
    let mut components = vec![
        json!({ "id": "root", "component": "Card", "child": "body" }),
        json!({
            "id": "hdr_row",
            "component": "Row",
            "children": ["card_id", "fault_kind"]
        }),
        json!({ "id": "card_id", "component": "Text", "variant": "h3", "text": { "path": "/card_id" } }),
        json!({ "id": "fault_kind", "component": "Text", "variant": "caption", "text": { "path": "/fault_kind" } }),
        json!({ "id": "summary", "component": "Text", "variant": "body", "text": { "path": "/summary" } }),
        json!({ "id": "div", "component": "Divider" }),
        json!({ "id": "ev_hdr", "component": "Text", "variant": "h4", "text": "Evidence" }),
    ];

    let mut ev_map = Map::new();
    let max_lines = 100.min(evidence_lines.len());
    for (idx, line) in evidence_lines.iter().take(max_lines).enumerate() {
        let id = format!("ev{idx}");
        children.push(id.clone());
        components.push(json!({
            "id": id,
            "component": "Text",
            "variant": "caption",
            "text": { "path": format!("/evidence/{id}") }
        }));
        ev_map.insert(
            id,
            Value::String(truncate_chars(line, MAX_STRING_LITERAL_LEN)),
        );
    }

    if evidence_lines.is_empty() {
        children.push("ev_empty".to_owned());
        components.push(json!({
            "id": "ev_empty",
            "component": "Text",
            "variant": "caption",
            "text": "(no evidence lines attached)"
        }));
    } else if evidence_lines.len() > max_lines {
        children.push("ev_trunc".to_owned());
        components.push(json!({
            "id": "ev_trunc",
            "component": "Text",
            "variant": "caption",
            "text": format!("... {} additional evidence lines omitted", evidence_lines.len() - max_lines)
        }));
    }

    components.insert(
        1,
        json!({
            "id": "body",
            "component": "Column",
            "children": children
        }),
    );

    let data = json!({
        "card_id": truncate_chars(&format!("AutoFA Card {card_id}"), MAX_STRING_LITERAL_LEN),
        "fault_kind": truncate_chars(fault_kind, MAX_STRING_LITERAL_LEN),
        "summary": truncate_chars(summary, MAX_STRING_LITERAL_LEN),
        "evidence": ev_map,
    });

    vec![
        envelope_create_surface(surface_id),
        envelope_update_components(surface_id, components),
        envelope_update_data_model(surface_id, "/", data),
    ]
}

/// Builds an interactive A2UI `v0.9.1` config/limit form surface for the front-door chat.
pub fn config_form_surface(
    surface_id: &str,
    max_llm: usize,
    max_scan: usize,
    max_build: usize,
    max_review: usize,
    budget_usd: f64,
) -> Vec<String> {
    let components = vec![
        json!({ "id": "root", "component": "Card", "child": "body" }),
        json!({
            "id": "body",
            "component": "Column",
            "children": [
                "title",
                "desc",
                "lanes_row",
                "budget_field",
                "profile_lbl",
                "profile_picker",
                "auto_approve",
                "div",
                "submit_btn"
            ]
        }),
        json!({ "id": "title", "component": "Text", "variant": "h2", "text": "Run Limits & Budget Configuration" }),
        json!({ "id": "desc", "component": "Text", "variant": "caption", "text": "Adjust concurrency lane caps and spend ceiling for the next run." }),
        json!({
            "id": "lanes_row",
            "component": "Row",
            "children": ["llm_field", "scan_field", "build_field", "review_field"]
        }),
        json!({ "id": "llm_field", "component": "TextField", "label": "Max LLM", "variant": "shortText", "value": { "path": "/config/max_llm" } }),
        json!({ "id": "scan_field", "component": "TextField", "label": "Max Scan", "variant": "shortText", "value": { "path": "/config/max_scan" } }),
        json!({ "id": "build_field", "component": "TextField", "label": "Max Build", "variant": "shortText", "value": { "path": "/config/max_build" } }),
        json!({ "id": "review_field", "component": "TextField", "label": "Max Review", "variant": "shortText", "value": { "path": "/config/max_review" } }),
        json!({ "id": "budget_field", "component": "TextField", "label": "Budget (USD)", "variant": "shortText", "value": { "path": "/config/budget_usd" } }),
        json!({ "id": "profile_lbl", "component": "Text", "variant": "caption", "text": "Execution Profile" }),
        json!({
            "id": "profile_picker",
            "component": "ChoicePicker",
            "variant": "mutuallyExclusive",
            "value": { "path": "/config/profile" },
            "options": [
                { "label": "Fast", "value": "fast" },
                { "label": "Balanced", "value": "balanced" },
                { "label": "Thorough", "value": "thorough" }
            ]
        }),
        json!({ "id": "auto_approve", "component": "CheckBox", "label": "Require manual approval before delivery", "value": { "path": "/config/require_approval" } }),
        json!({ "id": "div", "component": "Divider" }),
        json!({ "id": "submit_label", "component": "Text", "variant": "body", "text": "Apply Limits" }),
        json!({
            "id": "submit_btn",
            "component": "Button",
            "variant": "primary",
            "child": "submit_label",
            "action": {
                "event": {
                    "name": "apply_config",
                    "context": {
                        "max_llm": { "path": "/config/max_llm" },
                        "max_scan": { "path": "/config/max_scan" },
                        "max_build": { "path": "/config/max_build" },
                        "max_review": { "path": "/config/max_review" },
                        "budget_usd": { "path": "/config/budget_usd" },
                        "profile": { "path": "/config/profile" },
                        "require_approval": { "path": "/config/require_approval" }
                    }
                }
            }
        }),
    ];

    let data = json!({
        "config": {
            "max_llm": max_llm.to_string(),
            "max_scan": max_scan.to_string(),
            "max_build": max_build.to_string(),
            "max_review": max_review.to_string(),
            "budget_usd": format!("{budget_usd:.2}"),
            "profile": ["balanced"],
            "require_approval": true
        }
    });

    vec![
        envelope_create_surface(surface_id),
        envelope_update_components(surface_id, components),
        envelope_update_data_model(surface_id, "/", data),
    ]
}

// ---------------------------------------------------------------------------
// Single-Viewer Self-Contained HTML Renderer
// ---------------------------------------------------------------------------

/// Strict HTML escaping helper mitigating XSS in text and quoted attribute contexts.
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

fn pct(used: f64, limit: f64) -> f64 {
    if limit <= 0.0 || !used.is_finite() || !limit.is_finite() {
        return 0.0;
    }
    ((used / limit) * 100.0).clamp(0.0, 100.0)
}

fn stage_badge_class(state: &str) -> &'static str {
    match state.to_ascii_lowercase().as_str() {
        "done" | "ok" | "pass" | "passed" | "completed" => "ok",
        "running" | "active" | "in_progress" | "waiting-for-input" => "warn",
        "failed" | "error" | "blocked" => "err",
        _ => "muted",
    }
}

fn winner_class(text: &str) -> &'static str {
    match text.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => "win-rust",
        "cpp" | "c++" => "win-cpp",
        "original" | "orig" => "win-orig",
        _ => "",
    }
}

fn render_component_html(
    snap: &SurfaceSnapshot,
    id: &str,
    depth: usize,
    visited: &mut usize,
    out: &mut String,
) {
    if depth >= MAX_TREE_DEPTH || *visited >= MAX_DFS_NODES {
        return;
    }
    let Some(comp) = snap.components.get(id) else {
        return;
    };
    *visited += 1;

    match comp {
        Component::Card { child, .. } => {
            out.push_str(r#"<div class="a2ui-card">"#);
            render_component_html(snap, child, depth + 1, visited, out);
            out.push_str("</div>");
        }
        Component::Column { children, .. } => {
            out.push_str(r#"<div class="a2ui-col">"#);
            for child in children {
                render_component_html(snap, child, depth + 1, visited, out);
            }
            out.push_str("</div>");
        }
        Component::Row { children, .. } => {
            out.push_str(r#"<div class="a2ui-row">"#);
            for child in children {
                render_component_html(snap, child, depth + 1, visited, out);
            }
            out.push_str("</div>");
        }
        Component::Divider { .. } => {
            out.push_str(r#"<hr class="a2ui-div">"#);
        }
        Component::Text { text, variant, .. } => {
            let content = snap.resolve_string_or_path(text).unwrap_or_default();
            let escaped = escape_html(&content);
            let cls = winner_class(&content);
            match variant.unwrap_or(TextVariant::Body) {
                TextVariant::H1 => out.push_str(&format!(r#"<h2 class="a2ui-h1 {cls}">{escaped}</h2>"#)),
                TextVariant::H2 => out.push_str(&format!(r#"<h3 class="a2ui-h2 {cls}">{escaped}</h3>"#)),
                TextVariant::H3 => out.push_str(&format!(r#"<h4 class="a2ui-h3 {cls}">{escaped}</h4>"#)),
                TextVariant::H4 => out.push_str(&format!(r#"<h5 class="a2ui-h4 {cls}">{escaped}</h5>"#)),
                TextVariant::H5 => out.push_str(&format!(r#"<h6 class="a2ui-h5 {cls}">{escaped}</h6>"#)),
                TextVariant::Caption => {
                    out.push_str(&format!(r#"<div class="a2ui-caption {cls}">{escaped}</div>"#))
                }
                TextVariant::Body => {
                    if content.contains('\n') {
                        out.push_str(&format!(r#"<pre class="a2ui-pre {cls}">{escaped}</pre>"#));
                    } else {
                        out.push_str(&format!(r#"<p class="a2ui-body {cls}">{escaped}</p>"#));
                    }
                }
            }
        }
        Component::TextField {
            id,
            label,
            value,
            variant,
        } => {
            let lbl = escape_html(&snap.resolve_string_or_path(label).unwrap_or_default());
            let val = escape_html(
                snap.resolve_value(&value.path)
                    .ok()
                    .flatten()
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let eid = escape_html(id);
            out.push_str(&format!(r#"<label class="a2ui-field"><span>{lbl}</span>"#));
            if *variant == Some(TextFieldVariant::LongText) {
                out.push_str(&format!(
                    r#"<textarea name="{eid}" readonly>{val}</textarea>"#
                ));
            } else {
                out.push_str(&format!(
                    r#"<input type="text" name="{eid}" value="{val}" readonly>"#
                ));
            }
            out.push_str("</label>");
        }
        Component::CheckBox { id, label, value } => {
            let lbl = escape_html(&snap.resolve_string_or_path(label).unwrap_or_default());
            let checked = snap
                .resolve_value(&value.path)
                .ok()
                .flatten()
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let attr = if checked { " checked" } else { "" };
            let eid = escape_html(id);
            out.push_str(&format!(
                r#"<label class="a2ui-check"><input type="checkbox" name="{eid}"{attr} disabled><span>{lbl}</span></label>"#
            ));
        }
        Component::ChoicePicker {
            value, options, ..
        } => {
            let selected: BTreeSet<String> = snap
                .resolve_value(&value.path)
                .ok()
                .flatten()
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            out.push_str(r#"<div class="a2ui-choices">"#);
            for opt in options {
                let lbl = escape_html(&snap.resolve_string_or_path(&opt.label).unwrap_or_default());
                let val = escape_html(&opt.value);
                let active = if selected.contains(&opt.value) {
                    " active"
                } else {
                    ""
                };
                out.push_str(&format!(
                    r#"<span class="a2ui-choice{active}" data-value="{val}">{lbl}</span>"#
                ));
            }
            out.push_str("</div>");
        }
        Component::Button {
            id,
            child,
            variant,
            action,
        } => {
            let cls = match variant.unwrap_or(ButtonVariant::Default) {
                ButtonVariant::Primary => "btn-primary",
                ButtonVariant::Borderless => "btn-borderless",
                ButtonVariant::Default => "btn-default",
            };
            out.push_str(&format!(
                r#"<button type="button" class="a2ui-btn {cls}" data-surface="{}" data-component="{}" data-action="{}">"#,
                escape_html(&snap.surface_id),
                escape_html(id),
                escape_html(&action.event.name),
            ));
            render_component_html(snap, child, depth + 1, visited, out);
            out.push_str("</button>");
        }
    }
}

/// Renders a complete, self-contained HTML5 dashboard combining built-in live basics
/// with all validated generative A2UI `v0.9.1` surfaces in `session`.
pub fn render_dashboard_html(snapshot: &HarnessSnapshot, session: &A2uiSession) -> String {
    let mut html = String::with_capacity(16_384);
    let title = escape_html(&snapshot.title);
    let run_id = escape_html(&snapshot.run_id);

    html.push_str("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    html.push_str(&format!("<title>{title}</title>"));
    html.push_str("<style>");
    html.push_str(
        r#"
:root{--bg:#0b0914;--panel:#151226;--panel2:#1b1731;--border:#2b2447;--purple:#a78bfa;--lilac:#c084fc;--silver:#e2e8f0;--muted:#94a3b8;--ok:#34d399;--warn:#fbbf24;--err:#fb7185;--sky:#38bdf8}
*{box-sizing:border-box}
body{margin:0;padding:20px;background:radial-gradient(circle at 15% 0%,#1d1638 0%,var(--bg) 55%);color:var(--silver);font-family:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;line-height:1.45}
.wrap{max-width:1320px;margin:0 auto;display:flex;flex-direction:column;gap:16px}
.hdr{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:12px;padding:16px 20px;background:var(--panel);border:1px solid var(--border);border-radius:12px}
.hdr h1{margin:0;font-size:1.35rem;letter-spacing:.01em;color:var(--silver)}
.hdr .meta{display:flex;flex-wrap:wrap;gap:8px;font-size:.82rem;color:var(--muted)}
.pill{display:inline-flex;align-items:center;gap:6px;padding:3px 10px;border-radius:999px;background:var(--panel2);border:1px solid var(--border);color:var(--silver);font-size:.78rem}
.pill.ok{border-color:#1f6f54;color:var(--ok)}.pill.warn{border-color:#785819;color:var(--warn)}.pill.err{border-color:#7f2336;color:var(--err)}.pill.muted{color:var(--muted)}
.banner{padding:12px 16px;border-radius:10px;border:1px solid var(--border);background:var(--panel);display:flex;flex-direction:column;gap:6px}
.banner.warn{border-color:#785819;background:rgba(251,191,36,.07)}
.banner.err{border-color:#7f2336;background:rgba(251,113,133,.08)}
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(290px,1fr));gap:14px}
.panel{background:var(--panel);border:1px solid var(--border);border-radius:12px;padding:16px;display:flex;flex-direction:column;gap:10px}
.panel h2{margin:0;font-size:.95rem;text-transform:uppercase;letter-spacing:.06em;color:var(--purple)}
table{width:100%;border-collapse:collapse;font-size:.84rem}
th,td{padding:6px 4px;border-bottom:1px solid rgba(43,36,71,.7);text-align:left;vertical-align:top}
th{color:var(--muted);font-weight:600}
.bar{height:8px;border-radius:999px;background:#231d3b;overflow:hidden;margin-top:4px}
.bar>span{display:block;height:100%;background:linear-gradient(90deg,var(--purple),var(--lilac))}
.kv{display:flex;justify-content:space-between;font-size:.84rem;gap:10px}
.kv span:first-child{color:var(--muted)}
.section-title{font-size:1rem;color:var(--lilac);margin:8px 0 0;letter-spacing:.04em;text-transform:uppercase}
.surfaces{display:grid;grid-template-columns:repeat(auto-fit,minmax(420px,1fr));gap:14px}
.surface-shell{background:var(--panel);border:1px solid var(--border);border-radius:12px;overflow:hidden}
.surface-hdr{padding:8px 14px;background:var(--panel2);border-bottom:1px solid var(--border);display:flex;justify-content:space-between;font-size:.76rem;color:var(--muted);font-family:ui-monospace,"Cascadia Code",Consolas,monospace}
.a2ui-card{padding:14px}.a2ui-col{display:flex;flex-direction:column;gap:8px}.a2ui-row{display:flex;flex-wrap:wrap;gap:10px;align-items:center}
.a2ui-div{border:0;border-top:1px solid var(--border);margin:4px 0;width:100%}
.a2ui-h1,.a2ui-h2,.a2ui-h3,.a2ui-h4,.a2ui-h5{margin:0;color:var(--silver)}
.a2ui-h2{font-size:1.1rem;color:var(--purple)}.a2ui-h3{font-size:1rem}.a2ui-h4{font-size:.86rem;color:var(--lilac)}
.a2ui-body{margin:0;font-size:.86rem}.a2ui-caption{font-size:.78rem;color:var(--muted)}
.a2ui-pre{margin:0;padding:10px;background:#0d0a18;border:1px solid var(--border);border-radius:8px;overflow:auto;font-family:ui-monospace,"Cascadia Code",Consolas,monospace;font-size:.78rem;color:var(--silver)}
.a2ui-field{display:flex;flex-direction:column;gap:4px;font-size:.78rem;color:var(--muted);min-width:110px;flex:1}
.a2ui-field input,.a2ui-field textarea{background:#0d0a18;border:1px solid var(--border);color:var(--silver);border-radius:6px;padding:6px 8px;font-family:ui-monospace,"Cascadia Code",Consolas,monospace;font-size:.82rem}
.a2ui-check{display:flex;align-items:center;gap:8px;font-size:.84rem;color:var(--silver)}
.a2ui-choices{display:flex;flex-wrap:wrap;gap:8px}
.a2ui-choice{padding:4px 10px;border-radius:8px;border:1px solid var(--border);background:#0d0a18;color:var(--muted);font-size:.8rem}
.a2ui-choice.active{border-color:var(--purple);background:rgba(167,139,250,.18);color:var(--silver)}
.a2ui-btn{border-radius:8px;padding:7px 14px;border:1px solid var(--border);background:var(--panel2);color:var(--silver);cursor:pointer;font-weight:600}
.a2ui-btn.btn-primary{background:linear-gradient(90deg,#7c3aed,#a855f7);border-color:#a78bfa}
.a2ui-btn.btn-borderless{background:transparent;border-color:transparent;color:var(--purple)}
.win-rust{color:var(--ok);font-weight:700}.win-cpp{color:var(--sky);font-weight:700}.win-orig{color:var(--warn);font-weight:700}
.err-line{font-family:ui-monospace,"Cascadia Code",Consolas,monospace;font-size:.8rem;color:var(--err)}
"#,
    );
    html.push_str("</style></head><body><main class=\"wrap\">");

    // Header
    html.push_str(&format!(
        r#"<header class="hdr"><div><h1>{title}</h1><div class="meta"><span>run: <strong>{run_id}</strong></span><span>A2UI: {A2UI_VERSION}</span></div></div><div class="meta"><span class="pill">surfaces: {}</span><span class="pill">msgs: {}/{MAX_MESSAGES}</span><span class="pill">bytes: {}/{MAX_TOTAL_BYTES}</span><span class="pill {}">approvals: {}</span><span class="pill {}">errors: {}</span></div></header>"#,
        session.surfaces.len(),
        session.message_count(),
        session.total_bytes(),
        if snapshot.pending_approvals.is_empty() { "ok" } else { "warn" },
        snapshot.pending_approvals.len(),
        if snapshot.recent_errors.is_empty() { "ok" } else { "err" },
        snapshot.recent_errors.len(),
    ));

    // Approvals & Errors banners
    if !snapshot.pending_approvals.is_empty() {
        html.push_str(r#"<section class="banner warn"><strong>Pending Approvals</strong>"#);
        for ap in &snapshot.pending_approvals {
            let sid = ap
                .surface_id
                .as_deref()
                .map(|s| format!(" · surface {}", escape_html(s)))
                .unwrap_or_default();
            html.push_str(&format!(
                r#"<div><span class="pill warn">{}</span> <strong>{}</strong> — {}{}</div>"#,
                escape_html(&ap.id),
                escape_html(&ap.title),
                escape_html(&ap.reason),
                sid
            ));
        }
        html.push_str("</section>");
    }
    if !snapshot.recent_errors.is_empty() {
        html.push_str(r#"<section class="banner err"><strong>Recent Errors</strong>"#);
        for err in &snapshot.recent_errors {
            html.push_str(&format!(r#"<div class="err-line">{}</div>"#, escape_html(err)));
        }
        html.push_str("</section>");
    }

    // Built-in Live Basics grid
    html.push_str(r#"<section class="grid">"#);

    // Roles panel
    html.push_str(r#"<div class="panel"><h2>Active Roles &amp; Counts</h2>"#);
    if snapshot.roles.is_empty() {
        html.push_str(r#"<div class="a2ui-caption">No active roles recorded.</div>"#);
    } else {
        html.push_str("<table><thead><tr><th>Role</th><th>Active</th><th>Queued</th><th>Done</th><th>Fail</th></tr></thead><tbody>");
        for r in &snapshot.roles {
            html.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&r.role),
                r.active,
                r.queued,
                r.completed,
                r.failed
            ));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("</div>");

    // Stages panel
    html.push_str(r#"<div class="panel"><h2>Stage Progress</h2>"#);
    if snapshot.stages.is_empty() {
        html.push_str(r#"<div class="a2ui-caption">No stages reported.</div>"#);
    } else {
        html.push_str("<table><thead><tr><th>Stage</th><th>State</th><th>Detail</th></tr></thead><tbody>");
        for s in &snapshot.stages {
            let cls = stage_badge_class(&s.state);
            html.push_str(&format!(
                r#"<tr><td>{}</td><td><span class="pill {cls}">{}</span></td><td>{}</td></tr>"#,
                escape_html(&s.name),
                escape_html(&s.state),
                escape_html(&s.detail)
            ));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("</div>");

    // Budget & Lanes panel
    let b = &snapshot.budget;
    let usd_pct = pct(b.spend_usd, b.limit_usd);
    let tok_pct = pct(b.tokens_used as f64, b.token_limit as f64);
    html.push_str(r#"<div class="panel"><h2>Budgets &amp; Lane Limits</h2>"#);
    html.push_str(&format!(
        r#"<div><div class="kv"><span>Spend (USD)</span><strong>${:.2} / ${:.2}</strong></div><div class="bar"><span style="width:{usd_pct:.1}%"></span></div></div>"#,
        b.spend_usd, b.limit_usd
    ));
    html.push_str(&format!(
        r#"<div><div class="kv"><span>Tokens</span><strong>{} / {}</strong></div><div class="bar"><span style="width:{tok_pct:.1}%"></span></div></div>"#,
        b.tokens_used, b.token_limit
    ));
    for lane in &b.lanes {
        let lp = pct(lane.active as f64, lane.limit as f64);
        html.push_str(&format!(
            r#"<div><div class="kv"><span>{}</span><span>{} / {}</span></div><div class="bar"><span style="width:{lp:.1}%"></span></div></div>"#,
            escape_html(&lane.name),
            lane.active,
            lane.limit
        ));
    }
    html.push_str("</div>");

    // PC Stats panel
    let pc = &snapshot.pc;
    let cpu_str = pc
        .cpu_percent
        .map(|v| format!("{v:.1}%"))
        .unwrap_or_else(|| "n/a".to_owned());
    let ram_str = match (pc.ram_used_gb, pc.ram_total_gb) {
        (Some(u), Some(t)) => format!("{u:.1} / {t:.1} GB"),
        (None, Some(t)) => format!("n/a / {t:.1} GB"),
        (Some(u), None) => format!("{u:.1} GB used"),
        (None, None) => "n/a".to_owned(),
    };
    let disk_label = pc.disk_drive.as_deref().unwrap_or("Disk");
    let disk_str = match (pc.disk_free_gb, pc.disk_total_gb) {
        (Some(f), Some(t)) => format!("{f:.1} / {t:.1} GB free"),
        (None, Some(t)) => format!("n/a / {t:.1} GB"),
        (Some(f), None) => format!("{f:.1} GB free"),
        (None, None) => "n/a".to_owned(),
    };
    let gpu_str = match (pc.gpu_name.as_deref(), pc.gpu_percent, pc.gpu_temp_c) {
        (Some(name), Some(pct), Some(temp)) => format!("{name} ({pct:.1}%, {temp:.1} C)"),
        (Some(name), Some(pct), None) => format!("{name} ({pct:.1}%)"),
        (Some(name), None, Some(temp)) => format!("{name} ({temp:.1} C)"),
        (Some(name), None, None) => name.to_owned(),
        (None, Some(pct), Some(temp)) => format!("{pct:.1}%, {temp:.1} C"),
        (None, Some(pct), None) => format!("{pct:.1}%"),
        (None, None, Some(temp)) => format!("{temp:.1} C"),
        (None, None, None) => "n/a".to_owned(),
    };
    let vram_str = match (pc.vram_used_gb, pc.vram_total_gb) {
        (Some(u), Some(t)) => format!("{u:.2} / {t:.2} GB"),
        (None, Some(t)) => format!("n/a / {t:.2} GB"),
        (Some(u), None) => format!("{u:.2} GB used"),
        (None, None) => "n/a".to_owned(),
    };
    html.push_str(r#"<div class="panel"><h2>PC Stats</h2>"#);
    html.push_str(&format!(
        r#"<div class="kv"><span>Host</span><strong>{}</strong></div><div class="kv"><span>Logical Threads</span><strong>{}</strong></div><div class="kv"><span>CPU</span><strong>{}</strong></div><div class="kv"><span>RAM</span><strong>{}</strong></div><div class="kv"><span>Disk ({})</span><strong>{}</strong></div><div class="kv"><span>GPU</span><strong>{}</strong></div><div class="kv"><span>VRAM</span><strong>{}</strong></div>"#,
        escape_html(&pc.host_label),
        pc.logical_threads,
        escape_html(&cpu_str),
        escape_html(&ram_str),
        escape_html(disk_label),
        escape_html(&disk_str),
        escape_html(&gpu_str),
        escape_html(&vram_str)
    ));
    html.push_str("</div>");

    html.push_str("</section>");

    // Generative A2UI Surfaces
    html.push_str(r#"<h2 class="section-title">Generative A2UI Surfaces</h2>"#);
    if session.surfaces.is_empty() {
        html.push_str(r#"<div class="panel"><div class="a2ui-caption">No active A2UI surfaces attached.</div></div>"#);
    } else {
        html.push_str(r#"<section class="surfaces">"#);
        for (sid, state) in &session.surfaces {
            html.push_str(&format!(
                r#"<article class="surface-shell" data-surface-id="{}"><div class="surface-hdr"><span>{}</span><span>{}</span></div>"#,
                escape_html(sid),
                escape_html(sid),
                escape_html(&state.catalog_id),
            ));
            match validate_surface_snapshot(state) {
                Ok(snap) => {
                    let mut visited = 0usize;
                    render_component_html(&snap, "root", 0, &mut visited, &mut html);
                }
                Err(err) => {
                    html.push_str(&format!(
                        r#"<div class="a2ui-card"><div class="err-line">Surface snapshot unavailable: {}</div></div>"#,
                        escape_html(&err.to_string())
                    ));
                }
            }
            html.push_str("</article>");
        }
        html.push_str("</section>");
    }

    html.push_str("</main></body></html>");
    html
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_surface_msgs(surface_id: &str) -> Vec<String> {
        vec![
            envelope_create_surface(surface_id),
            envelope_update_components(
                surface_id,
                vec![
                    json!({ "id": "root", "component": "Column", "children": ["t1", "b1"] }),
                    json!({ "id": "t1", "component": "Text", "variant": "h2", "text": { "path": "/title" } }),
                    json!({ "id": "bl", "component": "Text", "text": "Go" }),
                    json!({
                        "id": "b1",
                        "component": "Button",
                        "variant": "primary",
                        "child": "bl",
                        "action": { "event": { "name": "submit_form" } }
                    }),
                ],
            ),
            envelope_update_data_model(surface_id, "/", json!({ "title": "Hello A2UI" })),
        ]
    }

    #[test]
    fn valid_document_and_immutable_snapshot() {
        let doc = valid_surface_msgs("s-main").join("\n");
        let snap = A2uiSession::validate_document(&doc).unwrap();
        assert_eq!(snap.surface_id, "s-main");
        assert_eq!(
            snap.resolve_string_or_path(&StringOrPath::Path(PathBinding {
                path: "/title".to_owned()
            })),
            Some("Hello A2UI".to_owned())
        );

        let mut session = A2uiSession::new();
        session.apply_all(&valid_surface_msgs("s-main")).unwrap();
        let frozen = session.snapshot("s-main").unwrap();
        // Mutate and delete live surface — frozen snapshot must stay intact.
        session
            .apply(&envelope_update_data_model(
                "s-main",
                "/title",
                json!("Mutated"),
            ))
            .unwrap();
        session
            .apply(
                &json!({
                    "version": A2UI_VERSION,
                    "deleteSurface": { "surfaceId": "s-main" }
                })
                .to_string(),
            )
            .unwrap();
        assert_eq!(
            frozen.resolve_value("/title").unwrap(),
            Some(&Value::String("Hello A2UI".to_owned()))
        );
    }

    #[test]
    fn rejects_wrong_version_legacy_and_unknown_fields() {
        let bad_ver = json!({
            "version": "v0.9",
            "createSurface": { "surfaceId": "s1", "catalogId": FORMS_CATALOG_ID }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&bad_ver),
            Err(A2uiError::UnsupportedVersion { .. })
        ));

        let legacy = json!({
            "version": A2UI_VERSION,
            "beginRendering": { "surfaceId": "s1" }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&legacy),
            Err(A2uiError::LegacyOperation(_))
        ));

        let unknown_top = json!({
            "version": A2UI_VERSION,
            "createSurface": { "surfaceId": "s1", "catalogId": FORMS_CATALOG_ID },
            "extra": 1
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&unknown_top),
            Err(A2uiError::UnknownField { .. })
        ));

        let unknown_comp_field = json!({
            "version": A2UI_VERSION,
            "updateComponents": {
                "surfaceId": "s1",
                "components": [
                    { "id": "root", "component": "Divider", "bogus": true }
                ]
            }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&unknown_comp_field),
            Err(A2uiError::InvalidEnvelope(_))
        ));

        let non_empty_theme = json!({
            "version": A2UI_VERSION,
            "createSurface": {
                "surfaceId": "s1",
                "catalogId": FORMS_CATALOG_ID,
                "theme": { "color": "purple" }
            }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&non_empty_theme),
            Err(A2uiError::InvalidTheme(_))
        ));
    }

    #[test]
    fn enforces_surface_id_and_byte_message_component_caps() {
        let mut session = A2uiSession::new();
        assert!(matches!(
            session.apply(&envelope_create_surface("")),
            Err(A2uiError::InvalidSurfaceId(_))
        ));
        let too_long_id = "x".repeat(MAX_SURFACE_ID_LEN + 1);
        assert!(matches!(
            session.apply(&envelope_create_surface(&too_long_id)),
            Err(A2uiError::InvalidSurfaceId(_))
        ));

        // 256 KiB total byte cap
        let huge = format!(r#"{{"version":"v0.9.1","updateDataModel":{{"surfaceId":"s","path":"/x","value":"{}"}}}}"#, "a".repeat(MAX_TOTAL_BYTES));
        assert!(matches!(
            session.apply(&huge),
            Err(A2uiError::TotalBytesExceeded { .. })
        ));

        // 256 message cap
        let mut s2 = A2uiSession::new();
        s2.apply(&envelope_create_surface("cap")).unwrap();
        for i in 1..MAX_MESSAGES {
            s2.apply(&envelope_update_data_model("cap", &format!("/k{i}"), json!(i)))
                .unwrap();
        }
        assert_eq!(s2.message_count(), MAX_MESSAGES);
        assert!(matches!(
            s2.apply(&envelope_update_data_model("cap", "/overflow", json!(1))),
            Err(A2uiError::MessageLimitExceeded { .. })
        ));

        // 256 component cap
        let mut s3 = A2uiSession::new();
        s3.apply(&envelope_create_surface("comp-cap")).unwrap();
        let comps: Vec<Value> = (0..MAX_COMPONENTS_PER_SURFACE)
            .map(|i| json!({ "id": format!("c{i}"), "component": "Divider" }))
            .collect();
        s3.apply(&envelope_update_components("comp-cap", comps))
            .unwrap();
        let extra = vec![json!({ "id": "c_overflow", "component": "Divider" })];
        assert!(matches!(
            s3.apply(&envelope_update_components("comp-cap", extra)),
            Err(A2uiError::ComponentLimitExceeded { .. })
        ));
    }

    #[test]
    fn pointer_validation_edge_cases() {
        assert_eq!(parse_json_pointer("/").unwrap(), Vec::<String>::new());
        assert_eq!(
            parse_json_pointer("/a~0b/c~1d/~01").unwrap(),
            vec!["a~b", "c/d", "~1"]
        );
        assert!(matches!(
            parse_json_pointer("no-leading-slash"),
            Err(A2uiError::InvalidPointer { .. })
        ));
        assert!(matches!(
            parse_json_pointer(""),
            Err(A2uiError::InvalidPointer { .. })
        ));
        assert!(matches!(
            parse_json_pointer("/bad~2escape"),
            Err(A2uiError::InvalidPointer { .. })
        ));
        assert!(matches!(
            parse_json_pointer("/trailing~"),
            Err(A2uiError::InvalidPointer { .. })
        ));
        let depth_32 = (0..32).map(|i| format!("/s{i}")).collect::<String>();
        assert_eq!(parse_json_pointer(&depth_32).unwrap().len(), 32);
        let depth_33 = (0..33).map(|i| format!("/s{i}")).collect::<String>();
        assert!(matches!(
            parse_json_pointer(&depth_33),
            Err(A2uiError::InvalidPointer { .. })
        ));
        let too_long = format!("/{}", "a".repeat(MAX_POINTER_LEN));
        assert!(matches!(
            parse_json_pointer(&too_long),
            Err(A2uiError::InvalidPointer { .. })
        ));
    }

    #[test]
    fn enforces_data_model_dfs_depth_and_node_caps_and_root_delete() {
        // Nesting depth == 32 must be rejected (< 32 allowed)
        let mut deep = json!("leaf");
        for _ in 0..MAX_DATA_MODEL_DEPTH {
            deep = json!({ "n": deep });
        }
        assert!(matches!(
            validate_value_limits(&deep),
            Err(A2uiError::DataModelDepthExceeded { .. })
        ));

        // Node count > 1_024 must be rejected
        let mut wide = Map::new();
        for i in 0..=MAX_DATA_MODEL_NODES {
            wide.insert(format!("k{i}"), json!(1));
        }
        assert!(matches!(
            validate_value_limits(&Value::Object(wide)),
            Err(A2uiError::DataModelNodeLimitExceeded { .. })
        ));

        // Root deletion forbidden
        let root_del = json!({
            "version": A2UI_VERSION,
            "updateDataModel": { "surfaceId": "s1", "path": "/" }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&root_del),
            Err(A2uiError::RootDeletionForbidden)
        ));
    }

    #[test]
    fn enforces_choice_picker_option_limits_and_button_rules() {
        let zero_opts = json!({
            "version": A2UI_VERSION,
            "updateComponents": {
                "surfaceId": "s1",
                "components": [{
                    "id": "cp",
                    "component": "ChoicePicker",
                    "variant": "mutuallyExclusive",
                    "value": { "path": "/pick" },
                    "options": []
                }]
            }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&zero_opts),
            Err(A2uiError::InvalidChoiceOptions(_))
        ));

        let opts_65: Vec<Value> = (0..65)
            .map(|i| json!({ "label": format!("O{i}"), "value": format!("v{i}") }))
            .collect();
        let too_many = json!({
            "version": A2UI_VERSION,
            "updateComponents": {
                "surfaceId": "s1",
                "components": [{
                    "id": "cp",
                    "component": "ChoicePicker",
                    "variant": "multipleSelection",
                    "value": { "path": "/pick" },
                    "options": opts_65
                }]
            }
        })
        .to_string();
        assert!(matches!(
            parse_server_message(&too_many),
            Err(A2uiError::InvalidChoiceOptions(_))
        ));

        // Button containing non-Text descendant rejected at snapshot time
        let mut s = A2uiSession::new();
        s.apply(&envelope_create_surface("btn-test")).unwrap();
        s.apply(&envelope_update_components(
            "btn-test",
            vec![
                json!({
                    "id": "root",
                    "component": "Button",
                    "child": "bad",
                    "action": { "event": { "name": "go" } }
                }),
                json!({ "id": "bad", "component": "Divider" }),
            ],
        ))
        .unwrap();
        assert!(matches!(
            s.snapshot("btn-test"),
            Err(A2uiError::InvalidButtonDescendant { .. })
        ));
    }

    #[test]
    fn enforces_tree_cycle_and_depth_and_action_validation() {
        let mut s = A2uiSession::new();
        s.apply(&envelope_create_surface("cyc")).unwrap();
        s.apply(&envelope_update_components(
            "cyc",
            vec![
                json!({ "id": "root", "component": "Card", "child": "a" }),
                json!({ "id": "a", "component": "Card", "child": "root" }),
            ],
        ))
        .unwrap();
        assert!(matches!(
            s.snapshot("cyc"),
            Err(A2uiError::ComponentCycle { .. })
        ));

        // Client action validation
        let mut ok_s = A2uiSession::new();
        ok_s.apply_all(&valid_surface_msgs("act")).unwrap();
        let raw_action = json!({
            "version": A2UI_VERSION,
            "action": {
                "name": "submit_form",
                "surfaceId": "act",
                "sourceComponentId": "b1",
                "timestamp": "2026-12-19T00:00:00Z",
                "context": {}
            }
        })
        .to_string();
        let ClientMessage::Action(act) = parse_client_message(&raw_action).unwrap() else {
            panic!("expected action");
        };
        assert!(ok_s.validate_action(&act, "submit_form").is_ok());
        assert!(matches!(
            ok_s.validate_action(&act, "wrong_handler"),
            Err(A2uiError::ActionValidationFailed(_))
        ));

        // Rendered tree depth >= 32 rejected
        let mut deep_s = A2uiSession::new();
        deep_s.apply(&envelope_create_surface("deep-tree")).unwrap();
        let mut deep_comps = Vec::new();
        for i in 0..MAX_TREE_DEPTH {
            let id = if i == 0 {
                "root".to_owned()
            } else {
                format!("d{i}")
            };
            deep_comps.push(json!({ "id": id, "component": "Card", "child": format!("d{}", i + 1) }));
        }
        deep_comps.push(json!({ "id": format!("d{MAX_TREE_DEPTH}"), "component": "Divider" }));
        deep_s
            .apply(&envelope_update_components("deep-tree", deep_comps))
            .unwrap();
        assert!(matches!(
            deep_s.snapshot("deep-tree"),
            Err(A2uiError::TreeDepthExceeded { .. })
        ));

        // Rendered tree DFS visited nodes > 1_024 rejected (exponential DAG)
        let mut dag_s = A2uiSession::new();
        dag_s.apply(&envelope_create_surface("dag")).unwrap();
        let mut dag_comps = Vec::new();
        for i in 0..11 {
            let id = if i == 0 {
                "root".to_owned()
            } else {
                format!("n{i}")
            };
            let next = format!("n{}", i + 1);
            dag_comps.push(json!({ "id": id, "component": "Row", "children": [next, next] }));
        }
        dag_comps.push(json!({ "id": "n11", "component": "Divider" }));
        dag_s
            .apply(&envelope_update_components("dag", dag_comps))
            .unwrap();
        assert!(matches!(
            dag_s.snapshot("dag"),
            Err(A2uiError::TreeNodeLimitExceeded { .. })
        ));
    }

    #[test]
    fn all_four_surface_builders_roundtrip_cleanly() {
        let mut session = A2uiSession::new();

        let zword = zword_inspection_surface(
            "zword-1",
            "sample.dll",
            "2 exports inspected",
            &["sub_1000", "DllMain"],
            "int sub_1000(int x) { return x * 2; }",
            &["0x1000 -> 0x1040"],
        );
        session.apply_all(&zword).unwrap();
        assert!(session.snapshot("zword-1").is_ok());
        assert!(A2uiSession::validate_document(&zword.join("\n")).is_ok());

        let selection = json!({
            "functions": [
                { "name": "hash_buf", "winner": "rust", "wall_ms": 1.2, "rss_kb": 4096 },
                { "name": "simd_mix", "winner": "cpp", "wall_ms": 0.9, "speedup": "2.1x" },
                { "name": "legacy_io", "winner": "original", "reason": "ABI mismatch" }
            ]
        });
        let pe = pe_gate_surface("pe-1", &selection);
        session.apply_all(&pe).unwrap();
        let pe_snap = session.snapshot("pe-1").unwrap();
        assert_eq!(
            pe_snap.resolve_value("/counts/rust").unwrap(),
            Some(&json!("rust: 1"))
        );
        assert_eq!(
            pe_snap.resolve_value("/counts/cpp").unwrap(),
            Some(&json!("cpp: 1"))
        );
        assert_eq!(
            pe_snap.resolve_value("/counts/original").unwrap(),
            Some(&json!("original: 1"))
        );

        let autofa = autofa_failure_card_surface(
            "autofa-1",
            "FA-042",
            "harness_timeout",
            "Build lane stalled during link step",
            &["trace: step 14", "stderr: exit 124"],
        );
        session.apply_all(&autofa).unwrap();
        assert!(session.snapshot("autofa-1").is_ok());

        let cfg = config_form_surface("cfg-1", 12, 16, 4, 6, 25.0);
        session.apply_all(&cfg).unwrap();
        let cfg_snap = session.snapshot("cfg-1").unwrap();
        assert_eq!(
            cfg_snap.resolve_value("/config/budget_usd").unwrap(),
            Some(&json!("25.00"))
        );
        assert!(session.snapshot("cfg-1").is_ok());
        assert_eq!(session.active_surface_ids().len(), 4);

        // Large selection (> 60 functions) still caps components under 256 and roundtrips.
        let many: Vec<Value> = (0..80)
            .map(|i| json!({ "name": format!("fn_{i}"), "winner": "rust" }))
            .collect();
        let pe_large = pe_gate_surface("pe-large", &json!({ "functions": many }));
        assert!(A2uiSession::validate_document(&pe_large.join("\n")).is_ok());
    }

    #[test]
    fn html_renderer_escapes_xss_and_renders_all_sections() {
        let mut harness = HarnessSnapshot::new(
            "<script>alert('title')</script> Sub Nano",
            "run-<img src=x onerror=alert(1)>",
        );
        harness.roles.push(RoleStatus {
            role: "coder".to_owned(),
            active: 4,
            queued: 2,
            completed: 9,
            failed: 0,
        });
        harness.stages.push(StageStatus {
            name: "verify".to_owned(),
            state: "running".to_owned(),
            detail: "checking gates".to_owned(),
        });
        harness.budget = BudgetStatus {
            spend_usd: 3.5,
            limit_usd: 20.0,
            tokens_used: 120_000,
            token_limit: 1_000_000,
            lanes: vec![LaneUsage {
                name: "LLM".to_owned(),
                active: 4,
                limit: 16,
            }],
        };
        harness.pc = PcStats::detect_local("workstation-01");
        harness.pending_approvals.push(PendingApproval {
            id: "AP-1".to_owned(),
            title: "Ship <b>build</b>".to_owned(),
            reason: "Gate passed".to_owned(),
            surface_id: Some("cfg-1".to_owned()),
        });
        harness
            .recent_errors
            .push("<script>alert('err')</script>".to_owned());

        let mut session = A2uiSession::new();
        session
            .apply_all(&zword_inspection_surface(
                "zword-xss",
                "bad.exe",
                "safe summary",
                &["exp1"],
                "<script>alert('code')</script>",
                &["xref1"],
            ))
            .unwrap();
        session
            .apply_all(&pe_gate_surface(
                "pe-1",
                &json!({"functions":[{"name":"f1","winner":"rust","wall_ms":1.0}]}),
            ))
            .unwrap();
        session
            .apply_all(&config_form_surface("cfg-1", 8, 12, 2, 4, 15.0))
            .unwrap();

        let html = render_dashboard_html(&harness, &session);
        // Zero external CDN requests.
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        // XSS payloads must never appear unescaped.
        assert!(!html.contains("<script>alert("));
        assert!(!html.contains("<img src=x onerror="));
        assert!(html.contains("&lt;script&gt;alert(&#x27;title&#x27;)&lt;/script&gt;"));
        assert!(html.contains("&lt;script&gt;alert(&#x27;err&#x27;)&lt;/script&gt;"));
        assert!(html.contains("&lt;script&gt;alert(&#x27;code&#x27;)&lt;/script&gt;"));
        // All major sections present.
        assert!(html.contains("Active Roles &amp; Counts"));
        assert!(html.contains("Stage Progress"));
        assert!(html.contains("Budgets &amp; Lane Limits"));
        assert!(html.contains("PC Stats"));
        assert!(html.contains("Pending Approvals"));
        assert!(html.contains("Recent Errors"));
        assert!(html.contains("Generative A2UI Surfaces"));
        assert!(html.contains("zword-xss"));
        assert!(html.contains("pe-1"));
        assert!(html.contains("cfg-1"));
        assert!(html.contains("workstation-01"));
    }

    #[test]
    fn config_form_surface_action_roundtrip_with_profile_array() {
        let mut session = A2uiSession::new();
        let cfg = config_form_surface("cfg-rt", 12, 16, 4, 6, 25.0);
        session.apply_all(&cfg).unwrap();

        let raw_action = json!({
            "version": A2UI_VERSION,
            "action": {
                "name": "apply_config",
                "surfaceId": "cfg-rt",
                "sourceComponentId": "submit_btn",
                "timestamp": "2026-12-19T03:00:00Z",
                "context": {
                    "max_llm": "12",
                    "max_scan": "16",
                    "max_build": "4",
                    "max_review": "6",
                    "budget_usd": "25.00",
                    "profile": ["balanced"],
                    "require_approval": true
                }
            }
        })
        .to_string();

        let ClientMessage::Action(act) = parse_client_message(&raw_action).unwrap() else {
            panic!("expected Action");
        };
        assert_eq!(
            act.context.get("profile"),
            Some(&ActionContextValue::Array(vec!["balanced".to_owned()]))
        );
        assert!(session.validate_action(&act, "apply_config").is_ok());

        // Oversized context array is rejected.
        let big_arr: Vec<String> = (0..=MAX_CHOICE_OPTIONS).map(|i| format!("v{i}")).collect();
        let bad_action = json!({
            "version": A2UI_VERSION,
            "action": {
                "name": "apply_config",
                "surfaceId": "cfg-rt",
                "sourceComponentId": "submit_btn",
                "timestamp": "2026-12-19T03:00:00Z",
                "context": { "profile": big_arr }
            }
        })
        .to_string();
        assert!(parse_client_message(&bad_action).is_err());
    }

    #[test]
    fn validate_iso_timestamp_enforces_calendar_and_timezone_bounds() {
        for bad in [
            "9999-99-99T99:99:99",
            "9999-99-99T99:99:99Z",
            "2026-00-10T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-02-30T12:00:00Z",
            "2026-04-31T12:00:00Z",
            "2026-12-19T24:00:00Z",
            "2026-12-19T00:60:00Z",
            "2026-12-19T00:00:60Z",
            "2026-12-19T00:00:00",
            "2026-12-19T00:00:00.Z",
            "2026-12-19T00:00:00+24:00",
            "2026-12-19T00:00:00-05:60",
            "2026-12-19T00:00:00UTC",
        ] {
            assert!(validate_iso_timestamp(bad).is_err(), "should reject {bad}");
        }
        for ok in [
            "2026-12-19T00:00:00Z",
            "2024-02-29T23:59:59Z",
            "2026-12-19T12:30:45.123456Z",
            "2026-12-19T12:30:45+05:30",
            "2026-12-19T12:30:45.5-07:00",
        ] {
            assert!(validate_iso_timestamp(ok).is_ok(), "should accept {ok}");
        }
    }

    #[test]
    fn apply_message_enforces_max_total_bytes() {
        let mut session = A2uiSession::new();
        let create = ServerMessage::CreateSurface(CreateSurfacePayload {
            surface_id: "bytes-cap".to_owned(),
            catalog_id: FORMS_CATALOG_ID.to_owned(),
            theme: None,
            send_data_model: None,
        });
        session.apply_message(create).unwrap();
        assert!(session.total_bytes() > 0);

        let huge = ServerMessage::UpdateDataModel(UpdateDataModelPayload {
            surface_id: "bytes-cap".to_owned(),
            path: "/blob".to_owned(),
            value: DataModelUpdateValue::Set(Value::String("x".repeat(MAX_TOTAL_BYTES))),
        });
        assert!(matches!(
            session.apply_message(huge),
            Err(A2uiError::TotalBytesExceeded { .. })
        ));
    }

    #[test]
    fn parse_windows_pc_stats_handles_valid_partial_bad_and_zero_ram() {
        // Valid: 37.54% CPU, 16 GiB total (16777216 KiB), 6 GiB free (6291456 KiB) -> 10.00 / 16.00 GiB
        assert_eq!(
            parse_windows_pc_stats("37.54|16777216|6291456\r\n"),
            (Some(37.5), Some(10.0), Some(16.0))
        );
        // Zero total memory -> RAM fields gracefully None, CPU still parsed
        assert_eq!(
            parse_windows_pc_stats("12|0|0"),
            (Some(12.0), None, None)
        );
        // Partial line -> only CPU parsed
        assert_eq!(
            parse_windows_pc_stats("84.2|16777216"),
            (Some(84.2), None, None)
        );
        // Bad / empty lines -> all None
        assert_eq!(parse_windows_pc_stats(""), (None, None, None));
        assert_eq!(parse_windows_pc_stats("not|valid|data"), (None, None, None));
    }

    #[test]
    fn parse_windows_system_stats_handles_6_field_legacy_and_bad_input() {
        // 6-field: CPU 42.16%, 32 GiB total / 12 GiB free RAM -> 20.00 / 32.00 GiB,
        // C: disk 250 GiB free / 1000 GiB total.
        assert_eq!(
            parse_windows_system_stats("42.16|33554432|12582912|C:|268435456000|1073741824000\r\n"),
            (
                Some(42.2),
                Some(20.0),
                Some(32.0),
                Some("C:".to_owned()),
                Some(250.0),
                Some(1000.0),
            )
        );
        // Legacy 3-field format stays supported with None disk fields.
        assert_eq!(
            parse_windows_system_stats("37.54|16777216|6291456"),
            (Some(37.5), Some(10.0), Some(16.0), None, None, None)
        );
        // Missing disk or zero total disk falls back cleanly to None.
        assert_eq!(
            parse_windows_system_stats("10|16777216|6291456|C:|0|0"),
            (
                Some(10.0),
                Some(10.0),
                Some(16.0),
                Some("C:".to_owned()),
                None,
                None,
            )
        );
        // Bad / empty input.
        assert_eq!(
            parse_windows_system_stats(""),
            (None, None, None, None, None, None)
        );
        assert_eq!(
            parse_windows_system_stats("bad|data|here||nan|inf"),
            (None, None, None, None, None, None)
        );
    }

    #[test]
    fn parse_nvidia_smi_stats_handles_rtx_4070_ti_super_and_bad_partial_input() {
        // Real RTX 4070 Ti SUPER output: 3522 MiB = 3.44 GiB, 16376 MiB = 15.99 GiB
        assert_eq!(
            parse_nvidia_smi_stats("NVIDIA GeForce RTX 4070 Ti SUPER, 34, 3522, 16376, 42.55\r\n"),
            (
                Some("NVIDIA GeForce RTX 4070 Ti SUPER".to_owned()),
                Some(34.0),
                Some(3.44),
                Some(15.99),
                Some(42.55),
            )
        );
        // Utilization clamped to 0..=100.
        assert_eq!(
            parse_nvidia_smi_stats("Test GPU, 145.6, 1024, 8192, 50"),
            (
                Some("Test GPU".to_owned()),
                Some(100.0),
                Some(1.0),
                Some(8.0),
                Some(50.0),
            )
        );
        assert_eq!(
            parse_nvidia_smi_stats("Test GPU, -5, 1024, 8192, 50"),
            (
                Some("Test GPU".to_owned()),
                Some(0.0),
                Some(1.0),
                Some(8.0),
                Some(50.0),
            )
        );
        // N/A and partial fields fall back cleanly.
        assert_eq!(
            parse_nvidia_smi_stats("NVIDIA GeForce RTX 4070 Ti SUPER, N/A, [Not Supported], 16376, N/A"),
            (
                Some("NVIDIA GeForce RTX 4070 Ti SUPER".to_owned()),
                None,
                None,
                None,
                None,
            )
        );
        assert_eq!(
            parse_nvidia_smi_stats("NVIDIA GeForce RTX 4070 Ti SUPER, 18.4"),
            (
                Some("NVIDIA GeForce RTX 4070 Ti SUPER".to_owned()),
                Some(18.4),
                None,
                None,
                None,
            )
        );
        // Empty / non-CSV / error sentence input.
        assert_eq!(parse_nvidia_smi_stats(""), (None, None, None, None, None));
        assert_eq!(
            parse_nvidia_smi_stats("NVIDIA-SMI has failed because it couldn't communicate with the driver."),
            (None, None, None, None, None)
        );
        assert_eq!(
            parse_nvidia_smi_stats("N/A, N/A, 0, 0, nan"),
            (None, None, None, None, None)
        );
    }
}
