//! Native job-tools catalog definitions.
//!
//! Each tool is defined as a Rust `ToolSpec` value; parameter schemas are built as
//! `serde_json::Value` values with the `json!` macro.

use anyhow::Result;
use serde_json::{Value, json};

pub struct ToolSpec {
    pub name: &'static str,
    pub stage: &'static str,
    pub summary: &'static str,
    pub params: fn() -> Value,
    pub effects: &'static [&'static str],
    pub neutral: bool,
}

fn params_create_workspace() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_prepare_environment() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "target": json!({
                "type": "string",
                "enum": json!(["candidate", "original"])
            }),
            "check_names": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 100
                }),
                "maxItems": 1000,
                "uniqueItems": true
            })
        }),
        "additionalProperties": false
    })
}

fn params_capture_baseline() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "force": json!({
                "type": "boolean"
            })
        }),
        "additionalProperties": false
    })
}

fn params_design_leaf_tests() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "leaves": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200,
                "uniqueItems": true,
                "description": "Capability ids of selected leaves: design only for those among the targets (leaves without a valid test, leaves with original tests to migrate and, with the policy's scenarios all, leaves for scenario files); null for every target. A controller job's. The result's not_targeted lists the named leaves that are no target, by why: awaiting_capture (a design since the last capture gave it a designer: capture_baseline first), awaiting_knockout (its test lacks only a knockout the baseline's time ran out before), has_valid_test, exempted, and for a leaf of C/C++, Rust or Go source whose tests are valid only without knockout evidence: no_build_shell (the tree gives that language no build shell), knockout_units_missing or knockout_units_unavailable (no knockout reaches its own source: the build shell builds none of its source files by itself, or the language's toolkit cannot say which it builds), toolchain_not_available, build_failed_on_original, shell_fails_in_edition or not_collected (no designed file of its language can be built in this job); designed_before (scenario files, given once a leaf), scenarios_not_offered, carried_without_test (the manifest carries it for want of a valid test: no author writes it), carried_for_scope (the manifest keeps it as the original's because the selected scope needs it: no author writes it), not_assessed."
            })
        }),
        "additionalProperties": false
    })
}

fn params_settle_untested() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_seal_contract() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_save_contract() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "reason": json!({
                "type": "string",
                "maxLength": 4000
            }),
            "notes": json!({
                "type": json!(["string", "null"]),
                "maxLength": 4000
            }),
            "check_names": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 100
                }),
                "maxItems": 1000
            }),
            "environment": json!({
                "type": json!(["object", "null"])
            })
        }),
        "additionalProperties": false,
        "required": json!(["reason"])
    })
}

fn params_request_revision() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "revision": json!({
                "type": "object"
            }),
            "wait": json!({
                "type": "boolean"
            })
        }),
        "additionalProperties": false,
        "required": json!(["revision"])
    })
}

fn params_run_agent() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "role": json!({
                "type": "string",
                "enum": json!(["implement", "repair", "optimize", "reviewer"]),
                "default": "implement"
            }),
            "instructions": json!({
                "type": json!(["string", "null"]),
                "maxLength": 4000
            }),
            "capabilities": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200
            }),
            "issue_ids": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200,
                "description": "Stable issue ids from the handoff or the issue history (issues.jsonl), never check aliases."
            }),
            "charge": json!({
                "type": "string",
                "enum": json!(["before", "after"]),
                "default": "before",
                "description": "before: the call is counted before it starts and never given back. after: the fixed pipeline's call (fixed jobs only), counted when it ends."
            }),
            "scope": json!({
                "type": json!(["string", "null"]),
                "maxLength": 40,
                "description": "A scope id from the context's scopes (scope-N): the call is for that scope."
            })
        }),
        "additionalProperties": false
    })
}

fn params_save_candidate() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "restore_drafts": json!({
                "type": "boolean",
                "default": false
            })
        }),
        "additionalProperties": false,
        "required": json!(["reason"])
    })
}

fn params_restore_candidate() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "candidate_id": json!({
                "type": "string",
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "discard_drafts": json!({
                "type": "boolean",
                "default": false,
                "description": "Replace the drafts of an author call that no save has taken yet; without it such drafts make the call blocked (save_candidate keeps them as a candidate first)."
            })
        }),
        "additionalProperties": false,
        "required": json!(["candidate_id", "reason"])
    })
}

fn params_merge_candidate_parts() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "parts": json!({
                "type": "array",
                "minItems": 1,
                "maxItems": 20,
                "items": json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": json!(["candidate_id"]),
                    "properties": json!({
                        "candidate_id": json!({
                            "type": "string",
                            "maxLength": 40,
                            "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
                        }),
                        "paths": json!({
                            "type": json!(["array", "null"]),
                            "items": json!({
                                "type": "string",
                                "maxLength": 1000
                            }),
                            "minItems": 1,
                            "maxItems": 5000,
                            "description": "The generated files to copy from this candidate."
                        }),
                        "changed_since": json!({
                            "type": json!(["string", "null"]),
                            "maxLength": 40,
                            "description": "Instead of paths: a saved candidate's id. The part copies every generated file this part's candidate added or changed (bytes or mode) since that one."
                        })
                    })
                })
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "discard_drafts": json!({
                "type": "boolean",
                "default": false,
                "description": "Replace the drafts of an author call that no save has taken yet; without it such drafts make the call blocked (save_candidate keeps them as a candidate first)."
            }),
            "on_conflict": json!({
                "type": "string",
                "enum": json!(["refuse", "first"]),
                "default": "refuse",
                "description": "refuse: parts that name one path refuse the merge. first: the earlier part keeps the path, and each path a later part would have copied with other bytes or another mode is listed in conflicts."
            })
        }),
        "additionalProperties": false,
        "required": json!(["parts", "reason"])
    })
}

fn params_select_candidate() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "candidate_id": json!({
                "type": "string",
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "discard_drafts": json!({
                "type": "boolean",
                "default": false,
                "description": "Replace the drafts of an author call that no save has taken yet; without it such drafts make the call blocked (save_candidate keeps them as a candidate first)."
            })
        }),
        "additionalProperties": false,
        "required": json!(["candidate_id", "reason"])
    })
}

fn params_list_candidate_files() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "candidate_id": json!({
                "type": "string",
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            })
        }),
        "additionalProperties": false,
        "required": json!(["candidate_id"])
    })
}

fn params_compare_candidates() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "a": json!({
                "type": "string",
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            }),
            "b": json!({
                "type": "string",
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            })
        }),
        "additionalProperties": false,
        "required": json!(["a", "b"])
    })
}

fn params_create_implementation_workspace() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "candidate_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 40,
                "description": "A saved candidate's id (candidate-N), as the tool that saved it returned it and the artifact index lists it."
            })
        }),
        "additionalProperties": false,
        "required": json!(["reason"])
    })
}

fn params_run_workspace_agents() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "requests": json!({
                "type": "array",
                "minItems": 1,
                "maxItems": 20,
                "items": json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": json!(["workspace_id"]),
                    "properties": json!({
                        "workspace_id": json!({
                            "type": "string",
                            "maxLength": 40
                        }),
                        "role": json!({
                            "type": "string",
                            "enum": json!(["implement", "repair", "optimize", "reviewer"]),
                            "default": "implement"
                        }),
                        "instructions": json!({
                            "type": json!(["string", "null"]),
                            "maxLength": 4000
                        }),
                        "capabilities": json!({
                            "type": json!(["array", "null"]),
                            "items": json!({
                                "type": "string",
                                "maxLength": 200
                            }),
                            "maxItems": 200
                        }),
                        "issue_ids": json!({
                            "type": json!(["array", "null"]),
                            "items": json!({
                                "type": "string",
                                "maxLength": 200
                            }),
                            "maxItems": 200,
                            "description": "Stable issue ids from the handoff or the issue history (issues.jsonl), never check aliases."
                        }),
                        "scope": json!({
                            "type": json!(["string", "null"]),
                            "maxLength": 40,
                            "description": "A scope id from the context's scopes (scope-N): the call is for that scope."
                        })
                    })
                })
            }),
            "max_parallel": json!({
                "type": json!(["integer", "null"]),
                "minimum": 1,
                "maximum": 8
            })
        }),
        "additionalProperties": false,
        "required": json!(["requests"])
    })
}

fn params_get_workspace_status() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "workspace_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 40
            })
        }),
        "additionalProperties": false
    })
}

fn params_save_workspace_candidate() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "workspace_id": json!({
                "type": "string",
                "maxLength": 40
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            })
        }),
        "additionalProperties": false,
        "required": json!(["workspace_id", "reason"])
    })
}

fn params_run_parallel_agents() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "requests": json!({
                "type": "array",
                "minItems": 2,
                "maxItems": 20,
                "items": json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": json!({
                        "role": json!({
                            "type": "string",
                            "enum": json!(["implement", "repair", "optimize"]),
                            "default": "implement"
                        }),
                        "instructions": json!({
                            "type": json!(["string", "null"]),
                            "maxLength": 4000
                        }),
                        "capabilities": json!({
                            "type": json!(["array", "null"]),
                            "items": json!({
                                "type": "string",
                                "maxLength": 200
                            }),
                            "maxItems": 200
                        }),
                        "issue_ids": json!({
                            "type": json!(["array", "null"]),
                            "items": json!({
                                "type": "string",
                                "maxLength": 200
                            }),
                            "maxItems": 200,
                            "description": "Stable issue ids from the handoff or the issue history (issues.jsonl), never check aliases."
                        }),
                        "scope": json!({
                            "type": json!(["string", "null"]),
                            "maxLength": 40,
                            "description": "A scope id from the context's scopes (scope-N): the call is for that scope."
                        })
                    })
                })
            }),
            "group": json!({
                "type": "string",
                "enum": json!(["split", "speculate"]),
                "description": "split: merge what the requests changed into one new candidate, the current one. speculate: keep each request's version as a candidate of its own."
            }),
            "base": json!({
                "type": json!(["string", "null"]),
                "maxLength": 40,
                "description": "The saved candidate every workspace starts from; null: the current candidate (no file before the first)."
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "discard_drafts": json!({
                "type": "boolean",
                "default": false,
                "description": "A split replaces the drafts, also those of an author call that no save has taken yet; without it such drafts make a split blocked."
            })
        }),
        "additionalProperties": false,
        "required": json!(["requests", "group", "reason"])
    })
}

fn params_run_checks() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "check_names": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 100
                }),
                "minItems": 0,
                "maxItems": 1000,
                "uniqueItems": true
            }),
            "stop_at_first_failure": json!({
                "type": "boolean",
                "default": false
            }),
            "timing": json!({
                "type": "boolean",
                "default": false,
                "description": "Also return each check's duration in seconds (seconds, by id), an observation of this run, never a claim about performance."
            })
        }),
        "additionalProperties": false
    })
}

fn params_compare_behavior() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "check_names": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 100
                }),
                "minItems": 1,
                "maxItems": 1000,
                "uniqueItems": true
            })
        }),
        "additionalProperties": false
    })
}

fn params_check_installation() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_compare_performance() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_run_benchmark() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "check_names": json!({
                "type": "array",
                "items": json!({
                    "type": "string",
                    "maxLength": 100
                }),
                "minItems": 1,
                "maxItems": 1000,
                "uniqueItems": true
            })
        }),
        "additionalProperties": false,
        "required": json!(["check_names"])
    })
}

fn params_audit_coverage() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_measure_code() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_evaluate_acceptance() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "profile": json!({
                "type": "string",
                "enum": json!(["behavior", "delivery"]),
                "default": "delivery"
            }),
            "adopt": json!({
                "type": "boolean",
                "default": false,
                "description": "Fixed jobs only: record the repair policy's decision for the verified candidate or refused output, as plugin's pipeline does, and follow it."
            })
        }),
        "additionalProperties": false
    })
}

fn params_deliver() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 2000
            }),
            "adopt": json!({
                "type": "boolean",
                "default": false,
                "description": "Fixed jobs only: deliver as the adopted decision says, with the status plugin's repair policy gives the candidate."
            }),
            "require": json!({
                "type": "string",
                "enum": json!(["any", "no_failures", "best_reachable", "succeeded"]),
                "default": "any",
                "description": "What the delivery must reach, else it is blocked with its gaps and nothing changes: any; no_failures (no observed failure); best_reachable (every remaining gap has closable false; a failed comparison has it only at the limit on behavior repairs, with nothing better left to restore); succeeded."
            })
        }),
        "additionalProperties": false,
        "required": json!(["reason"])
    })
}

fn params_record_unknown() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "question": json!({
                "type": "string",
                "maxLength": 2000
            }),
            "unknown_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 40
            }),
            "capabilities": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200
            }),
            "status": json!({
                "type": "string",
                "enum": json!(["open", "blocked", "resolved", "dropped"]),
                "description": "open (a new question's default): a note, which holds nothing. blocked: the question cannot be settled in this job and concerns the behavior of selected capabilities; it holds a delivery at completed_with_gaps. resolved or dropped: settled."
            }),
            "blocker": json!({
                "type": json!(["string", "null"]),
                "maxLength": 2000
            }),
            "next_step": json!({
                "type": json!(["string", "null"]),
                "maxLength": 2000
            }),
            "evidence": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 40
                }),
                "maxItems": 50
            })
        }),
        "additionalProperties": false,
        "required": json!(["question"])
    })
}

fn params_request_clarification() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "question": json!({
                "type": "string",
                "maxLength": 2000
            }),
            "capabilities": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200
            }),
            "wait": json!({
                "type": "boolean"
            }),
            "evidence": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 40
                }),
                "maxItems": 50
            })
        }),
        "additionalProperties": false,
        "required": json!(["question"])
    })
}

fn params_flag_check() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "check": json!({
                "type": "string",
                "maxLength": 40,
                "description": "The check's alias: check-N, candidate-check-N or installation-N."
            }),
            "reason": json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 500
            }),
            "evidence": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 40
                }),
                "maxItems": 50
            })
        }),
        "additionalProperties": false,
        "required": json!(["check", "reason"])
    })
}

fn params_get_run_state() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_get_operation_status() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "operation_id": json!({
                "type": "string",
                "maxLength": 100
            })
        }),
        "additionalProperties": false,
        "required": json!(["operation_id"])
    })
}

fn params_get_operation_history() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "offset": json!({
                "type": "integer",
                "minimum": 0
            }),
            "limit": json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 200
            }),
            "operation_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 100
            }),
            "candidate_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 200
            }),
            "name": json!({
                "type": json!(["string", "null"]),
                "maxLength": 200
            }),
            "status": json!({
                "type": json!(["string", "null"]),
                "enum": json!(["ok", "blocked", "error", "stopped", "cancelled", "invalid", "skipped", "not_triggered", "running", "interrupted", null])
            }),
            "through": json!({
                "type": json!(["integer", "null"]),
                "minimum": 0
            })
        }),
        "additionalProperties": false
    })
}

fn params_get_feedback_history() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "offset": json!({
                "type": "integer",
                "minimum": 0
            }),
            "limit": json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 200
            }),
            "candidate_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 200
            }),
            "capabilities": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200
            }),
            "issue_ids": json!({
                "type": json!(["array", "null"]),
                "items": json!({
                    "type": "string",
                    "maxLength": 200
                }),
                "maxItems": 200
            }),
            "status": json!({
                "type": json!(["string", "null"]),
                "enum": json!(["unresolved", "awaiting_retest", "verified_resolved", null])
            })
        }),
        "additionalProperties": false
    })
}

fn params_get_knowledge() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "capability_id": json!({
                "type": json!(["string", "null"]),
                "maxLength": 200
            }),
            "query": json!({
                "type": json!(["string", "null"]),
                "maxLength": 1000
            }),
            "limit": json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 100
            })
        }),
        "additionalProperties": false
    })
}

fn params_cancel_operation() -> Value {
    json!({
        "type": "object",
        "properties": json!({
            "operation_id": json!({
                "type": "string",
                "maxLength": 100
            })
        }),
        "additionalProperties": false,
        "required": json!(["operation_id"])
    })
}

fn params_finish_draft() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

fn params_import_draft() -> Value {
    json!({
        "type": "object",
        "properties": json!({}),
        "additionalProperties": false
    })
}

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "create_workspace",
        stage: "freeze",
        summary: "Create the job's two worktrees, the candidate's on the job's branch and the original's fixed at the reviewed commit, plan the reviewed selection on the original and audit its readiness. Nothing is prepared or run. The result gives the readiness verdict, the owner's leaf test policy and the freeze steps this job takes.",
        params: params_create_workspace,
        effects: &["create_worktree", "write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "prepare_environment",
        stage: "freeze",
        summary: "Run the owner's preparation recipes in the original's worktree (target original, the default) or the candidate's: every one, or those check_names names by their prepare-N ids. A recipe that fails is a result. Preparing advances the target's environment revision, so evidence observed before is stale; preparing the original also makes its baselines stale. Blocked when no recipe would run. The candidate's preparation is made again by the job itself, with every recipe, after a save whose candidate no longer holds a file, a link or an empty directory that a preparation put beside the source (prepared_files in its result counts what the preparations recorded, prepared_in_place how many of them are there now), and for every candidate that holds other files than its last preparation ran on, wherever the recipes build: no call is needed for it, and until it is made the tools that observe the candidate are blocked. Where every recipe declares the paths it builds from (the owner's inputs), the job makes it right after a save only when the save changed one of those paths, the candidate holds them all and every scope that owns files among them is written, and otherwise before the next tool that observes the candidate, or before its delivery. Such a preparation that leaves beside the source what the preparation before it left, with every recipe ending as it ended then, leaves the revision as it was (revision_kept): the evidence of the same code stays current. One that fails is made once more by the job, and so is one that began and did not return; a second failure is said in an event, and from a preparation that failed until one with every recipe passes a delivery of the candidate has the gap candidate_preparation_not_passed. A candidate whose recipes failed so by their own exit, or changed its source, where they passed on the original, was not built: compare_behavior then runs no check, every retained check has failed for the reason candidate_not_built, the comparison is regressed, and a repair's run_agent call is told the places in its own files that the recipes' output names. One whose recipe was ended for a limit (its time, its memory) or could not be started is not known to be wrong: its comparison runs no check and is unverified with the issue candidate_preparation_limit_reached. Where the recipes declare their inputs, the candidate holds them all and the recipes passed on the original, the second failure's result names the scope that owns those paths (author_scope) where the recipes' output places an error at a line of a file the candidate's author wrote: a run_agent call for that scope is told those places (never a word of the output), and the mainline makes one such call by itself. Where the output places no error in such a file and the recipes build from files the job keeps as the original's, the scope that owns the build's written files is named all the same, and its call is told which kept files fail. After that one call a build that fails twice again gets no further author call: the job says in an event (carry_suggested) and in its delivery's result (carry_suggestions) which of the original's files to keep in a next run, and goes on.",
        params: params_prepare_environment,
        effects: &["execute_checks", "write_state", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "capture_baseline",
        stage: "freeze",
        summary: "Capture the original baseline in the original's worktree (with leaf test validation when configured), or reuse the saved one while nothing it observed changed: the original's bytes, native binaries, check definitions and inputs, interpreters and installed distributions, the contract and the original's environment revision (reused: no check runs). A saved one that is the baseline of the plan before a settle is captured again, or, in parallel mode with widen, taken for the settled plan where a capture would read the same of it (rebound: no check runs for it; where the selection removes source the scope baseline of the settled plan is still made). force captures regardless. After a design that committed files it is the capture the job owes: the baseline then holds the designed tests, or designed files are dropped (designed_tests_dropped: how many tests and performance files went, and kept, how many designed tests stay). When the original changed under the capture, all of those designs go and the result is the baseline of the plan before them. When a check of the project that passed before the designed files fails with them, the designed files of the leaves whose files that check's output names go, and the baseline is captured once more with the others; all of them go where a failing check's output names none, where the design also committed performance files, or where a check still fails then. When a designed file's own check did not pass in that capture, or not the same way in every run, those files alone go and the baseline is captured once more with the others, once; a file that only ran out of its time stays, the baseline is captured once more with it (captured_for_time counts it), and it goes where it does not pass there either, with one capture more. Where another file went in the same capture, the capture that follows that drop asks the file that waits, and is not counted. designed_tests_dropped says why under reason (original_changed_in_baseline, breaks_retained_check or designed_tests_fail_baseline), and under also the further causes where files went for more than one. The result says whether the baseline is a usable oracle and why not, the knockouts it did not evaluate, the leaves without a valid test and the docstring example cases it pins, and whether the fingerprint of what its checks read is complete (fingerprint_complete; when not, unmeasured counts what could not be measured by reason, and the baseline is captured again at every capture and after each preparation of the candidate).",
        params: params_capture_baseline,
        effects: &["execute_checks", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "design_leaf_tests",
        stage: "freeze",
        summary: "Design and review tests for selected leaves the baseline left without a valid test, and give each leaf's designer the original tests the conversion marked for migration, to rewrite through public entry points or leave out with a reason. Designers may also write scenario files, which only give inputs: what the original shows for each is what a candidate must show (with the policy's scenarios \"all\", also for leaves that have their valid tests). Commit the accepted files on the original. The step ends there and captures nothing: a call that committed files says recapture_owed, the baseline the job has is the one from before them, capture_baseline (the next step) captures it again with them, and seal_contract is refused until then. In a controller job it may be called again until the seal: each call designs only for leaves that still lack a valid test or have original tests left to migrate (and scenario files for a leaf no call gave a designer), and one with none returns not_run with the reason. Designs made in several calls pay one capture: a leaf that a call since the last capture gave a designer is no target until that capture says whether it still lacks a valid test. A call that ran designers lists per leaf what it accepted, rejected (by reason code) and migrated, and counts its sessions; one given leaves lists those it gave no designer, by why (not_targeted), and what it left for a later call (left: the leaves without a valid test, the original tests to migrate by leaf and the leaves for scenario files that no call has given a designer; after the seal no tool designs for them).",
        params: params_design_leaf_tests,
        effects: &["invoke_runner", "execute_checks", "create_branch", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "settle_untested",
        stage: "freeze",
        summary: "Before the seal, once: apply the owner's policy (untested_capabilities: keep, the default, rewrite or drop) to the selected capabilities the baseline leaves without a valid test. Kept: their files join the manifest's carry and no author writes them (always so where the test environment is the cause, and where code or a check that stays needs the capability). Dropped: they leave the job's selection. The job plans again, and capture_baseline (force) then captures the baseline of that plan; in parallel mode with widen, after a settle that left nothing out, capture_baseline without force takes the baseline the job has for that plan where a capture would read the same of it, and runs no check for it. With the policy rewrite, or with nothing to settle, it returns not_run. It stops the job when no selected capability would be left to rewrite.",
        params: params_settle_untested,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "seal_contract",
        stage: "freeze",
        summary: "Check the baseline is current (one a comparison would use now; blocked otherwise: capture_baseline again) and usable, create the authoring workspace and verification bundle, and seal the first checkpoint. A controller job's result lists the delivery-status caps already certain (caps: each a gap no tool can close, with its reason; null with caps_reason when they could not be computed).",
        params: params_seal_contract,
        effects: &["write_state", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "save_contract",
        stage: "freeze",
        summary: "Save a diagnostic contract: some of the requirements' behavior checks (check_names: the obligations' check-N ids; omit for all of them, [] for none) with a reason, notes and environment notes for the author (never executed). What the job must deliver does not change; a new check needs request_revision and the owner's authorization. Earlier evidence stays on record and is no longer current.",
        params: params_save_contract,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "request_revision",
        stage: "freeze",
        summary: "Propose a revision for the owner to authorize: a reason and checks to append (checks, prepare_checks, candidate_checks, installation_checks) and/or a whole replacement knowledge library. It is validated statically and saved as data; nothing runs and nothing is granted. With wait, the job pauses until the owner authorizes (a job its owner does not attend only records the request and goes on). A question is request_clarification.",
        params: params_request_revision,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "run_agent",
        stage: "rewrite",
        summary: "Call the owner's author once in the authoring workspace, where it may read the original's files of the capabilities the call is for (lent read-only for the length of the call). The call only writes drafts: nothing is integrated or verified until save_candidate. role is implement, repair, optimize or reviewer (a reviewer changes no generated file: its changes are discarded and the call is rejected; its report comes back as review in the result: status reported, missing or invalid, a summary and findings). instructions and the selected capabilities or issue ids the call targets reach the author as feedback.controller_request, with the complete history of the targeted issues. Each call is one author attempt, counted before it starts (charge after: the fixed pipeline's call, see _pipeline_call).",
        params: params_run_agent,
        effects: &["invoke_runner", "write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "save_candidate",
        stage: "rewrite",
        summary: "Integrate the current drafts as the job's next candidate (protected files and import shadowing are checked), commit and archive it. A new candidate needs its own evidence, but in a controller job what was observed on the same files under the same contract, revisions and check environment is its evidence too (unless its owner turned evidence_reuse off): a save of unchanged drafts keeps it. Refused output returns outcome rejected with the reasons: the worktree returns to the candidate it held and the drafts stay for a repair, or with restore_drafts the drafts from before the latest author call come back (the refused ones are kept as evidence). In a controller job, unchanged says whether the new candidate holds exactly the files of the code the job held before.",
        params: params_save_candidate,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "restore_candidate",
        stage: "rewrite",
        summary: "Restore a saved candidate's generated files as the drafts and save them as a new candidate, without an author call. The new candidate has a new id. In a controller job what was observed on the same files under the same contract, revisions and check environment is its evidence too (unless its owner turned evidence_reuse off); anything else is verified again. Blocked while an author call's drafts wait for a save, unless discard_drafts.",
        params: params_restore_candidate,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "merge_candidate_parts",
        stage: "rewrite",
        summary: "Copy chosen generated files of saved candidates over the current drafts and save the result as a new candidate, which needs its own evidence unless (in a controller job whose owner left evidence_reuse on) the same files were observed before. Each part names its candidate's files by paths, or by changed_since a candidate id: every file the part's candidate added or changed since that one. Parts that name one path are refused, or with on_conflict first the earlier part keeps it (conflicts lists each path a later part would have copied with other bytes or another mode: path, kept, dropped, by part numbers from 1). A merge deletes no file: deleted lists the files a changed_since part's candidate no longer has. The parts' report mappings are combined (each adds its new entries to the drafts'), so a changed_since part never names that file. Blocked while an author call's drafts wait for a save, unless discard_drafts.",
        params: params_merge_candidate_parts,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "select_candidate",
        stage: "rewrite",
        summary: "Select a saved candidate as the one to deliver, with the reason. A candidate that is not the current one is restored first (as restore_candidate: a new id, which needs its own evidence unless the same files were observed before and evidence_reuse is on) and the new candidate is the selected one; that restore is blocked while an author call's drafts wait for a save, unless discard_drafts.",
        params: params_select_candidate,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "list_candidate_files",
        stage: "rewrite",
        summary: "List a saved candidate's generated files from its archive: each path with its size in bytes and lines (null for a binary file), at most 2000 of them, and the totals. Never a file's content.",
        params: params_list_candidate_files,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "compare_candidates",
        stage: "rewrite",
        summary: "Compare the generated files of two saved candidates, a and b: the paths only one of them has, the paths both have with other bytes or another mode (each with the lines b adds and removes against a, or binary), and how many are identical. At most 2000 paths of each list. Never a file's content.",
        params: params_compare_candidates,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "create_implementation_workspace",
        stage: "rewrite",
        summary: "Create an independent implementation workspace with the frozen contract and knowledge, empty or starting from a saved candidate's generated files (candidate_id). The job's own drafts, candidate and worktree stay as they are.",
        params: params_create_implementation_workspace,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "run_workspace_agents",
        stage: "rewrite",
        summary: "Call the owner's author once in each of up to 20 implementation workspaces, at most max_parallel at a time (never more than the owner's max_parallel_agents, or parallel mode's max_agents while it is on). Each request names its workspace and may give a role (implement, repair, optimize, reviewer), instructions, a scope (as run_agent's: the call is for that scope's capabilities, and its author is told that other scopes are written at the same time) and the capabilities or issue ids it targets. A reviewer's report comes back as review in its call's result. Each call is one author attempt, counted before any author starts; a failed or rejected call keeps every workspace's drafts. Each call's result carries run_agent's fields (outcome, role, mode, exit_code, changes, counted, a rejection's reason and codes) beside the workspace's. Nothing becomes a candidate: save_workspace_candidate saves a workspace's drafts.",
        params: params_run_workspace_agents,
        effects: &["invoke_runner", "write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_workspace_status",
        stage: "rewrite",
        summary: "Read the implementation workspaces: why each was created, what it started from, whether it can take another author call or be saved, and every author call made in it. Give workspace_id for one workspace.",
        params: params_get_workspace_status,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "save_workspace_candidate",
        stage: "rewrite",
        summary: "Save an implementation workspace's drafts as a candidate without changing the job's current candidate or its worktree. The saved candidate was never integrated: restore_candidate or select_candidate integrates all of it, merge_candidate_parts chosen files, and the result needs its own evidence unless the same files were observed before under the same contract, revisions and check environment (and the owner left evidence_reuse on).",
        params: params_save_workspace_candidate,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "run_parallel_agents",
        stage: "rewrite",
        summary: "Run a parallel group while the owner's parallel mode is on: 2 to 20 author requests of one role (each with instructions, capabilities, issue_ids or a scope), each in a new implementation workspace that starts from base (a saved candidate; the current one when null, none before the first), at most the owner's max_agents at a time while the rest wait. Each workspace's drafts that changed are saved as a workspace candidate. split then merges, into one new candidate that becomes the current one, base's files and every file each request added or changed, in request order: the earlier request keeps a path two of them changed with other bytes (conflicts: path, kept, dropped, by request numbers from 1; rerun lists the requests that lost a path), and no file is deleted (deleted lists those a request removed). The requests' report mappings are combined and are never such a path. speculate, with at most the owner's speculation requests, changes no candidate: candidates lists the saved versions. The group is one author attempt (a repair group also one repair round, an optimize group one optimization attempt), charged before any author starts; every session's tokens count. Each request's result carries run_workspace_agents' call fields, its request number, candidate_id and, when its drafts were not saved, not_saved. A split replaces the drafts: it is blocked while an author call's drafts wait for a save, unless discard_drafts.",
        params: params_run_parallel_agents,
        effects: &["invoke_runner", "write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "run_checks",
        stage: "verify",
        summary: "Run checks on the current worktree as they are (no comparison with the original): in a controller job without check_names the owner's delivery checks (not_run with reason not_configured when the owner configured none), in a fixed job every retained behavior check and delivery check. check_names runs only those: check-N ids of the contract's retained behavior checks and candidate-check-N ids of the owner's delivery checks, never check names. Every one runs, whatever fails, unless stop_at_first_failure ends the run at the first delivery check that does not pass. timing adds how long each check took.",
        params: params_run_checks,
        effects: &["execute_checks", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "compare_behavior",
        stage: "verify",
        summary: "Compare the current worktree with the frozen original baseline, once: every retained check, or only those check_names names by their check-N ids of the contract (never check names). A comparison that leaves a retained check out is targeted and is never acceptance. Blocked while the contract in force still owes a freeze step (its baseline). A controller job's result also names the checks it left unverified, by why, the capabilities a full comparison under the complete contract left unverified when nothing else keeps it from passing, with their causes (no_valid_test, no_criterion and no_case_on_original are settled once the contract is sealed: no later comparison changes them), and the size it measured, and cleared says a targeted comparison found nothing to repair and nothing unsafe: its outcome is never checks_passed, as the checks it left out are unverified (it is unverified, or regressed where one of its named checks gave no verdict on the candidate). In a job with performance acceptance the comparison also runs the count checks, which are no behavior checks and fail no comparison (one that leaves a count check out is targeted all the same): count_checks says how many there are, which failed on this code (failed, by check-N id, and failed_capabilities, the capabilities those are of) and how many this comparison did not establish (not_established: it left them out, their run decided nothing, or the original itself did not pass them). A repair of behavior is told a failed one by itself, beside its failed checks, when its request names that check's capability (every one when it names none); one of a capability the request does not name waits for the performance repair. On a candidate whose behavior is accepted they are repaired after compare_performance, as the perf-N findings of its record. On a candidate whose preparation did not pass, no check runs and not_built says why: candidate_not_built (its recipes failed by their own exit, or changed its source, where they passed on the original: the candidate does not build, so every retained check has failed, the outcome is regressed, and a repair is told where the build failed) or candidate_preparation_limit_reached (a recipe was ended for a limit or could not be started: nothing is known of the candidate, and the outcome is unverified). A check that starts a program the recipes build has failed for candidate_not_built as well where the candidate's preparation passed and left no such program.",
        params: params_compare_behavior,
        effects: &["execute_checks", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "check_installation",
        stage: "verify",
        summary: "Build and check the current worktree in a fresh isolated Python environment with the owner's installation checks (not_configured without them).",
        params: params_check_installation,
        effects: &["execute_checks", "create_environment", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "compare_performance",
        stage: "verify",
        summary: "Measure the current candidate against the original on the frozen performance benchmarks, both in one batch on one machine, once the evidence bound to it shows behavior acceptance (a full passing comparison, the owner's delivery checks and installation); otherwise records why not. The result names the failed benchmarks by perf-N id with their capability and how much slower they ran. A comparison that passed or failed stands for its code: called again it is returned (repeated) and nothing is measured, in a controller job also for a candidate saved again with the same files; an inconclusive one is made again. The count checks of the contract are not run here: what they showed is read from that full comparison, which ran them. In a job that measures what the project itself declares the result also lists the claims by id with how each ended (claims). A job whose manifest declares the project's own benchmark commands measures those too, both sides in turns (commands: each number with how it ended and how much worse the candidate is), and measures them alone for a candidate whose full comparison showed no failure and left gaps (behavior not_fully_verified; the designed benchmarks wait for the acceptance). Such a result is information: its outcome is inconclusive whatever the numbers showed, it is no acceptance and asks for no repair. A command whose program is built is built on both sides before it runs (builds: how each side's build ended). A criterion of it ends error with build_failed where the benchmark program did not build on the candidate, which nothing timed: that is the candidate's, and a performance repair is told the lines of its own files that the compiler named. One ends error with over_limit where the candidate's run was ended because its processes became too many or held too much memory. Only a job whose owner turned performance acceptance on, and whose project declares performance, has this tool (disabled for a job without it; not_declared, with nothing measured, where the project declares none: that is no gap).",
        params: params_compare_performance,
        effects: &["execute_checks", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "run_benchmark",
        stage: "verify",
        summary: "Run the checks check_names names (check-N and candidate-check-N ids, never check names) as run_checks does and report how long each took. A duration is an observation of this run, never a claim about performance.",
        params: params_run_benchmark,
        effects: &["execute_checks", "write_evidence"],
        neutral: false,
    },
    ToolSpec {
        name: "audit_coverage",
        stage: "verify",
        summary: "Read the coverage audit of the original requirements: the selected leaves the usable checks cover, each leaf's checks by alias and what is missing. Static: nothing is executed, and incomplete coverage is a result, not a refusal.",
        params: params_audit_coverage,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "measure_code",
        stage: "verify",
        summary: "Measure the source and configuration tokens of the worktree's code against the original and the size target, and inspect its structure, from its files alone (no check runs). The complete measurement is saved as an artifact; the result has totals and counts.",
        params: params_measure_code,
        effects: &["write_evidence"],
        neutral: true,
    },
    ToolSpec {
        name: "evaluate_acceptance",
        stage: "verify",
        summary: "List the gaps between the evidence of the current code and acceptance: profile behavior is what the repair policy calls behavior accepted, delivery what a succeeded delivery needs. Each gap says whether it is an observed failure or only missing evidence, and whether a tool can still close it (closable; when that is uncertain, it can). Read-only: it changes nothing and chooses no next action (adopt: the fixed strategy's step, see decide.adopt).",
        params: params_evaluate_acceptance,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "deliver",
        stage: "deliver",
        summary: "Deliver the current candidate on the evidence of its code, with your reason. Its status (succeeded, completed_with_gaps or delivered_with_failures) is the delivery acceptance report's, whose gaps are recorded and whose failures are listed for the owner, as are the questions left open or blocked (record_unknown) and the reviewers' reports. When no candidate is selected it selects the current one. Blocked without a full comparison of this candidate's code, under a diagnostic contract, when that comparison saw frozen inputs change, or when the status falls short of require (the gaps are returned and nothing changes). Pushes only a succeeded delivery, and only to the remote the owner authorized.",
        params: params_deliver,
        effects: &["write_state", "write_evidence", "optional_push", "optional_publish_report"],
        neutral: false,
    },
    ToolSpec {
        name: "record_unknown",
        stage: "verify",
        summary: "Record or update an open question about missing semantics (the capabilities it concerns, its status, blocker and next step) for later rounds and the owner. The outcome is recorded, with the question's status beside it; an update (unknown_id) keeps what it does not pass, and null clears a field. The call refuses nothing, but a question left blocked is the delivery gap unresolved_unknowns: the delivery is completed_with_gaps at best until an update makes the question resolved or dropped. The delivered result lists every question left open or blocked.",
        params: params_record_unknown,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "request_clarification",
        stage: "verify",
        summary: "Ask the owner a concrete question about missing semantics (the same question is asked once, whatever evidence it cites); with wait, hold the job until the owner answers (a job its owner does not attend only records the question and goes on). Answers are guidance, never a pass.",
        params: params_request_clarification,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "flag_check",
        stage: "verify",
        summary: "Record that a check seems to over-constrain the rewrite (it pins something the contract does not ask for, for example an incidental detail), with your reason and the artifacts that show it, for the owner: the context, the run page and the delivered result list it under flagged_checks. Flagging the check again replaces the reason and adds the evidence. It changes no verdict, gap or check.",
        params: params_flag_check,
        effects: &["write_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_run_state",
        stage: "verify",
        summary: "Read a compact snapshot of the job: phase and attempts, the current candidate and its binding, the artifact index and open questions (no tool catalog or operation details).",
        params: params_get_run_state,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_operation_status",
        stage: "verify",
        summary: "Read one operation by its id (op-<seq> as history lists it, or the request id its call was given): parameters, status (running while it is in progress, interrupted when its worker stopped before it ended), outcome, result and error; not_found with a hint for an id no operation has.",
        params: params_get_operation_status,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_operation_history",
        stage: "verify",
        summary: "Read the job's operations in order, a page at a time, filtered by operation id, candidate, tool name and status. To read the next page pass next_offset and the through you got back, so every page counts the same operations.",
        params: params_get_operation_history,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_feedback_history",
        stage: "verify",
        summary: "Read every issue the job's evidence recorded, each with all its observations, a page at a time: also the issues the handoff omits. Filter by status, by a candidate that observed the issue, by selected capabilities or by issue ids.",
        params: params_get_feedback_history,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "get_knowledge",
        stage: "verify",
        summary: "Read records of the frozen behavior knowledge: every global requirement, and of the contracts of one selected capability (or of all) those that contain every word of the query, at most limit, with the relations and evidence they name. Counts say what a slice left out.",
        params: params_get_knowledge,
        effects: &["read_state"],
        neutral: true,
    },
    ToolSpec {
        name: "cancel_operation",
        stage: "verify",
        summary: "Cancel a background operation of this job: stop only its own processes and end it as cancelled (what it sealed before, such as an author call's attempt and drafts, is kept). An operation that already ended is reported as it ended; one running in the foreground ends with its job.",
        params: params_cancel_operation,
        effects: &["stop_process"],
        neutral: true,
    },
    ToolSpec {
        name: "finish_draft",
        stage: "rewrite",
        summary: "End the draft job of a pair: its current candidate is what its main job imports as the first implementation. The candidate, the scopes and the digest of its generated files are sealed, and the job's status becomes draft_ready, which its main job's import waits for. Nothing is delivered, and nothing this job compared is evidence: the main job compares the candidate itself.",
        params: params_finish_draft,
        effects: &["write_state"],
        neutral: false,
    },
    ToolSpec {
        name: "import_draft",
        stage: "rewrite",
        summary: "In the main job of a pair, once its contract is sealed: wait for the draft job's first implementation and take it as this job's first candidate. The draft's files are checked against what the draft job sealed, put into this job's own workspace, measured against the original and integrated as a save of an author's drafts is; this job verifies them itself, and nothing the draft job observed is evidence. Outcomes: imported (the job has its first candidate), rejected (the save refused the files: rejected_paths for what integration refused, original_overlap for drafts over the owner's limits; the drafts stay for an implement call), unavailable (the draft job failed, was cancelled, is paused, took too long or does not match: this job writes the first implementation itself). Made once. By hand it is refused while the draft job has not ended; a fork takes a draft that is ready and ends nothing.",
        params: params_import_draft,
        effects: &["write_state"],
        neutral: false,
    },
];

pub fn catalog() -> Value {
    let tools: Vec<Value> = TOOLS
        .iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "stage": spec.stage,
                "summary": spec.summary,
                "params": (spec.params)(),
                "effects": spec.effects,
                "neutral": spec.neutral,
            })
        })
        .collect();
    json!({
        "operation": "job_tools",
        "tools": tools,
    })
}

pub fn catalog_json() -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&catalog())?);
    Ok(())
}
