mod analysis;
mod check_scope;
mod cli_job;
mod cli_verify;
mod discovery;
mod job_tools;
mod node;
mod planner;
mod scope_check;
mod snapshot;
mod syntax;
mod token_count;
mod viewer;

use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

fn main() {
    if let Err(err) = run() {
        eprintln!("{err:#}");
        std::process::exit(1);
    }
}

fn absolute(path: &str) -> Result<PathBuf> {
    let raw = fs::canonicalize(path).with_context(|| format!("Path not found: {path}"))?;
    let text = raw.to_string_lossy();
    Ok(PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text)))
}

fn value_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn positional(args: &[String], taken: &[&str]) -> Option<String> {
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if arg.starts_with('-') {
            if !arg.contains('=') && taken.contains(&arg.as_str()) {
                skip = true;
            }
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &args[..] } else { &args[1..] };
    match command {
        "--help" | "-h" | "help" => {
            print!("{}", usage_text());
            Ok(())
        }
        "--version" | "-V" => {
            println!("sub-nano-rust {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "inspect" => inspect(rest),
        "discover" => discover(rest),
        "plan" => plan(rest),
        "count-tokens" => token_count::run(rest),
        "prompts" => prompts(rest),
        "job-tools" => job_tools::catalog_json(),
        "job-init" => cli_job::job_init(rest),
        "job-state" => cli_job::job_state(rest),
        "job-step" => cli_job::job_step(rest),
        "job-run" => cli_job::job_run(rest),
        "job-journal" => cli_job::job_journal(rest),
        "job-artifact" => cli_job::job_artifact(rest),
        "job-set-checks" => cli_job::job_set_checks(rest),
        "job-candidate" => cli_job::job_candidate(rest),
        "review-init" => cli_job::review_init(rest),
        "review-status" => cli_job::review_status(rest),
        "review-submit" => cli_job::review_submit(rest),
        "review-step" => cli_job::review_step(rest),
        "review-run" => cli_job::review_run(rest),
        "review-cancel" => cli_job::review_cancel(rest),
        "review-hold" => cli_job::review_hold(rest),
        "review-resume" => cli_job::review_resume(rest),
        "review-cleanup" => cli_job::review_cleanup(rest),
        "review-events" => cli_job::review_events(rest),
        "identity" => identity(rest),
        "baseline" => cli_verify::baseline_command(rest),
        "verify" => cli_verify::verify_command(rest),
        "serve" => sub_nano_rust::mcp::serve_stdio(),
        "serve-pe" => sub_nano_rust::mcp::serve_pe_stdio(),
        "pe" => {
            println!("{}", sub_nano_rust::pe_tools::run_pe_cli(rest)?);
            Ok(())
        }
        "pe-bench" => {
            println!("{}", sub_nano_rust::pe_bench::run_pe_bench_cli(rest)?);
            Ok(())
        }
        "codegraph" => {
            println!("{}", sub_nano_rust::scope_ext::run_scope_ext_cli(&args)?);
            Ok(())
        }
        "sky" => {
            sub_nano_rust::sky_server::run_sky_cli(rest)?;
            Ok(())
        }
        "autofa" => {
            println!("{}", sub_nano_rust::autofa::run_autofa_cli(rest)?);
            Ok(())
        }
        "harness" => {
            println!("{}", sub_nano_rust::harness::run_harness_cli(rest)?);
            Ok(())
        }
        "run-loop" => {
            println!("{}", sub_nano_rust::engine_loop::run_loop_cli(rest)?);
            Ok(())
        }
        "chat" => sub_nano_rust::engine_loop::run_chat_cli(rest),
        "serve-run" => {
            println!("{}", sub_nano_rust::run_control::serve_cli(rest)?);
            Ok(())
        }
        "workflow" => print_embedded("workflow.json", include_str!("../assets/workflow.json")),
        "scope-audit" => scope_audit(rest),
        _ => Err(anyhow!("unsupported command: {command}")),
    }
}

fn inspect(args: &[String]) -> Result<()> {
    let path = positional(args, &["--scope", "--limit"]).unwrap_or_else(|| ".".into());
    let root = absolute(&path)?;
    let scope = value_arg(args, "--scope").unwrap_or_else(|| ".".into());
    let limit = match value_arg(args, "--limit") {
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .context("limit must be between 1 and 100")?,
        None => 20,
    };
    let repo = snapshot::read(&root, &scope)?;
    let report = analysis::inspect(&repo.snapshot()?, limit);
    print_json(&report)
}

fn discover(args: &[String]) -> Result<()> {
    let path = positional(args, &["--entrypoint"]).unwrap_or_else(|| ".".into());
    let root = absolute(&path)?;
    let repo = snapshot::read(&root, ".")?;
    let report = discovery::discover(&repo);
    print_json(&report)
}

fn plan(args: &[String]) -> Result<()> {
    let path = positional(
        args,
        &[
            "--capabilities",
            "--retain",
            "--output",
            "--html",
            "--state-root",
            "--selection",
            "--scope",
            "--lock",
            "--exclude",
        ],
    )
    .unwrap_or_else(|| ".".into());
    let root = absolute(&path)?;
    let capabilities = value_arg(args, "--capabilities").context("--capabilities is required")?;
    let raw: Value = serde_json::from_str(
        &fs::read_to_string(&capabilities)
            .with_context(|| format!("Cannot read {capabilities}"))?,
    )?;
    let repo = snapshot::read(&root, ".")?;
    let scope_mode = value_arg(args, "--scope").unwrap_or_else(|| "core".into());
    let plan = planner::plan(&repo, &raw, &scope_mode)?;
    let mut shown = plan.clone();
    if let Some(output) = value_arg(args, "--output") {
        fs::write(&output, serde_json::to_vec(&plan)?)
            .with_context(|| format!("Cannot write {output}"))?;
        let destination = std::path::absolute(&output)?;
        shown["plan_path"] = json!(destination.to_string_lossy());
    }
    let checked = match scope_check::try_load_bound_index(&root, &plan) {
        Some(index) => scope_check::attach_with_index(&root, &plan, &repo, &index),
        None => scope_check::attach(&root, &plan, &repo),
    };
    if let Some(html) = value_arg(args, "--html") {
        let mut for_html = shown.clone();
        for_html["scope_check"] = scope_check::public(&checked);
        fs::write(&html, viewer::html(for_html)?)
            .with_context(|| format!("Cannot write {html}"))?;
        let destination = std::path::absolute(&html)?;
        shown["html_path"] = json!(destination.to_string_lossy());
    }
    shown["scope_check"] = checked;
    ensure!(flag(args, "--json"), "only --json output is supported");
    print_json(&shown)
}

fn entry_text(lines: &Value) -> String {
    lines
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|line| match line {
                    Value::String(text) => text.clone(),
                    Value::Array(parts) => parts
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn prompts(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("list") => {
            let catalog: Value = serde_json::from_str(include_str!("../data/prompts.json"))?;
            let prompts = catalog["prompts"]
                .as_object()
                .context("prompts catalog is missing prompts")?;
            let role = value_arg(args, "--role");
            let mut rows = vec![];
            for (id, entry) in prompts {
                let roles = entry["roles"].as_array().cloned().unwrap_or_default();
                if let Some(wanted) = &role {
                    if !roles.iter().any(|r| r.as_str() == Some(wanted.as_str())) {
                        continue;
                    }
                }
                let text = entry_text(&entry["text"]);
                let mut slots: Vec<String> = entry
                    .get("slots")
                    .and_then(Value::as_object)
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                slots.sort();
                rows.push(json!({
                    "id": id,
                    "roles": roles,
                    "slots": slots,
                    "characters": text.chars().count(),
                    "title": entry["title"],
                }));
            }
            if flag(args, "--json") {
                print_json(&json!({"schema_version": 1, "entries": rows}))
            } else {
                for row in &rows {
                    println!(
                        "{}  {:>6}  {}  {}",
                        row["id"].as_str().unwrap_or(""),
                        row["characters"],
                        row["roles"]
                            .as_array()
                            .map(|r| r
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(","))
                            .unwrap_or_default(),
                        row["title"].as_str().unwrap_or("")
                    );
                }
                Ok(())
            }
        }
        Some("show" | "find" | "check" | "role") => {
            println!("{}", sub_nano_rust::prompts_ext::run_prompts_ext_cli(args)?);
            Ok(())
        }
        _ => Err(anyhow!(
            "usage: sub-nano-rust prompts <list [--json] | show <id> | find <query> [--role <r>] | check | role <role>>"
        )),
    }
}

fn print_embedded(name: &str, raw: &str) -> Result<()> {
    let value: Value = serde_json::from_str(raw)
        .with_context(|| format!("cannot parse embedded {name}"))?;
    print_json(&value)
}

fn identity(args: &[String]) -> Result<()> {
    let digest = "86d44433067e9d6d315844ef14e35788f0ea18c60383eb4071199ad978db88c4";
    let expected = value_arg(args, "--expected-digest");
    let compatibility = match expected.as_deref() {
        None => "unknown",
        Some(given) => {
            let valid = given.len() == 64
                && given
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            ensure!(valid, "Expected operation digest must be a lowercase SHA-256");
            if given == digest { "aligned" } else { "mismatch" }
        }
    };
    let mut result = json!({
        "schema_version": 1,
        "operation": "identity",
        "version": "1.0",
        "operation_contract_digest": digest,
        "operation_count": 51,
        "compatibility": compatibility,
        "limits": ["Effect annotations do not authorize commands or isolate execution."],
    });
    if flag(args, "--catalog") {
        let catalog = sub_nano_rust::mcp::operation_catalog();
        ensure!(
            catalog.len() == 51,
            "operation catalog must contain 51 entries, found {}",
            catalog.len()
        );
        ensure!(
            result["operation_count"].as_u64() == Some(catalog.len() as u64),
            "operation_count must match the operation catalog length"
        );
        let computed = sub_nano_rust::mcp::operation_catalog_digest();
        ensure!(
            computed == digest,
            "operation catalog digest mismatch: expected {digest}, computed {computed}"
        );
        if let Some(object) = result.as_object_mut() {
            object.insert("catalog".to_string(), Value::Array(catalog));
        }
    }
    if compatibility == "mismatch" {
        print_json(&result)?;
        std::process::exit(1);
    }
    print_json(&result)
}

fn usage_text() -> &'static str {
    r#"sub-nano-rust — native Rust controller, verification, PE analysis, and MCP server for Sub-REx64

USAGE:
    sub-nano-rust <COMMAND> [ARGS...]
    sub-nano-rust --help | -h | help
    sub-nano-rust --version | -V

REPOSITORY & PLANNING (Nanolize-compatible):
    inspect, discover, plan, count-tokens, prompts, workflow, scope-audit, identity

FROZEN BASELINES & VERIFICATION:
    baseline, verify, harness (run `sub-nano-rust harness --help` for subcommands)

JOB & REVIEW LIFECYCLES:
    job-tools, job-init, job-state, job-step, job-run, job-journal, job-artifact,
    job-set-checks, job-candidate, review-init, review-status, review-submit,
    review-step, review-run, review-cancel, review-hold, review-resume, review-cleanup,
    review-events

PE ANALYSIS & BENCHMARKING:
    pe, pe-bench, codegraph, autofa
    (`sub-nano-rust pe` expects one of: inspect, decompile, strings, xrefs, evidence, select, gate, fixture-check, job)

SERVERS, RUN CONTROL & AGENT LOOPS:
    serve (51-tool MCP stdio server), serve-pe (PE MCP stdio server), serve-run,
    run-loop, chat, sky (local HTML/SSE run dashboard)

Prompts for agent-backed commands go to stdin or the configured prompt argument.
Configure CLI workers in agents.json (see agents.example.json); nothing runs unselected.
"#
}

fn scope_audit(args: &[String]) -> Result<()> {
    let plan_path = value_arg(args, "--plan").context("--plan is required")?;
    let path = positional(args, &["--plan"]).unwrap_or_else(|| ".".into());
    let plan: Value = serde_json::from_str(
        &fs::read_to_string(&plan_path).with_context(|| format!("Cannot read {plan_path}"))?,
    )?;
    let result = check_scope::inspect_check_scope(&path, &plan).map_err(anyhow::Error::msg)?;
    print_json(&result)?;
    use std::io::Write;
    let _ = std::io::stdout().flush();
    if result["issues"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
    {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod cli_surface_tests {
    use super::*;

    #[test]
    fn usage_text_lists_core_subcommands() {
        let text = usage_text();
        for cmd in [
            "inspect",
            "serve",
            "serve-run",
            "pe",
            "verify",
            "harness",
            "--version",
        ] {
            assert!(text.contains(cmd), "usage missing {cmd}");
        }
    }
}
