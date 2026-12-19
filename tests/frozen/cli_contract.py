"""Frozen CLI contracts for Sub Nano Rust.

Each case prints a deterministic JSON summary of one public Nanolize CLI
behaviour. The harness runs the original Python package in this checkout and,
once it exists in the candidate tree, the Rust binary instead.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = "examples/capability_project"
MANIFEST = "examples/capability_project/capabilities.json"


def _canonical(value) -> str:
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


def _sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _command():
    env = dict(os.environ)
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    override = env.get("SUB_NANO_BIN")
    if override:
        return [override], env
    for rel in (
        "target/release/sub-nano-rust.exe",
        "target/release/sub-nano-rust",
        "rust/target/release/sub-nano-rust.exe",
        "rust/target/release/sub-nano-rust",
    ):
        candidate = ROOT / rel
        if candidate.is_file():
            return [str(candidate)], env
    env["PYTHONPATH"] = str(ROOT / "src") + os.pathsep + env.get("PYTHONPATH", "")
    return [sys.executable, "-X", "utf8", "-m", "nanolize"], env


def run_cli(args: list[str], *, timeout: int = 180) -> str:
    command, env = _command()
    completed = subprocess.run(
        command + args,
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    if completed.returncode != 0:
        sys.stderr.write(completed.stderr[-4000:])
        sys.stderr.write(completed.stdout[-1000:])
        raise SystemExit(
            f"nanolize {' '.join(args)} exited {completed.returncode}"
        )
    return completed.stdout


def run_json(args: list[str], **kwargs):
    return json.loads(run_cli(args, **kwargs))


def emit(value) -> None:
    sys.stdout.write(_canonical(value) + "\n")


def case_repo_inspect() -> None:
    data = run_json(["inspect", FIXTURE, "--json"])
    emit(
        {
            key: data.get(key)
            for key in (
                "schema_version",
                "operation",
                "scope",
                "complete",
                "metrics",
                "source_extensions",
                "python_import_edges",
                "candidate_count",
                "candidates_truncated",
                "warnings",
                "limitations",
            )
        }
    )


def case_repo_discover() -> None:
    data = run_json(["discover", FIXTURE, "--json"])
    inventory = data.get("inventory", {})
    entrypoints = data.get("entrypoints", {})
    emit(
        {
            "schema_version": data.get("schema_version"),
            "operation": data.get("operation"),
            "complete": data.get("complete"),
            "source_files": data.get("source_files"),
            "source_lines": data.get("source_lines"),
            "inventory_count": len(inventory),
            "inventory_sha256": _sha256(_canonical(inventory)),
            "test_files": len(data.get("test_files", [])),
            "groups": data.get("groups"),
            "entrypoints": {
                "selected": entrypoints.get("selected"),
                "candidates": [
                    row.get("path")
                    for row in entrypoints.get("candidates", [])
                ],
            },
            "warnings": data.get("warnings"),
            "limitations": data.get("limitations"),
            "next_step": data.get("next_step"),
        }
    )


def case_repo_count_tokens() -> None:
    data = run_json(["count-tokens", FIXTURE, "--json"])
    emit(
        {
            key: data.get(key)
            for key in (
                "schema_version",
                "operation",
                "total_tokens",
                "source_tokens",
                "configuration_tokens",
                "complete",
                "unmeasured",
                "left_out",
                "warnings",
                "tokenizer",
            )
        }
        | {"file_count": len(data.get("files", []))}
    )


def _write_fixture_plan(directory: Path) -> Path:
    plan = directory / "plan.json"
    run_cli(
        [
            "plan",
            FIXTURE,
            "--capabilities",
            MANIFEST,
            "--retain",
            "50",
            "--output",
            str(plan),
            "--json",
        ]
    )
    return plan


def case_plan_summary() -> None:
    with tempfile.TemporaryDirectory(prefix="subnano-plan-") as raw:
        plan = json.loads(
            _write_fixture_plan(Path(raw)).read_text(encoding="utf-8")
        )
    selection = plan.get("selection", {})
    emit(
        {
            key: plan.get(key)
            for key in (
                "schema_version",
                "operation",
                "status",
                "name",
                "goal",
                "manifest_sha256",
                "operation_contract_digest",
                "mode",
                "scope_policy",
                "retain_percent",
                "complete",
                "warnings",
                "source_budget",
                "minimum",
            )
        }
        | {
            "selection": {
                "kept": selection.get("kept"),
                "removed": selection.get("removed"),
                "reason": selection.get("reason"),
                "configuration_tokens": selection.get("configuration_tokens"),
            },
            "check_names": {
                group: [row.get("name") for row in rows]
                for group, rows in plan.get("checks", {}).items()
            },
        }
    )


def case_verification_scope_audit() -> None:
    with tempfile.TemporaryDirectory(prefix="subnano-audit-") as raw:
        plan = _write_fixture_plan(Path(raw))
        audit = run_json(
            ["scope-audit", FIXTURE, "--plan", str(plan), "--json"]
        )
    emit(audit)


def case_run_presentation_plan_html() -> None:
    rendered = []
    for _ in range(2):
        with tempfile.TemporaryDirectory(prefix="subnano-html-") as raw:
            directory = Path(raw)
            html_path = directory / "plan.html"
            run_cli(
                [
                    "plan",
                    FIXTURE,
                    "--capabilities",
                    MANIFEST,
                    "--retain",
                    "50",
                    "--output",
                    str(directory / "plan.json"),
                    "--html",
                    str(html_path),
                    "--json",
                ]
            )
            text = html_path.read_text(encoding="utf-8")
            for variant in (
                str(directory),
                str(directory).replace("\\", "/"),
                str(directory).replace("\\", "\\\\"),
            ):
                text = text.replace(variant, "<TMP>")
            text = re.sub(
                r'("git_head":\s*)(?:null|"[0-9a-fA-F]{7,64}")',
                r'\1"<GIT_HEAD>"',
                text,
            )
            rendered.append(text)
    if rendered[0] != rendered[1]:
        sys.stderr.write("plan HTML is not deterministic across runs\n")
        raise SystemExit(1)
    emit(
        {
            "schema_version": 1,
            "deterministic": True,
            "length": len(rendered[0]),
            "sha256": _sha256(rendered[0]),
        }
    )


def case_prompts_list() -> None:
    data = run_json(["prompts", "list", "--json"])
    entries = data.get("entries", [])
    emit(
        {
            "schema_version": data.get("schema_version"),
            "entry_count": len(entries),
            "entries_sha256": _sha256(_canonical(entries)),
        }
    )


def case_job_tools() -> None:
    data = run_json(["job-tools", "--json"])
    tools = data.get("tools", [])
    emit(
        {
            "operation": data.get("operation"),
            "tool_count": len(tools),
            "tools_sha256": _sha256(_canonical(tools)),
        }
    )


def case_identity() -> None:
    emit(run_json(["identity", "--json"]))


def case_workflow() -> None:
    data = run_json(["workflow", "--json"])
    emit(
        {
            "schema_version": data.get("schema_version"),
            "stage_ids": [stage.get("id") for stage in data.get("stages", [])],
            "payload_sha256": _sha256(_canonical(data)),
        }
    )


CASES = {
    "repo-inspect": case_repo_inspect,
    "repo-discover": case_repo_discover,
    "repo-count-tokens": case_repo_count_tokens,
    "plan-summary": case_plan_summary,
    "verification-scope-audit": case_verification_scope_audit,
    "run-presentation-plan-html": case_run_presentation_plan_html,
    "prompts-list": case_prompts_list,
    "job-tools": case_job_tools,
    "identity": case_identity,
    "workflow": case_workflow,
}


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1] not in CASES:
        sys.stderr.write("usage: cli_contract.py " + "|".join(CASES) + "\n")
        return 2
    CASES[sys.argv[1]]()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
