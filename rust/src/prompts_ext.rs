//! Extended read-only query, validation, and role-view helpers for the embedded
//! `data/prompts.json` catalog.
//!
//! Designed to complement the existing `prompts list` handler in `main.rs`
//! without altering it. Uses only `std`, `anyhow`, `serde`, and `serde_json`.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Raw embedded prompt catalog compiled into the binary.
const EMBEDDED_PROMPTS_JSON: &str = include_str!("../data/prompts.json");

/// Expected catalog schema version.
pub const EXPECTED_SCHEMA_VERSION: u64 = 1;

/// Exact role identifiers present in `data/prompts.json` (schema v1).
pub const KNOWN_ROLES: &[&str] = &[
    "author",
    "controller",
    "examiner",
    "host",
    "judge",
    "review_chat",
    "solver",
    "test_designer",
    "test_reviewer",
];

/// A single line in a prompt entry's `text` array.
///
/// In `prompts.json`, each line is either a single string or a list of
/// sentences joined by a single ASCII space when rendered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PromptLine {
    Single(String),
    Parts(Vec<String>),
}

/// One reusable prompt entry from `data/prompts.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptEntry {
    pub id: String,
    pub roles: Vec<String>,
    pub title: String,
    #[serde(default)]
    pub slots: BTreeMap<String, String>,
    pub text: Vec<PromptLine>,
    /// Flattened text matching `main.rs::entry_text`.
    pub body: String,
    /// Unicode scalar value count of `body`, matching `main.rs::prompts`.
    pub characters: usize,
}

impl PromptEntry {
    /// Sorted slot names, matching the order produced by `prompts list`.
    pub fn sorted_slot_names(&self) -> Vec<String> {
        self.slots.keys().cloned().collect()
    }

    /// Render a slice of `PromptLine` values identically to `main.rs::entry_text`.
    pub fn render_text(lines: &[PromptLine]) -> String {
        lines
            .iter()
            .map(|line| match line {
                PromptLine::Single(text) => text.clone(),
                PromptLine::Parts(parts) => parts.join(" "),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Parsed prompt catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptCatalog {
    pub schema_version: u64,
    #[serde(default)]
    pub about: String,
    pub prompts: BTreeMap<String, PromptEntry>,
    #[serde(default)]
    pub policy: Option<Value>,
    #[serde(default)]
    pub reason_codes: Option<Value>,
}

impl PromptCatalog {
    /// Sorted unique role names present across all prompt entries.
    pub fn roles(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for entry in self.prompts.values() {
            for role in &entry.roles {
                set.insert(role.clone());
            }
        }
        set.into_iter().collect()
    }
}

/// One validation issue reported by [`check_catalog`] or [`check_catalog_json`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCheckIssue {
    pub id: String,
    pub kind: String,
    pub message: String,
}

/// Validation report for a prompt catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCheckReport {
    pub schema_version: u64,
    pub ok: bool,
    pub entry_count: usize,
    pub roles: Vec<String>,
    pub role_counts: BTreeMap<String, usize>,
    pub issues: Vec<PromptCheckIssue>,
}

/// Prompts sharing the same leading ID prefix (before the first `.`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleGroup {
    pub prefix: String,
    pub entries: Vec<PromptEntry>,
}

/// Role-focused view grouping every prompt assigned to a given role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleView {
    pub schema_version: u64,
    pub role: String,
    pub entry_count: usize,
    pub total_characters: usize,
    pub groups: Vec<RoleGroup>,
    pub shared_slots: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawPromptEntry {
    roles: Vec<String>,
    title: String,
    #[serde(default)]
    slots: BTreeMap<String, String>,
    text: Vec<PromptLine>,
}

#[derive(Debug)]
struct DuplicateTrackingPrompts {
    entries: Vec<(String, RawPromptEntry)>,
    duplicates: Vec<String>,
}

impl<'de> Deserialize<'de> for DuplicateTrackingPrompts {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PromptsVisitor;

        impl<'de> Visitor<'de> for PromptsVisitor {
            type Value = DuplicateTrackingPrompts;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of prompt id to prompt entry")
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut seen = BTreeSet::new();
                let mut entries = Vec::new();
                let mut duplicates = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, RawPromptEntry>()? {
                    if !seen.insert(key.clone()) {
                        duplicates.push(key.clone());
                    }
                    entries.push((key, value));
                }
                Ok(DuplicateTrackingPrompts {
                    entries,
                    duplicates,
                })
            }
        }

        deserializer.deserialize_map(PromptsVisitor)
    }
}

#[derive(Debug, Deserialize)]
struct RawPromptCatalog {
    schema_version: u64,
    #[serde(default)]
    about: String,
    prompts: DuplicateTrackingPrompts,
    #[serde(default)]
    policy: Option<Value>,
    #[serde(default)]
    reason_codes: Option<Value>,
}

fn build_entry(id: String, raw: RawPromptEntry) -> PromptEntry {
    let body = PromptEntry::render_text(&raw.text);
    let characters = body.chars().count();
    PromptEntry {
        id,
        roles: raw.roles,
        title: raw.title,
        slots: raw.slots,
        text: raw.text,
        body,
        characters,
    }
}

fn parse_raw_catalog(raw: &str) -> Result<RawPromptCatalog> {
    serde_json::from_str(raw).context("failed to parse prompts catalog JSON")
}

/// Parse a prompt catalog JSON document into a [`PromptCatalog`].
///
/// Fails if duplicate prompt IDs are present.
pub fn parse_catalog_json(raw: &str) -> Result<PromptCatalog> {
    let parsed = parse_raw_catalog(raw)?;
    ensure!(
        parsed.prompts.duplicates.is_empty(),
        "duplicate prompt ids in catalog: {}",
        parsed.prompts.duplicates.join(", ")
    );
    let mut prompts = BTreeMap::new();
    for (id, entry) in parsed.prompts.entries {
        prompts.insert(id.clone(), build_entry(id, entry));
    }
    Ok(PromptCatalog {
        schema_version: parsed.schema_version,
        about: parsed.about,
        prompts,
        policy: parsed.policy,
        reason_codes: parsed.reason_codes,
    })
}

/// Load the embedded `data/prompts.json` catalog.
pub fn load_catalog() -> Result<PromptCatalog> {
    parse_catalog_json(EMBEDDED_PROMPTS_JSON)
}

/// Return the single prompt entry with exact identifier `id`.
pub fn show_prompt(id: &str) -> Result<PromptEntry> {
    let trimmed = id.trim();
    ensure!(!trimmed.is_empty(), "prompt id must not be empty");
    let catalog = load_catalog()?;
    catalog
        .prompts
        .get(trimmed)
        .cloned()
        .ok_or_else(|| anyhow!("unknown prompt id: {trimmed}"))
}

fn resolve_role_name(catalog: &PromptCatalog, requested: &str) -> Option<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    let available: BTreeSet<String> = catalog
        .prompts
        .values()
        .flat_map(|entry| entry.roles.iter().cloned())
        .collect();
    if available.contains(trimmed) {
        return Some(trimmed.to_string());
    }
    let underscored = trimmed.replace('-', "_");
    if available.contains(&underscored) {
        return Some(underscored);
    }
    None
}

/// Find prompt entries matching `query` (case-insensitive substring over id,
/// title, body, and slot names/descriptions), optionally filtered by `role`.
pub fn find_prompts(query: &str, role: Option<&str>) -> Result<Vec<PromptEntry>> {
    let catalog = load_catalog()?;
    let needle = query.trim().to_ascii_lowercase();
    let role_filter = match role {
        Some(raw) => {
            let trimmed = raw.trim();
            ensure!(!trimmed.is_empty(), "role filter must not be empty");
            Some(resolve_role_name(&catalog, trimmed).unwrap_or_else(|| trimmed.to_string()))
        }
        None => None,
    };

    let mut matches = Vec::new();
    for entry in catalog.prompts.values() {
        if let Some(wanted) = role_filter.as_deref()
            && !entry.roles.iter().any(|r| r == wanted)
        {
            continue;
        }
        let hit = if needle.is_empty() {
            true
        } else {
            entry.id.to_ascii_lowercase().contains(&needle)
                || entry.title.to_ascii_lowercase().contains(&needle)
                || entry.body.to_ascii_lowercase().contains(&needle)
                || entry.slots.iter().any(|(k, v)| {
                    k.to_ascii_lowercase().contains(&needle)
                        || v.to_ascii_lowercase().contains(&needle)
                })
        };
        if hit {
            matches.push(entry.clone());
        }
    }
    Ok(matches)
}

fn is_valid_slot_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Extract `${name}` placeholders and report malformed `${` sequences.
fn scan_placeholders(text: &str) -> (BTreeSet<String>, Vec<String>) {
    let mut found = BTreeSet::new();
    let mut malformed = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i + 1 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'{' {
            let start = i + 2;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'}' {
                j += 1;
            }
            if j >= bytes.len() {
                let preview: String = text[i..].chars().take(24).collect();
                malformed.push(format!("unclosed placeholder near `{preview}`"));
                break;
            }
            let name = &text[start..j];
            if !is_valid_slot_name(name) {
                malformed.push(format!("invalid placeholder `${{{name}}}`"));
            } else {
                found.insert(name.to_string());
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }

    (found, malformed)
}

fn push_issue(issues: &mut Vec<PromptCheckIssue>, id: &str, kind: &str, message: String) {
    issues.push(PromptCheckIssue {
        id: id.to_string(),
        kind: kind.to_string(),
        message,
    });
}

/// Validate an arbitrary prompt catalog JSON document.
pub fn check_catalog_json(raw: &str) -> Result<PromptCheckReport> {
    let parsed = parse_raw_catalog(raw)?;
    let mut issues = Vec::new();
    let mut role_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut role_set = BTreeSet::new();
    let known_roles: BTreeSet<&str> = KNOWN_ROLES.iter().copied().collect();

    if parsed.schema_version != EXPECTED_SCHEMA_VERSION {
        push_issue(
            &mut issues,
            "<catalog>",
            "schema_version",
            format!(
                "expected schema_version {EXPECTED_SCHEMA_VERSION}, found {}",
                parsed.schema_version
            ),
        );
    }

    for dup in &parsed.prompts.duplicates {
        push_issue(
            &mut issues,
            dup,
            "duplicate_id",
            format!("duplicate prompt id `{dup}`"),
        );
    }

    let entry_count = parsed.prompts.entries.len();
    for (id, raw_entry) in parsed.prompts.entries {
        if id.trim().is_empty() {
            push_issue(
                &mut issues,
                &id,
                "empty_id",
                "prompt id must not be empty or whitespace".to_string(),
            );
        }

        let entry = build_entry(id, raw_entry);

        if entry.title.trim().is_empty() {
            push_issue(
                &mut issues,
                &entry.id,
                "empty_title",
                "prompt title must not be empty".to_string(),
            );
        }

        if entry.text.is_empty() || entry.body.trim().is_empty() {
            push_issue(
                &mut issues,
                &entry.id,
                "empty_body",
                "prompt text/body must not be empty".to_string(),
            );
        }

        if entry.roles.is_empty() {
            push_issue(
                &mut issues,
                &entry.id,
                "empty_roles",
                "prompt must assign at least one role".to_string(),
            );
        }

        let mut seen_entry_roles = BTreeSet::new();
        for role in &entry.roles {
            if role.trim().is_empty() || !known_roles.contains(role.as_str()) {
                push_issue(
                    &mut issues,
                    &entry.id,
                    "invalid_role",
                    format!("unknown or invalid role `{role}`"),
                );
            } else {
                role_set.insert(role.clone());
                if seen_entry_roles.insert(role.clone()) {
                    *role_counts.entry(role.clone()).or_insert(0) += 1;
                }
            }
        }

        for slot_name in entry.slots.keys() {
            if !is_valid_slot_name(slot_name) {
                push_issue(
                    &mut issues,
                    &entry.id,
                    "invalid_slot_name",
                    format!("slot name `{slot_name}` must match [A-Za-z0-9_]+"),
                );
            }
        }

        let (used_slots, malformed) = scan_placeholders(&entry.body);
        for msg in malformed {
            push_issue(&mut issues, &entry.id, "malformed_placeholder", msg);
        }

        let declared_slots: BTreeSet<String> = entry.slots.keys().cloned().collect();
        for used in used_slots.difference(&declared_slots) {
            push_issue(
                &mut issues,
                &entry.id,
                "undeclared_slot",
                format!("placeholder `${{{used}}}` is used in text but missing from slots"),
            );
        }
        for unused in declared_slots.difference(&used_slots) {
            push_issue(
                &mut issues,
                &entry.id,
                "unused_slot",
                format!("slot `{unused}` is declared in slots but never used in text"),
            );
        }
    }

    Ok(PromptCheckReport {
        schema_version: parsed.schema_version,
        ok: issues.is_empty(),
        entry_count,
        roles: role_set.into_iter().collect(),
        role_counts,
        issues,
    })
}

/// Validate the embedded `data/prompts.json` catalog.
pub fn check_catalog() -> Result<PromptCheckReport> {
    check_catalog_json(EMBEDDED_PROMPTS_JSON)
}

/// Group all prompts assigned to `role` by their leading ID prefix.
///
/// Accepts any exact role name in `prompts.json` (and hyphenated aliases like
/// `test-designer` that resolve to an existing underscore role name such as
/// `test_designer`).
pub fn render_role_view(role: &str) -> Result<RoleView> {
    let catalog = load_catalog()?;
    let valid_roles = catalog.roles();
    let canonical = resolve_role_name(&catalog, role).ok_or_else(|| {
        anyhow!(
            "unknown role `{}`; valid roles: {}",
            role.trim(),
            valid_roles.join(", ")
        )
    })?;

    let mut grouped: BTreeMap<String, Vec<PromptEntry>> = BTreeMap::new();
    let mut shared_slots = BTreeSet::new();
    let mut entry_count = 0usize;
    let mut total_characters = 0usize;

    for entry in catalog.prompts.values() {
        if !entry.roles.iter().any(|r| r == &canonical) {
            continue;
        }
        let prefix = entry
            .id
            .split('.')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&entry.id)
            .to_string();
        entry_count += 1;
        total_characters += entry.characters;
        for slot in entry.slots.keys() {
            shared_slots.insert(slot.clone());
        }
        grouped.entry(prefix).or_default().push(entry.clone());
    }

    let groups = grouped
        .into_iter()
        .map(|(prefix, entries)| RoleGroup { prefix, entries })
        .collect();

    Ok(RoleView {
        schema_version: catalog.schema_version,
        role: canonical,
        entry_count,
        total_characters,
        groups,
        shared_slots: shared_slots.into_iter().collect(),
    })
}

fn value_arg(args: &[String], flag: &str) -> Result<Option<String>> {
    if let Some(pos) = args.iter().position(|arg| arg == flag) {
        let value = args
            .get(pos + 1)
            .ok_or_else(|| anyhow!("{flag} requires a value"))?;
        return Ok(Some(value.clone()));
    }
    let prefix = format!("{flag}=");
    Ok(args
        .iter()
        .find_map(|arg| arg.strip_prefix(&prefix).map(ToString::to_string)))
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn positional_arg(args: &[String], value_flags: &[&str]) -> Option<String> {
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

fn format_entry_text(entry: &PromptEntry) -> String {
    let mut out = String::new();
    out.push_str(&format!("id: {}\n", entry.id));
    out.push_str(&format!("roles: {}\n", entry.roles.join(", ")));
    out.push_str(&format!("title: {}\n", entry.title));
    out.push_str(&format!("characters: {}\n", entry.characters));
    if !entry.slots.is_empty() {
        out.push_str("slots:\n");
        for (name, desc) in &entry.slots {
            out.push_str(&format!("  {name}: {desc}\n"));
        }
    }
    out.push('\n');
    out.push_str(&entry.body);
    out
}

fn format_check_report(report: &PromptCheckReport, as_json: bool) -> Result<String> {
    let rendered = if as_json {
        serde_json::to_string_pretty(report)?
    } else if report.ok {
        format!(
            "ok: {} prompts across {} roles, 0 issues",
            report.entry_count,
            report.roles.len()
        )
    } else {
        let mut lines = vec![format!(
            "failed: {} prompts, {} issues",
            report.entry_count,
            report.issues.len()
        )];
        for issue in &report.issues {
            lines.push(format!(
                "  [{}] {}: {}",
                issue.kind, issue.id, issue.message
            ));
        }
        lines.join("\n")
    };
    if !report.ok {
        bail!("{rendered}");
    }
    Ok(rendered)
}

/// CLI dispatcher for extended prompts subcommands:
/// - `show <id> [--json]`
/// - `find <query> [--role <r>] [--json]`
/// - `check [--json]`
/// - `role <role> [--json]`
///
/// The existing `list` subcommand remains owned by `main.rs`.
pub fn run_prompts_ext_cli(args: &[String]) -> Result<String> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &args[..] } else { &args[1..] };
    let as_json = has_flag(rest, "--json");

    match sub {
        "show" => {
            let id = positional_arg(rest, &[])
                .ok_or_else(|| anyhow!("usage: sub-nano-rust prompts show <id> [--json]"))?;
            let entry = show_prompt(&id)?;
            if as_json {
                Ok(serde_json::to_string_pretty(&entry)?)
            } else {
                Ok(format_entry_text(&entry))
            }
        }
        "find" => {
            let query = positional_arg(rest, &["--role"])
                .ok_or_else(|| {
                    anyhow!("usage: sub-nano-rust prompts find <query> [--role <r>] [--json]")
                })?;
            let role = value_arg(rest, "--role")?;
            let entries = find_prompts(&query, role.as_deref())?;
            if as_json {
                Ok(serde_json::to_string_pretty(&serde_json::json!({
                    "schema_version": EXPECTED_SCHEMA_VERSION,
                    "query": query,
                    "role": role,
                    "count": entries.len(),
                    "entries": entries,
                }))?)
            } else {
                let mut lines = Vec::with_capacity(entries.len());
                for entry in &entries {
                    lines.push(format!(
                        "{}  {:>6}  {}  {}",
                        entry.id,
                        entry.characters,
                        entry.roles.join(","),
                        entry.title
                    ));
                }
                Ok(lines.join("\n"))
            }
        }
        "check" => {
            let report = check_catalog()?;
            format_check_report(&report, as_json)
        }
        "role" => {
            let role = positional_arg(rest, &[])
                .ok_or_else(|| anyhow!("usage: sub-nano-rust prompts role <role> [--json]"))?;
            let view = render_role_view(&role)?;
            if as_json {
                Ok(serde_json::to_string_pretty(&view)?)
            } else {
                let mut lines = vec![format!(
                    "role: {} ({} prompts, {} chars, {} groups)",
                    view.role,
                    view.entry_count,
                    view.total_characters,
                    view.groups.len()
                )];
                for group in &view.groups {
                    lines.push(format!(
                        "  [{}] ({} entries)",
                        group.prefix,
                        group.entries.len()
                    ));
                    for entry in &group.entries {
                        lines.push(format!("    {}  {}", entry.id, entry.title));
                    }
                }
                Ok(lines.join("\n"))
            }
        }
        _ => bail!(
            "usage: sub-nano-rust prompts <show <id>|find <query> [--role <r>]|check|role <role>> [--json]"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn embedded_catalog_loads_with_real_counts_and_roles() {
        let catalog = load_catalog().expect("embedded prompts.json must parse");
        assert_eq!(catalog.schema_version, 1);
        assert!(!catalog.about.is_empty());
        assert_eq!(catalog.prompts.len(), 471);
        assert!(catalog.policy.is_some());
        assert!(catalog.reason_codes.is_some());

        let expected_roles: Vec<String> = KNOWN_ROLES.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(catalog.roles(), expected_roles);
    }

    #[test]
    fn check_catalog_passes_on_embedded_prompts_json() {
        let report = check_catalog().expect("check_catalog must succeed");
        assert!(report.ok, "unexpected issues: {:?}", report.issues);
        assert!(report.issues.is_empty());
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.entry_count, 471);
        assert_eq!(report.roles.len(), 9);
        assert_eq!(report.role_counts.get("author"), Some(&205));
        assert_eq!(report.role_counts.get("controller"), Some(&12));
        assert_eq!(report.role_counts.get("examiner"), Some(&5));
        assert_eq!(report.role_counts.get("host"), Some(&76));
        assert_eq!(report.role_counts.get("judge"), Some(&3));
        assert_eq!(report.role_counts.get("review_chat"), Some(&4));
        assert_eq!(report.role_counts.get("solver"), Some(&2));
        assert_eq!(report.role_counts.get("test_designer"), Some(&234));
        assert_eq!(report.role_counts.get("test_reviewer"), Some(&33));
    }

    #[test]
    fn check_catalog_json_detects_all_issue_kinds() {
        let bad = r#"{
            "schema_version": 2,
            "prompts": {
                "": {
                    "roles": ["author"],
                    "title": "",
                    "text": []
                },
                "dup.entry": {
                    "roles": ["not_a_real_role"],
                    "title": "First",
                    "slots": {"unused": "desc", "bad-slot": "desc"},
                    "text": ["uses ${missing} and ${bad"]
                },
                "dup.entry": {
                    "roles": [],
                    "title": "Second",
                    "text": ["hello ${}"]
                }
            }
        }"#;
        let report = check_catalog_json(bad).expect("report should still deserialize");
        assert!(!report.ok);
        let kinds: BTreeSet<&str> = report.issues.iter().map(|i| i.kind.as_str()).collect();
        assert!(kinds.contains("schema_version"));
        assert!(kinds.contains("empty_id"));
        assert!(kinds.contains("empty_title"));
        assert!(kinds.contains("empty_body"));
        assert!(kinds.contains("duplicate_id"));
        assert!(kinds.contains("invalid_role"));
        assert!(kinds.contains("empty_roles"));
        assert!(kinds.contains("invalid_slot_name"));
        assert!(kinds.contains("undeclared_slot"));
        assert!(kinds.contains("unused_slot"));
        assert!(kinds.contains("malformed_placeholder"));

        let err = parse_catalog_json(bad).expect_err("duplicate ID must error");
        assert!(err.to_string().contains("duplicate prompt ids"));
    }

    #[test]
    fn show_prompt_returns_known_entry_and_rejects_unknown_id() {
        let entry = show_prompt("author.prompt").expect("author.prompt must exist");
        assert_eq!(entry.id, "author.prompt");
        assert_eq!(entry.roles, vec!["author".to_string()]);
        assert_eq!(entry.characters, entry.body.chars().count());
        assert!(entry.body.contains("${worktree}"));
        let slots = entry.sorted_slot_names();
        assert!(slots.contains(&"worktree".to_string()));
        assert!(slots.contains(&"plan_path".to_string()));
        assert!(slots.windows(2).all(|w| w[0] <= w[1]));

        let err = show_prompt("does.not.exist").expect_err("unknown id must error");
        assert!(err.to_string().contains("unknown prompt id"));
        assert!(show_prompt("   ").is_err());
    }

    #[test]
    fn find_prompts_filters_by_query_and_role() {
        let all = find_prompts("selfcheck", None).expect("find should succeed");
        assert!(!all.is_empty());
        assert!(all.iter().any(|e| e.id == "author.prompt.selfcheck"));

        let author_only =
            find_prompts("selfcheck", Some("author")).expect("role-filtered find should succeed");
        assert!(!author_only.is_empty());
        assert!(
            author_only
                .iter()
                .all(|e| e.roles.iter().any(|r| r == "author"))
        );

        let hyphen_alias =
            find_prompts("", Some("test-designer")).expect("hyphen alias should resolve");
        assert_eq!(hyphen_alias.len(), 234);

        let none = find_prompts("zzzz_no_such_prompt_token_9999", None).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn render_role_view_groups_real_roles_and_rejects_unknown_role() {
        for role in KNOWN_ROLES {
            let view = render_role_view(role).expect("every real role must render");
            assert_eq!(view.role, *role);
            assert_eq!(view.schema_version, 1);
            assert!(view.entry_count > 0);
            assert!(view.total_characters > 0);
            let sum: usize = view.groups.iter().map(|g| g.entries.len()).sum();
            assert_eq!(sum, view.entry_count);
        }

        let td = render_role_view("test-designer").expect("test-designer alias must work");
        assert_eq!(td.role, "test_designer");
        assert_eq!(td.entry_count, 234);

        let err = render_role_view("reviewer").expect_err("fake role reviewer must error");
        assert!(err.to_string().contains("test_reviewer"));
        assert!(err.to_string().contains("unknown role"));
    }

    #[test]
    fn run_prompts_ext_cli_handles_all_subcommands_and_errors() {
        let show_json =
            run_prompts_ext_cli(&args(&["show", "author.prompt", "--json"])).expect("show --json");
        let parsed: PromptEntry = serde_json::from_str(&show_json).expect("valid PromptEntry JSON");
        assert_eq!(parsed.id, "author.prompt");

        let show_txt = run_prompts_ext_cli(&args(&["show", "author.prompt"])).expect("show text");
        assert!(show_txt.contains("id: author.prompt"));
        assert!(show_txt.contains("slots:"));

        let find_json = run_prompts_ext_cli(&args(&[
            "find",
            "selfcheck",
            "--role",
            "author",
            "--json",
        ]))
        .expect("find --json");
        let find_val: Value = serde_json::from_str(&find_json).expect("valid find JSON");
        assert!(find_val["count"].as_u64().unwrap() > 0);

        let find_eq =
            run_prompts_ext_cli(&args(&["find", "selfcheck", "--role=author"])).expect("find text");
        assert!(find_eq.contains("author.prompt.selfcheck"));

        let check_json = run_prompts_ext_cli(&args(&["check", "--json"])).expect("check --json");
        let report: PromptCheckReport =
            serde_json::from_str(&check_json).expect("valid PromptCheckReport JSON");
        assert!(report.ok);

        let check_txt = run_prompts_ext_cli(&args(&["check"])).expect("check text");
        assert!(check_txt.starts_with("ok: 471 prompts across 9 roles"));

        let role_json =
            run_prompts_ext_cli(&args(&["role", "controller", "--json"])).expect("role --json");
        let view: RoleView = serde_json::from_str(&role_json).expect("valid RoleView JSON");
        assert_eq!(view.role, "controller");
        assert_eq!(view.entry_count, 12);

        let role_txt = run_prompts_ext_cli(&args(&["role", "host"])).expect("role text");
        assert!(role_txt.starts_with("role: host (76 prompts"));

        assert!(run_prompts_ext_cli(&args(&["list"])).is_err());
        assert!(run_prompts_ext_cli(&args(&["show"])).is_err());
        assert!(run_prompts_ext_cli(&args(&["find", "x", "--role"])).is_err());
        assert!(run_prompts_ext_cli(&args(&["role"])).is_err());
        assert!(run_prompts_ext_cli(&args(&[])).is_err());
    }

    #[test]
    fn scan_placeholders_handles_multibyte_utf8_unclosed_placeholder() {
        // Place 3-byte and 4-byte UTF-8 chars right across byte offset i + 24.
        let text = "prefix ${abcdefghijklmnopqé日本語🚀tail";
        let (found, malformed) = scan_placeholders(text);
        assert!(found.is_empty());
        assert_eq!(malformed.len(), 1);
        assert!(malformed[0].starts_with("unclosed placeholder near `${"));
        assert!(malformed[0].contains("é"));
    }

    #[test]
    fn failing_check_report_returns_err() {
        let bad = r#"{
            "schema_version": 1,
            "prompts": {
                "bad.entry": {
                    "roles": ["author"],
                    "title": "Bad",
                    "text": ["uses ${missing}"]
                }
            }
        }"#;
        let report = check_catalog_json(bad).expect("report parses");
        assert!(!report.ok);

        let text_err = format_check_report(&report, false)
            .expect_err("failing text check must return Err");
        assert!(text_err.to_string().contains("failed: 1 prompts"));
        assert!(text_err.to_string().contains("undeclared_slot"));

        let json_err = format_check_report(&report, true)
            .expect_err("failing json check must return Err");
        let parsed: PromptCheckReport =
            serde_json::from_str(&json_err.to_string()).expect("error body is valid JSON");
        assert!(!parsed.ok);
        assert_eq!(parsed.issues.len(), 1);
    }
}
