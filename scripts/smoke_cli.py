#!/usr/bin/env python3
"""Smoke-test a built Sub-REx64 `sub-nano-rust` binary.

Checks:
  1. `--version` prints `sub-nano-rust <version>`.
  2. `--help` lists the core subcommands and exits 0.
  3. `identity --json` returns `operation_count == 51`.
  4. MCP `serve` over stdio completes `initialize` and `tools/list` with 51 tools.
  5. All 10 frozen CLI contract cases in `tests/frozen/cli_contract.py` exit 0 and emit valid JSON.

Usage:
    python scripts/smoke_cli.py [--binary path/to/sub-nano-rust.exe]
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
CASES = [
    "repo-inspect",
    "repo-discover",
    "repo-count-tokens",
    "plan-summary",
    "verification-scope-audit",
    "run-presentation-plan-html",
    "prompts-list",
    "job-tools",
    "identity",
    "workflow",
]


def find_binary(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit).resolve()
        if p.is_file():
            return p
        raise SystemExit(f"--binary not found: {p}")
    for rel in (
        "rust/target/release/sub-nano-rust.exe",
        "rust/target/release/sub-nano-rust",
        "target/release/sub-nano-rust.exe",
        "target/release/sub-nano-rust",
    ):
        p = ROOT / rel
        if p.is_file():
            return p
    raise SystemExit("sub-nano-rust binary not found; pass --binary or run cargo build --release")


def run(bin_path: Path, args: list[str], env: dict[str, str], timeout: int = 60) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(bin_path)] + args,
        cwd=str(ROOT),
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def mcp_roundtrip(bin_path: Path, env: dict[str, str]) -> int:
    import queue
    import threading

    proc = subprocess.Popen(
        [str(bin_path), "serve"],
        cwd=str(ROOT),
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    lines: "queue.Queue[str | None]" = queue.Queue()

    def pump() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            lines.put(line)
        lines.put(None)

    reader = threading.Thread(target=pump, daemon=True)
    reader.start()

    def next_line(timeout_s: float = 15.0) -> str:
        try:
            item = lines.get(timeout=timeout_s)
        except queue.Empty as exc:
            raise RuntimeError(f"MCP reply timed out after {timeout_s:.0f}s") from exc
        if item is None:
            raise RuntimeError("MCP server closed stdout unexpectedly")
        return item

    try:
        init_req = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "sub-rex64-smoke", "version": "0.2.0"},
            },
        }
        assert proc.stdin is not None
        proc.stdin.write(json.dumps(init_req) + "\n")
        proc.stdin.flush()
        init_reply = json.loads(next_line())
        if "error" in init_reply:
            raise RuntimeError(f"MCP initialize error: {init_reply['error']}")

        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        proc.stdin.write(
            json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}) + "\n"
        )
        proc.stdin.flush()
        for _ in range(10):
            msg = json.loads(next_line())
            if msg.get("id") == 2:
                if "error" in msg:
                    raise RuntimeError(f"MCP tools/list error: {msg['error']}")
                tools = msg["result"]["tools"]
                return len(tools)
        raise RuntimeError("MCP tools/list reply id=2 not received")
    finally:
        try:
            if proc.stdin:
                proc.stdin.close()
        except OSError:
            pass
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", help="Path to sub-nano-rust binary")
    args = parser.parse_args()
    bin_path = find_binary(args.binary)

    env = dict(os.environ)
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    env["SUB_NANO_BIN"] = str(bin_path)

    checks: list[tuple[str, bool, str]] = []

    p = run(bin_path, ["--version"], env)
    ok = p.returncode == 0 and p.stdout.strip().startswith("sub-nano-rust ")
    checks.append(("--version", ok, p.stdout.strip()))

    p = run(bin_path, ["--help"], env)
    ok = p.returncode == 0 and all(k in p.stdout for k in ("inspect", "serve-run", "verify", "pe"))
    checks.append(("--help", ok, f"exit {p.returncode}"))

    p = run(bin_path, ["identity", "--json"], env)
    try:
        ident = json.loads(p.stdout) if p.returncode == 0 else {}
    except json.JSONDecodeError:
        ident = {}
    ok = ident.get("operation_count") == 51 and ident.get("operation") == "identity"
    checks.append(("identity --json", ok, f"operation_count={ident.get('operation_count')}"))

    try:
        ntools = mcp_roundtrip(bin_path, env)
        checks.append(("MCP serve initialize + tools/list", ntools == 51, f"tools/list returned {ntools} tools"))
    except Exception as exc:  # noqa: BLE001 - report exact smoke failure
        checks.append(("MCP serve initialize + tools/list", False, str(exc)))

    for case in CASES:
        proc = subprocess.run(
            [sys.executable, "tests/frozen/cli_contract.py", case],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=180,
        )
        ok = False
        note = f"exit {proc.returncode}"
        if proc.returncode == 0:
            try:
                json.loads(proc.stdout)
                ok = True
                note = "valid JSON"
            except json.JSONDecodeError:
                note = "stdout was not valid JSON"
        checks.append((f"contract {case}", ok, note))

    passed = sum(1 for _, ok, _ in checks if ok)
    for name, ok, note in checks:
        print(f"[{'PASS' if ok else 'FAIL'}] {name}: {note}")
    print(f"SMOKE SUMMARY: {passed}/{len(checks)} passed (binary={bin_path})")
    return 0 if passed == len(checks) else 1


if __name__ == "__main__":
    sys.exit(main())
