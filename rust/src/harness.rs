//! Front-door intake, single-viewer dashboard assembler, host concurrency
//! lane benchmark, and unified CLI entry point for Sub Nano Rust.
//!
//! Pure safe Rust (`anyhow`, `serde`, `serde_json`, `std`), edition 2024.
//! Zero `unsafe`, zero JS/Python runtime.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{a2ui, pe_gate, subberry};

/// Maximum number of AutoFA failure card surfaces attached to one dashboard
/// so total A2UI message and byte caps remain comfortably respected.
pub const MAX_DASHBOARD_FAILURE_CARDS: usize = 6;

/// Default token ceiling used when a caller does not specify one explicitly.
pub const DEFAULT_MAX_TOKENS: u64 = 1_000_000;

/// Default USD spend ceiling used when a caller does not specify one explicitly.
pub const DEFAULT_MAX_BUDGET_USD: f64 = 25.0;

/// Default session count for `harness bench-lanes`.
pub const DEFAULT_BENCH_SESSIONS: usize = 1_000;

/// Reasonable safety ceilings for lane validation (prevents typos/OOM without
/// artificially capping target size).
const MAX_SANE_WAITING_LIMIT: usize = 1_000_000;
const MAX_SANE_LLM_API: usize = 256;
const MAX_SANE_STATIC_SCAN: usize = 256;
const MAX_SANE_HEAVY_BUILD: usize = 64;
const MAX_SANE_REVIEWER: usize = 128;

// ---------------------------------------------------------------------------
// 1. Structured Front-Door Intake & Configuration
// ---------------------------------------------------------------------------

/// One structured front-door intake question asked before execution starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeQuestion {
    pub id: String,
    pub prompt: String,
    pub default_hint: String,
    pub required: bool,
}

/// Complete validated harness configuration produced by intake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessConfig {
    pub project_name: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    pub deliverables: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub approval_gates: Vec<String>,
    pub pattern: subberry::PatternSelection,
    pub lanes: subberry::LaneConfig,
    pub max_budget_usd: f64,
    pub max_tokens: u64,
}

/// Default concise front-door intake questions.
///
/// Designed to draw out a properly scoped target — whether small or large —
/// with no artificial limits, while forcing explicit scope, deliverables,
/// resource limits, and human approval gates.
pub fn default_intake_questions() -> Vec<IntakeQuestion> {
    vec![
        IntakeQuestion {
            id: "goal".to_owned(),
            prompt: "What concrete outcome defines success for this run?".to_owned(),
            default_hint: "State the end-to-end goal and how completion will be verified."
                .to_owned(),
            required: true,
        },
        IntakeQuestion {
            id: "target_path".to_owned(),
            prompt: "Which repository, binary, or directory is the primary target?".to_owned(),
            default_hint: "Path on disk (or leave blank for a new greenfield task).".to_owned(),
            required: false,
        },
        IntakeQuestion {
            id: "deliverables".to_owned(),
            prompt: "What exact artifacts must be produced before finishing?".to_owned(),
            default_hint: "Comma-separated outputs (e.g., code, tests, gate report, dashboard)."
                .to_owned(),
            required: true,
        },
        IntakeQuestion {
            id: "out_of_scope".to_owned(),
            prompt: "What paths, systems, or changes are strictly out of scope?".to_owned(),
            default_hint: "List frozen repos, prod services, or forbidden side effects."
                .to_owned(),
            required: true,
        },
        IntakeQuestion {
            id: "limits".to_owned(),
            prompt: "What spend (USD) and token budgets should cap this run?".to_owned(),
            default_hint: format!(
                "Default: ${DEFAULT_MAX_BUDGET_USD:.2} USD, {DEFAULT_MAX_TOKENS} tokens."
            ),
            required: true,
        },
        IntakeQuestion {
            id: "approval_gates".to_owned(),
            prompt: "Which checkpoints require explicit human approval before continuing?"
                .to_owned(),
            default_hint: "Scope changes, budget increases, destructive writes, and final delivery."
                .to_owned(),
            required: true,
        },
    ]
}

fn default_approval_gates() -> Vec<String> {
    vec![
        "scope_or_out_of_scope_change".to_owned(),
        "budget_or_lane_limit_increase".to_owned(),
        "external_or_destructive_action".to_owned(),
        "final_delivery_signoff".to_owned(),
    ]
}

fn derive_project_name(goal: &str, target_path: Option<&str>) -> String {
    if let Some(raw) = target_path.map(str::trim).filter(|s| !s.is_empty())
        && let Some(name) = Path::new(raw).file_name().and_then(|n| n.to_str())
        && !name.trim().is_empty()
    {
        return name.trim().to_owned();
    }
    let words: Vec<&str> = goal
        .split_whitespace()
        .take(4)
        .collect();
    if words.is_empty() {
        return "subnano-run".to_owned();
    }
    let slug: String = words
        .join("-")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "subnano-run".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Build a [`HarnessConfig`] using deterministic pattern routing and default
/// host-calibrated concurrency lanes.
pub fn build_harness_config(
    goal: &str,
    target_path: Option<&str>,
    budget_usd: f64,
    max_tokens: u64,
    deliverables: Vec<String>,
    out_of_scope: Vec<String>,
) -> HarnessConfig {
    let trimmed_goal = goal.trim();
    let normalized_target = target_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let project_name = derive_project_name(trimmed_goal, normalized_target.as_deref());
    let pattern = subberry::select_pattern(trimmed_goal);
    let lanes = subberry::LaneConfig::default();

    HarnessConfig {
        project_name,
        goal: trimmed_goal.to_owned(),
        target_path: normalized_target,
        deliverables,
        out_of_scope,
        approval_gates: default_approval_gates(),
        pattern,
        lanes,
        max_budget_usd: budget_usd,
        max_tokens,
    }
}

/// Validate required fields, finite non-negative budgets, and sane lane bounds.
pub fn validate_harness_config(config: &HarnessConfig) -> Result<()> {
    if config.goal.trim().is_empty() {
        bail!("harness config goal must be non-empty");
    }
    if config.project_name.trim().is_empty() {
        bail!("harness config project_name must be non-empty");
    }
    if !config.max_budget_usd.is_finite() || config.max_budget_usd < 0.0 {
        bail!(
            "harness config max_budget_usd must be finite and non-negative, got {}",
            config.max_budget_usd
        );
    }

    let lanes = config.lanes;
    if lanes.waiting_limit == 0 || lanes.waiting_limit > MAX_SANE_WAITING_LIMIT {
        bail!(
            "lane waiting_limit {} must be in 1..={MAX_SANE_WAITING_LIMIT}",
            lanes.waiting_limit
        );
    }
    if lanes.llm_api == 0 || lanes.llm_api > MAX_SANE_LLM_API {
        bail!(
            "lane llm_api {} must be in 1..={MAX_SANE_LLM_API}",
            lanes.llm_api
        );
    }
    if lanes.static_scan == 0 || lanes.static_scan > MAX_SANE_STATIC_SCAN {
        bail!(
            "lane static_scan {} must be in 1..={MAX_SANE_STATIC_SCAN}",
            lanes.static_scan
        );
    }
    if lanes.heavy_build == 0 || lanes.heavy_build > MAX_SANE_HEAVY_BUILD {
        bail!(
            "lane heavy_build {} must be in 1..={MAX_SANE_HEAVY_BUILD}",
            lanes.heavy_build
        );
    }
    if lanes.reviewer == 0 || lanes.reviewer > MAX_SANE_REVIEWER {
        bail!(
            "lane reviewer {} must be in 1..={MAX_SANE_REVIEWER}",
            lanes.reviewer
        );
    }

    Ok(())
}

/// Convert a [`subberry::PatternSelection`]'s lane mix into a calibrated [`subberry::LaneConfig`].
pub fn recommended_lane_config(selection: &subberry::PatternSelection) -> subberry::LaneConfig {
    let mix = selection.lane_mix;
    subberry::LaneConfig {
        waiting_limit: mix.waiting,
        llm_api: mix.llm_api,
        static_scan: mix.static_scan,
        heavy_build: mix.heavy_build,
        reviewer: mix.reviewer,
    }
    .calibrated()
}

// ---------------------------------------------------------------------------
// 2. Single-Viewer Dashboard Assembler
// ---------------------------------------------------------------------------

/// Inputs for assembling a self-contained A2UI v0.9.1 single-viewer HTML dashboard.
#[derive(Debug, Clone)]
pub struct DashboardOptions {
    pub title: String,
    pub host_label: String,
    pub gate_result_path: Option<PathBuf>,
    pub cards_jsonl_or_json_path: Option<PathBuf>,
    pub zword_summary: Option<Value>,
    pub config: HarnessConfig,
}

#[derive(Debug, Clone)]
struct LoadedFailureCard {
    card_id: String,
    fault_kind: String,
    summary: String,
    evidence_lines: Vec<String>,
}

fn value_as_display_string(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

fn normalize_selection_table_for_a2ui(table: &pe_gate::SelectionTable) -> Value {
    let mut rows = Vec::with_capacity(table.functions.len());
    for decision in &table.functions {
        let mut obj = Map::new();
        obj.insert("name".to_owned(), json!(decision.function));
        obj.insert("function".to_owned(), json!(decision.function));
        obj.insert("winner".to_owned(), json!(decision.implementation.as_str()));
        obj.insert(
            "implementation".to_owned(),
            json!(decision.implementation.as_str()),
        );
        obj.insert("reason".to_owned(), json!(decision.reason));
        if let Some(m) = decision.metrics {
            obj.insert(
                "wall_ms".to_owned(),
                json!(format!("{:.3}", m.wall_s * 1_000.0)),
            );
            obj.insert(
                "cpu_ms".to_owned(),
                json!(format!("{:.3}", m.cpu_s * 1_000.0)),
            );
            obj.insert(
                "rss_kb".to_owned(),
                json!(format!("{:.0}", m.peak_mib * 1_024.0)),
            );
        }
        rows.push(Value::Object(obj));
    }
    json!({
        "gate": table.gate,
        "gate_sha256": table.gate_sha256,
        "counts": {
            "original": table.counts.original,
            "rust": table.counts.rust,
            "cpp": table.counts.cpp,
        },
        "functions": rows,
    })
}

fn normalize_raw_selection_json_for_a2ui(mut value: Value) -> Value {
    let has_winner_key = |obj: &Map<String, Value>| {
        ["winner", "backend", "selected", "impl", "source", "target"]
            .iter()
            .any(|k| obj.contains_key(*k))
    };

    let arr_opt = match &mut value {
        Value::Array(items) => Some(items),
        Value::Object(map) => ["functions", "selections", "entries"]
            .into_iter()
            .find(|k| map.get(*k).is_some_and(Value::is_array))
            .and_then(|k| map.get_mut(k))
            .and_then(Value::as_array_mut),
        _ => None,
    };
    if let Some(arr) = arr_opt {
        for item in arr {
            if let Some(obj) = item.as_object_mut()
                && !has_winner_key(obj)
                && let Some(impl_val) = obj.get("implementation").cloned()
            {
                obj.insert("winner".to_owned(), impl_val);
            }
        }
    }
    value
}

fn load_pe_gate_selection_value(path: &Path) -> Result<(Value, String)> {
    let raw_bytes = fs::read(path)
        .with_context(|| format!("reading PE gate file {}", path.display()))?;
    let gate_sha = subberry::sha256_hex(&raw_bytes);
    let raw_text = std::str::from_utf8(&raw_bytes)
        .with_context(|| format!("PE gate file {} is not valid UTF-8", path.display()))?;

    // 1. Try strict `pe_gate::SelectionTable` (`selection.json`).
    if let Ok(table) = serde_json::from_str::<pe_gate::SelectionTable>(raw_text) {
        let detail = format!(
            "loaded selection table ({} orig / {} rust / {} cpp)",
            table.counts.original, table.counts.rust, table.counts.cpp
        );
        return Ok((normalize_selection_table_for_a2ui(&table), detail));
    }

    // 2. Try `pe_gate::GateResult` (`result.json`) and run live selection.
    if let Ok(gate) = serde_json::from_str::<pe_gate::GateResult>(raw_text)
        && (!gate.behavior.is_empty() || !gate.summary.is_empty())
    {
        let path_str = path.display().to_string();
        let table = pe_gate::select_implementations(
            &gate,
            &path_str,
            &gate_sha,
            pe_gate::SelectionThresholds::default(),
        )
        .with_context(|| format!("running live PE gate selection on {}", path.display()))?;
        let detail = format!(
            "live selection ({} orig / {} rust / {} cpp)",
            table.counts.original, table.counts.rust, table.counts.cpp
        );
        return Ok((normalize_selection_table_for_a2ui(&table), detail));
    }

    // 3. Fallback: accept generic selection JSON understood by `a2ui::pe_gate_surface`.
    let parsed: Value = serde_json::from_str(raw_text)
        .with_context(|| format!("parsing PE gate JSON {}", path.display()))?;
    let recognized = parsed.is_array()
        || parsed
            .as_object()
            .is_some_and(|obj| {
                obj.contains_key("functions")
                    || obj.contains_key("selections")
                    || obj.contains_key("entries")
            });
    if !recognized {
        bail!(
            "file {} is neither a GateResult nor a recognized selection JSON",
            path.display()
        );
    }
    let normalized = normalize_raw_selection_json_for_a2ui(parsed);
    Ok((normalized, "loaded raw selection JSON".to_owned()))
}

fn parse_single_failure_card(val: &Value, index: usize) -> LoadedFailureCard {
    let fallback_id = format!("card-{}", index + 1);
    let obj = val.as_object();

    let card_id = obj
        .and_then(|m| {
            ["card_id", "id", "fingerprint", "name"]
                .iter()
                .find_map(|k| m.get(*k))
        })
        .map(value_as_display_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_id);

    let fault_kind = obj
        .and_then(|m| {
            ["fault_kind", "kind", "category", "failure_kind", "taxonomy"]
                .iter()
                .find_map(|k| m.get(*k))
        })
        .map(value_as_display_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_owned());

    let summary = obj
        .and_then(|m| {
            ["summary", "message", "title", "description", "reason"]
                .iter()
                .find_map(|k| m.get(*k))
        })
        .map(value_as_display_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| value_as_display_string(val));

    let evidence_lines = obj
        .and_then(|m| {
            ["evidence_lines", "evidence", "traces", "lines"]
                .iter()
                .find_map(|k| m.get(*k))
        })
        .map(|ev| match ev {
            Value::Array(items) => items.iter().map(value_as_display_string).collect(),
            Value::String(s) => s
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_owned)
                .collect(),
            Value::Null => Vec::new(),
            other => vec![other.to_string()],
        })
        .unwrap_or_default();

    LoadedFailureCard {
        card_id,
        fault_kind,
        summary,
        evidence_lines,
    }
}

fn load_failure_cards(path: &Path) -> Result<(Vec<LoadedFailureCard>, usize)> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("reading AutoFA cards file {}", path.display()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok((Vec::new(), 0));
    }

    let raw_values: Vec<Value> = if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        match val {
            Value::Array(items) => items,
            Value::Object(ref map) => {
                if let Some(items) = map.get("cards").and_then(Value::as_array) {
                    items.clone()
                } else {
                    vec![val]
                }
            }
            other => bail!(
                "expected AutoFA cards JSON object or array in {}, found {other}",
                path.display()
            ),
        }
    } else {
        let mut items = Vec::new();
        for (line_idx, line) in trimmed.lines().enumerate() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            let item: Value = serde_json::from_str(l).with_context(|| {
                format!(
                    "parsing AutoFA JSONL line {} in {}",
                    line_idx + 1,
                    path.display()
                )
            })?;
            items.push(item);
        }
        items
    };

    let total = raw_values.len();
    let cards = raw_values
        .iter()
        .take(MAX_DASHBOARD_FAILURE_CARDS)
        .enumerate()
        .map(|(idx, val)| parse_single_failure_card(val, idx))
        .collect();
    Ok((cards, total))
}

fn extract_string_list(obj: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|k| obj.get(*k))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(value_as_display_string).collect())
        .unwrap_or_default()
}

fn build_zword_surface_msgs(surface_id: &str, summary_json: &Value) -> Vec<String> {
    if let Some(obj) = summary_json.as_object() {
        let binary_name = ["binary_name", "binary", "name", "file", "target"]
            .iter()
            .find_map(|k| obj.get(*k))
            .map(value_as_display_string)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "unknown.bin".to_owned());
        let summary = ["summary", "description", "status"]
            .iter()
            .find_map(|k| obj.get(*k))
            .map(value_as_display_string)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| summary_json.to_string());
        let exports = extract_string_list(obj, &["exports", "exported_functions"]);
        let export_refs: Vec<&str> = exports.iter().map(String::as_str).collect();
        let decompile = ["decompile_snippet", "decompile", "pseudocode", "code"]
            .iter()
            .find_map(|k| obj.get(*k))
            .map(value_as_display_string)
            .unwrap_or_default();
        let xrefs = extract_string_list(obj, &["xrefs", "cross_references"]);
        let xref_refs: Vec<&str> = xrefs.iter().map(String::as_str).collect();

        a2ui::zword_inspection_surface(
            surface_id,
            &binary_name,
            &summary,
            &export_refs,
            &decompile,
            &xref_refs,
        )
    } else {
        let rendered = value_as_display_string(summary_json);
        a2ui::zword_inspection_surface(surface_id, "unknown.bin", &rendered, &[], "", &[])
    }
}

fn apply_surface_messages(
    session: &mut a2ui::A2uiSession,
    surface_id: &str,
    msgs: &[String],
) -> Result<()> {
    session
        .apply_all(msgs)
        .map_err(|e| anyhow!("A2UI surface '{surface_id}' rejected: {e}"))?;
    session
        .snapshot(surface_id)
        .map_err(|e| anyhow!("A2UI surface '{surface_id}' snapshot invalid: {e}"))?;
    Ok(())
}

/// Assemble a validated, self-contained HTML5 dashboard combining live harness
/// basics with generative A2UI `v0.9.1` surfaces.
pub fn build_dashboard_html(opts: &DashboardOptions) -> Result<String> {
    validate_harness_config(&opts.config)?;

    let run_digest = subberry::sha256_hex(
        format!(
            "{}|{}|{}",
            opts.title,
            opts.config.goal,
            opts.config.target_path.as_deref().unwrap_or("")
        )
        .as_bytes(),
    );
    let run_id = format!("run-{}", &run_digest[..12]);

    let mut snapshot = a2ui::HarnessSnapshot::new(&opts.title, run_id);
    snapshot.pc = a2ui::PcStats::detect_local(&opts.host_label);

    let lanes = opts.config.lanes;
    snapshot.budget = a2ui::BudgetStatus {
        spend_usd: 0.0,
        limit_usd: opts.config.max_budget_usd,
        tokens_used: 0,
        token_limit: opts.config.max_tokens,
        lanes: vec![
            a2ui::LaneUsage {
                name: "waiting".to_owned(),
                active: 0,
                limit: lanes.waiting_limit,
            },
            a2ui::LaneUsage {
                name: "llm_api".to_owned(),
                active: 0,
                limit: lanes.llm_api,
            },
            a2ui::LaneUsage {
                name: "static_scan".to_owned(),
                active: 0,
                limit: lanes.static_scan,
            },
            a2ui::LaneUsage {
                name: "heavy_build".to_owned(),
                active: 0,
                limit: lanes.heavy_build,
            },
            a2ui::LaneUsage {
                name: "reviewer".to_owned(),
                active: 0,
                limit: lanes.reviewer,
            },
        ],
    };

    let primary_lane = opts.config.pattern.primary_lane;
    snapshot.roles = vec![
        a2ui::RoleStatus {
            role: "orchestrator".to_owned(),
            active: 1,
            queued: 0,
            completed: 1,
            failed: 0,
        },
        a2ui::RoleStatus {
            role: "llm_api".to_owned(),
            active: 0,
            queued: usize::from(primary_lane == subberry::LaneKind::LlmApi),
            completed: 0,
            failed: 0,
        },
        a2ui::RoleStatus {
            role: "static_scan".to_owned(),
            active: 0,
            queued: usize::from(primary_lane == subberry::LaneKind::StaticScan),
            completed: 0,
            failed: 0,
        },
        a2ui::RoleStatus {
            role: "heavy_build".to_owned(),
            active: 0,
            queued: usize::from(primary_lane == subberry::LaneKind::HeavyBuild),
            completed: 0,
            failed: 0,
        },
        a2ui::RoleStatus {
            role: "reviewer".to_owned(),
            active: 0,
            queued: usize::from(primary_lane == subberry::LaneKind::Reviewer),
            completed: 0,
            failed: 0,
        },
    ];

    snapshot.pending_approvals = opts
        .config
        .approval_gates
        .iter()
        .enumerate()
        .map(|(idx, gate)| a2ui::PendingApproval {
            id: format!("gate-{}", idx + 1),
            title: gate.replace('_', " "),
            reason: "Configured human approval checkpoint".to_owned(),
            surface_id: Some("config-form".to_owned()),
        })
        .collect();

    let mut session = a2ui::A2uiSession::new();
    let cfg_msgs = a2ui::config_form_surface(
        "config-form",
        lanes.llm_api,
        lanes.static_scan,
        lanes.heavy_build,
        lanes.reviewer,
        opts.config.max_budget_usd,
    );
    apply_surface_messages(&mut session, "config-form", &cfg_msgs)?;

    let mut stages = vec![
        a2ui::StageStatus {
            name: "intake".to_owned(),
            state: "done".to_owned(),
            detail: format!(
                "{} deliverables · {} out-of-scope rules",
                opts.config.deliverables.len(),
                opts.config.out_of_scope.len()
            ),
        },
        a2ui::StageStatus {
            name: "route".to_owned(),
            state: "done".to_owned(),
            detail: format!(
                "{} ({:?})",
                opts.config.pattern.pattern_name, opts.config.pattern.primary_lane
            ),
        },
    ];

    if let Some(gate_path) = &opts.gate_result_path {
        let (selection_val, detail) = load_pe_gate_selection_value(gate_path)?;
        let pe_msgs = a2ui::pe_gate_surface("pe-gate", &selection_val);
        apply_surface_messages(&mut session, "pe-gate", &pe_msgs)?;
        stages.push(a2ui::StageStatus {
            name: "pe_gate".to_owned(),
            state: "done".to_owned(),
            detail,
        });
    } else {
        stages.push(a2ui::StageStatus {
            name: "pe_gate".to_owned(),
            state: "skipped".to_owned(),
            detail: "no gate result path provided".to_owned(),
        });
    }

    if let Some(cards_path) = &opts.cards_jsonl_or_json_path {
        let (cards, total_cards) = load_failure_cards(cards_path)?;
        for (idx, card) in cards.iter().enumerate() {
            let sid = format!("autofa-card-{}", idx + 1);
            let ev_refs: Vec<&str> = card.evidence_lines.iter().map(String::as_str).collect();
            let msgs = a2ui::autofa_failure_card_surface(
                &sid,
                &card.card_id,
                &card.fault_kind,
                &card.summary,
                &ev_refs,
            );
            apply_surface_messages(&mut session, &sid, &msgs)?;
        }
        let detail = if total_cards > cards.len() {
            format!(
                "attached {} of {total_cards} cards (cap {MAX_DASHBOARD_FAILURE_CARDS})",
                cards.len()
            )
        } else {
            format!("attached {} card(s)", cards.len())
        };
        stages.push(a2ui::StageStatus {
            name: "autofa".to_owned(),
            state: "done".to_owned(),
            detail,
        });
    } else {
        stages.push(a2ui::StageStatus {
            name: "autofa".to_owned(),
            state: "skipped".to_owned(),
            detail: "no failure cards provided".to_owned(),
        });
    }

    if let Some(zword_summary) = &opts.zword_summary {
        let zw_msgs = build_zword_surface_msgs("zword-inspect", zword_summary);
        apply_surface_messages(&mut session, "zword-inspect", &zw_msgs)?;
        stages.push(a2ui::StageStatus {
            name: "zword".to_owned(),
            state: "done".to_owned(),
            detail: "inspection surface attached".to_owned(),
        });
    } else {
        stages.push(a2ui::StageStatus {
            name: "zword".to_owned(),
            state: "skipped".to_owned(),
            detail: "no Zword summary provided".to_owned(),
        });
    }

    stages.push(a2ui::StageStatus {
        name: "dashboard".to_owned(),
        state: "done".to_owned(),
        detail: format!("{} validated A2UI surface(s)", session.active_surface_ids().len()),
    });
    snapshot.stages = stages;

    Ok(a2ui::render_dashboard_html(&snapshot, &session))
}

// ---------------------------------------------------------------------------
// 3. Host Concurrency Lane Benchmark
// ---------------------------------------------------------------------------

/// Benchmark report exercising [`subberry::SessionManager`] and [`subberry::LanePool`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaneBenchReport {
    pub sessions: usize,
    pub admit_and_serialize_ms: f64,
    pub total_bytes: usize,
    pub bytes_per_session: f64,
    pub lane_config: subberry::LaneConfig,
    pub backpressure_verified: bool,
    pub logical_threads: usize,
}

fn verify_lane_backpressure(lane_config: subberry::LaneConfig) -> bool {
    let pool = subberry::LanePool::new(lane_config);
    for lane in [
        subberry::LaneKind::LlmApi,
        subberry::LaneKind::StaticScan,
        subberry::LaneKind::HeavyBuild,
        subberry::LaneKind::Reviewer,
    ] {
        let limit = pool.limit(lane);
        let mut guards = Vec::with_capacity(limit);
        for _ in 0..limit {
            match pool.acquire_guard(lane) {
                Some(g) => guards.push(g),
                None => return false,
            }
        }
        // Overflow must be cleanly refused.
        if pool.try_acquire(lane) {
            return false;
        }
        if pool.available(lane) != 0 {
            return false;
        }
        drop(guards);
        if pool.in_use(lane) != 0 {
            return false;
        }
    }

    // Also verify `SessionManager` enforces `waiting_limit` cleanly.
    let mut cap_mgr = subberry::SessionManager::new(subberry::LaneConfig {
        waiting_limit: 2,
        ..lane_config
    });
    let perms = subberry::Permissions::allow_only(["tool.read"]);
    let ok1 = cap_mgr
        .create_waiting_session("bp-1", "custody", perms.clone(), 10_000, 4, 8, 1_000)
        .is_ok();
    let ok2 = cap_mgr
        .create_waiting_session("bp-2", "custody", perms.clone(), 10_000, 4, 8, 1_000)
        .is_ok();
    let overflow = cap_mgr
        .create_waiting_session("bp-3", "custody", perms, 10_000, 4, 8, 1_000)
        .is_err_and(|e| e.code == subberry::ErrorCode::CapacityExceeded);
    ok1 && ok2 && overflow
}

/// Exercise `subberry::SessionManager` and `subberry::LanePool` directly on the
/// current host and verify lane caps refuse overflow cleanly.
pub fn run_lane_benchmark(sessions: usize) -> Result<LaneBenchReport> {
    if sessions == 0 {
        bail!("benchmark sessions count must be >= 1");
    }

    let mut lane_config = subberry::LaneConfig::default();
    if sessions > lane_config.waiting_limit {
        lane_config.waiting_limit = sessions;
    }

    let mut manager = subberry::SessionManager::new(lane_config);
    let perms = subberry::Permissions::allow_only(["tool.read", "model.chat"]);
    let start = Instant::now();
    let mut total_bytes = 0usize;

    for i in 0..sessions {
        let sid = format!("bench-{i:06}");
        let custody = format!("custody-{i:06}");
        manager
            .create_waiting_session(&sid, custody, perms.clone(), 60_000, 8, 16, 1_000)
            .map_err(|e| anyhow!("failed to admit waiting session {sid}: {e}"))?;
        let sess = manager
            .get(&sid)
            .ok_or_else(|| anyhow!("missing newly created session {sid}"))?;
        let jsonl = sess
            .to_jsonl()
            .map_err(|e| anyhow!("failed to serialize session {sid}: {e}"))?;
        total_bytes += jsonl.len();
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
    let waiting_cap_ok = if sessions == lane_config.waiting_limit {
        manager
            .create_waiting_session("bench-overflow", "custody-overflow", perms, 60_000, 8, 16, 1_000)
            .is_err_and(|e| e.code == subberry::ErrorCode::CapacityExceeded)
    } else {
        true
    };
    let backpressure_verified = waiting_cap_ok && verify_lane_backpressure(lane_config);

    let logical_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    Ok(LaneBenchReport {
        sessions,
        admit_and_serialize_ms: elapsed_ms,
        total_bytes,
        bytes_per_session: total_bytes as f64 / sessions as f64,
        lane_config,
        backpressure_verified,
        logical_threads,
    })
}

// ---------------------------------------------------------------------------
// 4. Unified CLI Entry Point
// ---------------------------------------------------------------------------

fn take_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| anyhow!("missing value for {flag}"))
}

fn write_text_with_parents(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating parent directory {}", parent.display()))?;
    }
    fs::write(path, content).with_context(|| format!("writing {}", path.display()))
}

fn default_host_label() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "local-host".to_owned())
}

fn usage_text() -> &'static str {
    "Usage:
  harness questions
  harness route \"<hint>\"
  harness intake --goal \"<text>\" [--target <path>] [--budget-usd <f>] [--max-tokens <n>] [--deliverable <text>]... [--out-of-scope <text>]... [--out <file.json>]
  harness dashboard --out <dashboard.html> [--title <text>] [--host <label>] [--goal <text>] [--target <path>] [--budget-usd <f>] [--max-tokens <n>] [--gate <result.json>] [--cards <cards.jsonl|json>] [--zword <summary.json>]
  harness bench-lanes [--sessions <n>]"
}

fn handle_intake(args: &[String]) -> Result<String> {
    let mut goal: Option<String> = None;
    let mut target: Option<String> = None;
    let mut budget_usd: f64 = DEFAULT_MAX_BUDGET_USD;
    let mut max_tokens: u64 = DEFAULT_MAX_TOKENS;
    let mut deliverables: Vec<String> = Vec::new();
    let mut out_of_scope: Vec<String> = Vec::new();
    let mut out_path: Option<PathBuf> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--goal" => goal = Some(take_flag_value(args, &mut i, "--goal")?),
            "--target" => target = Some(take_flag_value(args, &mut i, "--target")?),
            "--budget-usd" => {
                let raw = take_flag_value(args, &mut i, "--budget-usd")?;
                budget_usd = raw
                    .parse::<f64>()
                    .with_context(|| format!("invalid --budget-usd value '{raw}'"))?;
            }
            "--max-tokens" => {
                let raw = take_flag_value(args, &mut i, "--max-tokens")?;
                max_tokens = raw
                    .parse::<u64>()
                    .with_context(|| format!("invalid --max-tokens value '{raw}'"))?;
            }
            "--deliverable" => deliverables.push(take_flag_value(args, &mut i, "--deliverable")?),
            "--out-of-scope" => out_of_scope.push(take_flag_value(args, &mut i, "--out-of-scope")?),
            "--out" => out_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--out")?)),
            other => bail!("unknown flag for harness intake: '{other}'\n{}", usage_text()),
        }
        i += 1;
    }

    let goal = goal.ok_or_else(|| anyhow!("missing required --goal flag\n{}", usage_text()))?;
    let cfg = build_harness_config(
        &goal,
        target.as_deref(),
        budget_usd,
        max_tokens,
        deliverables,
        out_of_scope,
    );
    validate_harness_config(&cfg)?;

    let json = serde_json::to_string_pretty(&cfg).context("serializing harness config")?;
    if let Some(path) = out_path {
        write_text_with_parents(&path, &json)?;
    }
    Ok(json)
}

fn handle_route(args: &[String]) -> Result<String> {
    if args.is_empty() {
        bail!("missing hint for harness route\n{}", usage_text());
    }
    let hint = args.join(" ");
    let selection = subberry::select_pattern(&hint);
    let recommended_lanes = recommended_lane_config(&selection);
    let payload = json!({
        "hint": hint,
        "selection": selection,
        "recommended_lanes": recommended_lanes,
    });
    serde_json::to_string_pretty(&payload).context("serializing route output")
}

fn handle_dashboard(args: &[String]) -> Result<String> {
    let mut out_path: Option<PathBuf> = None;
    let mut title = "Sub Nano Rust — Harness Dashboard".to_owned();
    let mut host_label = default_host_label();
    let mut goal = "Generate Sub Nano Rust harness dashboard".to_owned();
    let mut target: Option<String> = None;
    let mut budget_usd = DEFAULT_MAX_BUDGET_USD;
    let mut max_tokens = DEFAULT_MAX_TOKENS;
    let mut gate_path: Option<PathBuf> = None;
    let mut cards_path: Option<PathBuf> = None;
    let mut zword_path: Option<PathBuf> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--out" => out_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--out")?)),
            "--title" => title = take_flag_value(args, &mut i, "--title")?,
            "--host" => host_label = take_flag_value(args, &mut i, "--host")?,
            "--goal" => goal = take_flag_value(args, &mut i, "--goal")?,
            "--target" => target = Some(take_flag_value(args, &mut i, "--target")?),
            "--budget-usd" => {
                let raw = take_flag_value(args, &mut i, "--budget-usd")?;
                budget_usd = raw
                    .parse::<f64>()
                    .with_context(|| format!("invalid --budget-usd value '{raw}'"))?;
            }
            "--max-tokens" => {
                let raw = take_flag_value(args, &mut i, "--max-tokens")?;
                max_tokens = raw
                    .parse::<u64>()
                    .with_context(|| format!("invalid --max-tokens value '{raw}'"))?;
            }
            "--gate" => gate_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--gate")?)),
            "--cards" => cards_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--cards")?)),
            "--zword" => zword_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--zword")?)),
            other => bail!("unknown flag for harness dashboard: '{other}'\n{}", usage_text()),
        }
        i += 1;
    }

    let out_path =
        out_path.ok_or_else(|| anyhow!("missing required --out flag\n{}", usage_text()))?;
    let zword_summary = match zword_path {
        Some(path) => {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("reading Zword summary {}", path.display()))?;
            let val: Value = serde_json::from_str(&text)
                .with_context(|| format!("parsing Zword summary JSON {}", path.display()))?;
            Some(val)
        }
        None => None,
    };

    let config = build_harness_config(
        &goal,
        target.as_deref(),
        budget_usd,
        max_tokens,
        vec!["dashboard.html".to_owned()],
        Vec::new(),
    );
    let opts = DashboardOptions {
        title,
        host_label,
        gate_result_path: gate_path,
        cards_jsonl_or_json_path: cards_path,
        zword_summary,
        config,
    };
    let html = build_dashboard_html(&opts)?;
    write_text_with_parents(&out_path, &html)?;

    let mut summary = String::new();
    let _ = write!(
        &mut summary,
        "wrote {} ({} bytes)",
        out_path.display(),
        html.len()
    );
    Ok(summary)
}

fn handle_bench_lanes(args: &[String]) -> Result<String> {
    let mut sessions = DEFAULT_BENCH_SESSIONS;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--sessions" => {
                let raw = take_flag_value(args, &mut i, "--sessions")?;
                sessions = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --sessions value '{raw}'"))?;
            }
            other => bail!("unknown flag for harness bench-lanes: '{other}'\n{}", usage_text()),
        }
        i += 1;
    }

    let report = run_lane_benchmark(sessions)?;
    serde_json::to_string_pretty(&report).context("serializing lane benchmark report")
}

/// Unified CLI entry point accepting arguments with or without a leading `"harness"`.
pub fn run_harness_cli(args: &[String]) -> Result<String> {
    let slice = match args.first().map(String::as_str) {
        Some("harness") => &args[1..],
        _ => args,
    };
    let Some((cmd, rest)) = slice.split_first() else {
        bail!("missing harness subcommand\n{}", usage_text());
    };

    match cmd.as_str() {
        "questions" => {
            if !rest.is_empty() {
                bail!("unexpected arguments for harness questions\n{}", usage_text());
            }
            serde_json::to_string_pretty(&default_intake_questions())
                .context("serializing intake questions")
        }
        "intake" => handle_intake(rest),
        "route" => handle_route(rest),
        "dashboard" => handle_dashboard(rest),
        "bench-lanes" => handle_bench_lanes(rest),
        "--help" | "-h" | "help" => Ok(usage_text().to_owned()),
        other => bail!("unknown harness subcommand '{other}'\n{}", usage_text()),
    }
}

// ---------------------------------------------------------------------------
// 5. Unit & Integration Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_test_dir(label: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "subnano-harness-test-{}-{}-{seq}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn archived_gate_result_path() -> PathBuf {
        if let Some(custom) = std::env::var_os("SUB_NANO_GATE_FIXTURE") {
            let path = PathBuf::from(custom);
            assert!(path.is_file(), "SUB_NANO_GATE_FIXTURE not found: {}", path.display());
            return path;
        }
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures/gate-rust-cpp/result.json");
        assert!(
            path.is_file(),
            "committed gate fixture missing at {}",
            path.display()
        );
        path
    }

    fn vec_strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn intake_questions_cover_scope_deliverables_limits_and_approvals() {
        let questions = default_intake_questions();
        assert!(questions.len() >= 5);
        let mut ids = BTreeSet::new();
        for q in &questions {
            assert!(!q.id.trim().is_empty());
            assert!(!q.prompt.trim().is_empty());
            assert!(!q.default_hint.trim().is_empty());
            assert!(ids.insert(q.id.as_str()), "duplicate question id {}", q.id);
        }
        assert!(ids.contains("goal"));
        assert!(ids.contains("deliverables"));
        assert!(ids.contains("out_of_scope"));
        assert!(ids.contains("limits"));
        assert!(ids.contains("approval_gates"));
    }

    #[test]
    fn build_and_validate_harness_config() {
        let cfg = build_harness_config(
            "Run implement-review loop on PE fixture",
            Some(r"C:\repo\zword"),
            40.0,
            500_000,
            vec!["selection.json".to_owned(), "dashboard.html".to_owned()],
            vec!["docs/".to_owned()],
        );
        assert_eq!(cfg.project_name, "zword");
        assert_eq!(cfg.pattern.pattern, subberry::PatternId::EvaluatorOptimizer);
        assert_eq!(cfg.lanes, subberry::LaneConfig::default());
        assert_eq!(cfg.max_budget_usd, 40.0);
        assert_eq!(cfg.max_tokens, 500_000);
        assert!(!cfg.approval_gates.is_empty());
        assert!(validate_harness_config(&cfg).is_ok());

        let mut bad_goal = cfg.clone();
        bad_goal.goal = "   ".to_owned();
        assert!(validate_harness_config(&bad_goal).is_err());

        let mut neg_budget = cfg.clone();
        neg_budget.max_budget_usd = -0.01;
        assert!(validate_harness_config(&neg_budget).is_err());

        let mut nan_budget = cfg.clone();
        nan_budget.max_budget_usd = f64::NAN;
        assert!(validate_harness_config(&nan_budget).is_err());

        let mut inf_budget = cfg.clone();
        inf_budget.max_budget_usd = f64::INFINITY;
        assert!(validate_harness_config(&inf_budget).is_err());

        let mut zero_lane = cfg.clone();
        zero_lane.lanes.heavy_build = 0;
        assert!(validate_harness_config(&zero_lane).is_err());

        let mut huge_lane = cfg.clone();
        huge_lane.lanes.llm_api = MAX_SANE_LLM_API + 1;
        assert!(validate_harness_config(&huge_lane).is_err());
    }

    #[test]
    fn pattern_routing_cli_and_recommended_lanes() {
        let out = run_harness_cli(&vec_strings(&[
            "harness",
            "route",
            "autofa trace taxonomy over failure logs",
        ]))
        .unwrap();
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            parsed["selection"]["pattern"].as_str(),
            Some("agentic_context_engineering")
        );
        assert_eq!(parsed["selection"]["primary_lane"].as_str(), Some("reviewer"));
        assert!(parsed["recommended_lanes"]["heavy_build"].as_u64().unwrap() >= 2);
        assert!(parsed["recommended_lanes"]["waiting_limit"].as_u64().unwrap() >= 1_000);

        // Also works without leading "harness".
        let out2 = run_harness_cli(&vec_strings(&["route", "map-reduce fan-out"])).unwrap();
        let parsed2: Value = serde_json::from_str(&out2).unwrap();
        assert_eq!(parsed2["selection"]["pattern"].as_str(), Some("parallelization"));
        assert_eq!(
            parsed2["selection"]["primary_lane"].as_str(),
            Some("static_scan")
        );
    }

    #[test]
    fn dashboard_html_with_real_gate_cards_and_zword() {
        let dir = temp_test_dir("dashboard");
        let cards_path = dir.join("cards.jsonl");
        let mut lines = Vec::new();
        // Write 8 synthetic AutoFA cards to verify the 6-card surface cap.
        for i in 1..=8 {
            lines.push(
                json!({
                    "card_id": format!("AFA-{i:03}"),
                    "fault_kind": if i % 2 == 0 { "timeout" } else { "abi_mismatch" },
                    "summary": format!("Synthetic failure card #{i} <script>alert(1)</script>"),
                    "evidence_lines": [format!("trace line {i}.1"), format!("trace line {i}.2")]
                })
                .to_string(),
            );
        }
        fs::write(&cards_path, lines.join("\n")).unwrap();

        let gate_path = archived_gate_result_path();
        let config = build_harness_config(
            "Inspect PE gate and AutoFA cards",
            Some("fixture_original.dll"),
            15.0,
            250_000,
            vec!["dashboard.html".to_owned()],
            vec!["repos/zword".to_owned()],
        );
        let opts = DashboardOptions {
            title: "Round 3 Dashboard <Test>".to_owned(),
            host_label: "test-host".to_owned(),
            gate_result_path: Some(gate_path),
            cards_jsonl_or_json_path: Some(cards_path),
            zword_summary: Some(json!({
                "binary_name": "fixture_original.dll",
                "summary": "6 exports verified under Windows x64 ABI",
                "exports": ["zAdd", "zMix", "zSumTo", "zLoop", "zSwitch", "zStore"],
                "decompile_snippet": "int zAdd(int a, int b) { return a + b; }",
                "xrefs": ["0x1000 -> zAdd", "0x1040 -> zMix"]
            })),
            config,
        };

        let html = build_dashboard_html(&opts).unwrap();
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("Round 3 Dashboard &lt;Test&gt;"));
        assert!(html.contains("config-form"));
        assert!(html.contains("pe-gate"));
        assert!(html.contains("PE Gate Selection Matrix"));
        assert!(html.contains("zword-inspect"));
        assert!(html.contains("fixture_original.dll"));
        assert!(html.contains("AFA-001"));
        assert!(html.contains("AFA-006"));
        assert!(!html.contains("AFA-007"), "card cap should stop at 6");
        assert!(!html.contains("<script>alert(1)</script>"), "XSS must be escaped");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("attached 6 of 8 cards"));
        assert!(html.contains("live selection ("));

        // Verify raw selection JSON array path as well.
        let sel_path = dir.join("selection.json");
        let gate = pe_gate::GateResult::from_file(&archived_gate_result_path()).unwrap();
        let table = pe_gate::select_implementations(
            &gate,
            "result.json",
            "00",
            pe_gate::SelectionThresholds::default(),
        )
        .unwrap();
        fs::write(&sel_path, serde_json::to_string_pretty(&table).unwrap()).unwrap();
        let html_from_sel = build_dashboard_html(&DashboardOptions {
            title: "From Selection Table".to_owned(),
            host_label: "test-host".to_owned(),
            gate_result_path: Some(sel_path),
            cards_jsonl_or_json_path: None,
            zword_summary: None,
            config: build_harness_config("view selection", None, 10.0, 100_000, vec![], vec![]),
        })
        .unwrap();
        assert!(html_from_sel.contains("loaded selection table ("));
        assert!(html_from_sel.contains(&format!("other: 0")));

        // Verify JSON array AutoFA cards format.
        let arr_path = dir.join("cards.json");
        fs::write(
            &arr_path,
            json!([
                {
                    "id": "CARD-ARR-1",
                    "category": "parse_error",
                    "message": "unexpected token",
                    "evidence": ["line 42: bad op"]
                }
            ])
            .to_string(),
        )
        .unwrap();
        let html_arr = build_dashboard_html(&DashboardOptions {
            title: "Cards JSON Array".to_owned(),
            host_label: "test-host".to_owned(),
            gate_result_path: None,
            cards_jsonl_or_json_path: Some(arr_path),
            zword_summary: None,
            config: build_harness_config("view cards", None, 5.0, 50_000, vec![], vec![]),
        })
        .unwrap();
        assert!(html_arr.contains("CARD-ARR-1"));
        assert!(html_arr.contains("parse_error"));
        assert!(html_arr.contains("line 42: bad op"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bench_lanes_1000_verifies_backpressure() {
        let report = run_lane_benchmark(1_000).unwrap();
        assert_eq!(report.sessions, 1_000);
        assert!(report.total_bytes > 0);
        assert!(report.bytes_per_session > 0.0);
        assert!(report.admit_and_serialize_ms >= 0.0);
        assert!(report.backpressure_verified);
        assert!(report.logical_threads >= 1);
        println!(
            "LANE_BENCH_1000: {}",
            serde_json::to_string(&report).unwrap()
        );
    }

    #[test]
    fn cli_subcommands_and_error_handling() {
        let dir = temp_test_dir("cli");

        // questions
        let q_out = run_harness_cli(&vec_strings(&["questions"])).unwrap();
        let q_val: Value = serde_json::from_str(&q_out).unwrap();
        assert!(q_val.as_array().unwrap().len() >= 5);

        // intake with --out
        let intake_path = dir.join("cfg.json");
        let intake_out = run_harness_cli(&[
            "harness".to_owned(),
            "intake".to_owned(),
            "--goal".to_owned(),
            "Build PE verifier".to_owned(),
            "--target".to_owned(),
            "fixture.dll".to_owned(),
            "--budget-usd".to_owned(),
            "12.5".to_owned(),
            "--max-tokens".to_owned(),
            "300000".to_owned(),
            "--deliverable".to_owned(),
            "report.json".to_owned(),
            "--out-of-scope".to_owned(),
            "prod".to_owned(),
            "--out".to_owned(),
            intake_path.display().to_string(),
        ])
        .unwrap();
        assert!(intake_path.is_file());
        let cfg: HarnessConfig = serde_json::from_str(&intake_out).unwrap();
        assert_eq!(cfg.max_budget_usd, 12.5);
        assert_eq!(cfg.max_tokens, 300_000);
        assert_eq!(cfg.deliverables, vec!["report.json".to_owned()]);
        assert_eq!(cfg.out_of_scope, vec!["prod".to_owned()]);

        // dashboard
        let dash_path = dir.join("dashboard.html");
        let zw_path = dir.join("zword.json");
        fs::write(
            &zw_path,
            json!({ "binary_name": "cli.dll", "summary": "ok", "exports": ["main"] }).to_string(),
        )
        .unwrap();
        let dash_msg = run_harness_cli(&[
            "dashboard".to_owned(),
            "--out".to_owned(),
            dash_path.display().to_string(),
            "--title".to_owned(),
            "CLI Dashboard".to_owned(),
            "--goal".to_owned(),
            "Audit binary".to_owned(),
            "--gate".to_owned(),
            archived_gate_result_path().display().to_string(),
            "--zword".to_owned(),
            zw_path.display().to_string(),
        ])
        .unwrap();
        assert!(dash_msg.contains("wrote "));
        let html = fs::read_to_string(&dash_path).unwrap();
        assert!(html.contains("CLI Dashboard"));
        assert!(html.contains("cli.dll"));

        // bench-lanes
        let bench_out =
            run_harness_cli(&vec_strings(&["harness", "bench-lanes", "--sessions", "64"]))
                .unwrap();
        let bench: LaneBenchReport = serde_json::from_str(&bench_out).unwrap();
        assert_eq!(bench.sessions, 64);
        assert!(bench.backpressure_verified);

        // Error cases
        assert!(run_harness_cli(&[]).is_err());
        assert!(run_harness_cli(&vec_strings(&["harness"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["unknown-cmd"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["intake"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["intake", "--goal", "ok", "--bogus"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["intake", "--goal", "ok", "--budget-usd", "-5"]))
            .is_err());
        assert!(run_harness_cli(&vec_strings(&["route"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["dashboard"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["bench-lanes", "--sessions", "0"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["bench-lanes", "--sessions", "abc"])).is_err());
        assert!(run_harness_cli(&vec_strings(&["questions", "extra"])).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
