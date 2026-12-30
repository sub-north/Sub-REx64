#!/usr/bin/env python3
"""Reproduce the synthetic MSVC x64 PE recompile-and-compare parity check.

Compiles benchmarks/windows-x64-pe/fixture.c with MSVC `cl /LD /O2`, decompiles
each of the 6 exported functions with a chosen Zword binary (`zword decompile ... --text`),
recompiles Zword's emitted C with MSVC `cl /LD /Od`, and executes both DLLs on the
33 deterministic behavior vectors from `pe_gate.rs::fixture_specs()` (plus the
16-element `zStore` output buffer) via `ctypes`.

Requires Windows x64 with Visual Studio Build Tools (`vswhere.exe` -> `vcvars64.bat`).
Writes only inside `--work-dir` and a Zword store subfolder of `--work-dir`.

Usage:
    python scripts/verify_live_pe_parity.py --zword C:/tools/zword.exe --work-dir C:/tmp/sre-parity
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[1]
FIXTURE_C = ROOT / "benchmarks" / "windows-x64-pe" / "fixture.c"


def u32(x: int) -> int:
    return x & 0xFFFFFFFF


def build_vectors():
    return [
        ("zAdd", [ctypes.c_int32, ctypes.c_int32], [
            ([1, 2], u32(3), None), ([0, 0], u32(0), None), ([-7, 5], u32(-2), None),
            ([100000, 200000], u32(300000), None), ([2147483647, 1], u32(-2147483648), None),
        ], False),
        ("zMix", [ctypes.c_int32, ctypes.c_int32], [
            ([1, 2], 11, None), ([5, 2], 13, None), ([-3, -9], 0, None), ([0, 0], 0, None), ([100, -100], 400, None),
        ], False),
        ("zSumTo", [ctypes.c_int32], [
            ([0], 0, None), ([1], 1, None), ([2], 3, None), ([10], 55, None), ([100], 5050, None), ([-5], 0, None),
        ], False),
        ("zLoop", [ctypes.c_uint32, ctypes.c_uint32], [
            ([0, 1], 1, None), ([1, 1], 1015568748, None), ([5, 7], 211918734, None),
            ([20, 0], 2768872580, None), ([100, 4294967295], 2379357699, None),
        ], False),
        ("zSwitch", [ctypes.c_int32], [
            ([0], 7, None), ([1], 11, None), ([2], 19, None), ([3], 23, None),
            ([4], 11, None), ([-2], u32(-7), None), ([99], 296, None),
        ], False),
        ("zStore", [ctypes.POINTER(ctypes.c_int32), ctypes.c_int32], [
            ([None, 0], u32(-1), None), ([0, 7], u32(7), 22), ([0, -3], u32(-3), u32(-8)),
            ([0, 12345], 12345, 37036), ([0, 2147483647], 2147483647, 2147483646),
        ], True),
    ]


def discover_vcvars() -> Path:
    pf86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
    vswhere = Path(pf86) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    if not vswhere.is_file():
        raise SystemExit(f"vswhere.exe not found at {vswhere}")
    out = subprocess.run(
        [str(vswhere), "-latest", "-products", "*", "-property", "installationPath"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    vcvars = Path(out) / "VC" / "Auxiliary" / "Build" / "vcvars64.bat"
    if not vcvars.is_file():
        raise SystemExit(f"vcvars64.bat not found at {vcvars}")
    return vcvars


def make_cl_runner(work: Path, vcvars: Path, env: dict[str, str]):
    def run_cl(extra_args: list[str], name: str):
        bat = work / f"{name}.bat"
        log = work / f"{name}.log"
        cmdline = " ".join(f'"{a}"' for a in ["cl"] + extra_args)
        bat.write_text(
            f'@echo off\r\ncall "{vcvars}" >nul\r\n{cmdline} > "{log}" 2>&1\r\nexit /b %errorlevel%\r\n',
            encoding="utf-8",
        )
        p = subprocess.run(["cmd.exe", "/d", "/c", str(bat)], cwd=str(work), env=env, capture_output=True, text=True, timeout=120)
        text = log.read_text(errors="replace") if log.is_file() else ""
        return p.returncode, text
    return run_cl


def make_call(dll_path: Path, name: str, argtypes: list, has_ptr: bool):
    lib = ctypes.CDLL(str(dll_path))
    fn = getattr(lib, name)
    fn.argtypes = argtypes
    fn.restype = ctypes.c_uint32

    def call(vec_args):
        buf = (ctypes.c_int32 * 16)(*([0] * 16))
        if has_ptr:
            first = None if vec_args[0] is None else buf
            args = [first, vec_args[1]]
        else:
            args = list(vec_args)
        ret = fn(*args) & 0xFFFFFFFF
        return ret, tuple(int(v) & 0xFFFFFFFF for v in buf)
    return call


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--zword", required=True, help="Path to zword.exe")
    parser.add_argument("--work-dir", required=True, help="Isolated output directory (non-AppData recommended on Windows)")
    args = parser.parse_args()

    zword = Path(args.zword).resolve()
    work = Path(args.work_dir).resolve()
    store = work / "zword-store"
    work.mkdir(parents=True, exist_ok=True)
    store.mkdir(parents=True, exist_ok=True)
    assert FIXTURE_C.is_file(), f"fixture.c missing: {FIXTURE_C}"

    env = dict(os.environ)
    env["TMP"] = str(work / "tmp")
    env["TEMP"] = str(work / "tmp")
    env["LOCALAPPDATA"] = str(work / "localappdata")
    for key in ("TMP", "TEMP", "LOCALAPPDATA"):
        Path(env[key]).mkdir(parents=True, exist_ok=True)

    vcvars = discover_vcvars()
    run_cl = make_cl_runner(work, vcvars, env)

    orig_dll = work / "fixture_original.dll"
    rc, log = run_cl(["/nologo", "/LD", "/O2", f"/Fe:{orig_dll}", f"/Fo:{work / 'orig_obj' / ''}", str(FIXTURE_C)], "build_original")
    if rc != 0 or not orig_dll.is_file():
        raise SystemExit(f"MSVC fixture.c compile failed:\n{log[-1000:]}")

    specs = build_vectors()
    total_vectors = sum(len(s[2]) for s in specs)
    assert total_vectors == 33
    header = "#include <stdint.h>\n#include <stdbool.h>\n#include <stddef.h>\n"
    results = []
    totals = {"original_matches_spec": 0, "recompiled_matches_spec": 0, "original_matches_recompiled": 0}
    total_decomp_s = 0.0

    for name, argtypes, vecs, has_ptr in specs:
        t0 = time.perf_counter()
        p = subprocess.run(
            [str(zword), "decompile", str(orig_dll), name, "--text", "--no-pdb", "--budget-ms", "600000", "--store", str(store)],
            capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, cwd=str(work), timeout=600,
        )
        dt = time.perf_counter() - t0
        total_decomp_s += dt
        c_text = p.stdout
        if p.returncode != 0:
            results.append({"function": name, "zword_exit": p.returncode, "recompiled": False, "error": p.stderr[-500:]})
            continue
        if c_text.lstrip().startswith("{"):
            try:
                j = json.loads(c_text)
                c_text = j.get("code") or j.get("text") or c_text
            except json.JSONDecodeError:
                pass
        c_file = work / f"recompiled_{name}.c"
        c_file.write_text(header + c_text + "\n", encoding="utf-8")
        rc2, clog = run_cl(
            ["/nologo", "/LD", "/Od", f"/Fe:{work / f'recompiled_{name}.dll'}", f"/Fo:{work / f'recomp_{name}_obj' / ''}", str(c_file), "/link", f"/EXPORT:{name}"],
            f"cl_recompiled_{name}",
        )
        recomp_dll = work / f"recompiled_{name}.dll"
        if rc2 != 0 or not recomp_dll.is_file():
            results.append({"function": name, "zword_exit": 0, "recompiled": False, "decompile_seconds": round(dt, 4), "compile_log": clog[-600:]})
            continue

        call_o = make_call(orig_dll, name, argtypes, has_ptr)
        call_r = make_call(recomp_dll, name, argtypes, has_ptr)
        o_ok = r_ok = pair_ok = 0
        for vargs, exp, exp_mem0 in vecs:
            ro, bo = call_o(vargs)
            rr, br = call_r(vargs)
            mem_o = True if exp_mem0 is None else bo[0] == u32(exp_mem0)
            mem_r = True if exp_mem0 is None else br[0] == u32(exp_mem0)
            if ro == exp and mem_o:
                o_ok += 1
            if rr == exp and mem_r:
                r_ok += 1
            if ro == rr and bo == br:
                pair_ok += 1
        totals["original_matches_spec"] += o_ok
        totals["recompiled_matches_spec"] += r_ok
        totals["original_matches_recompiled"] += pair_ok
        results.append({
            "function": name, "recompiled": True, "vectors": len(vecs),
            "original_matches_spec": o_ok, "recompiled_matches_spec": r_ok, "original_matches_recompiled": pair_ok,
            "decompile_seconds": round(dt, 4), "has_opaque": "__opaque" in c_text,
        })
        print(f"{name}: recompiles={True} orig==spec={o_ok}/{len(vecs)} recomp==spec={r_ok}/{len(vecs)} orig==recomp={pair_ok}/{len(vecs)} decomp={dt:.3f}s")

    ver = subprocess.run([str(zword), "--version"], capture_output=True, text=True, env=env).stdout.strip()
    summary = {
        "zword_sha256": hashlib.sha256(zword.read_bytes()).hexdigest(),
        "zword_version": ver,
        "fixture_c_sha256": hashlib.sha256(FIXTURE_C.read_bytes()).hexdigest(),
        "fixture_dll_sha256": hashlib.sha256(orig_dll.read_bytes()).hexdigest(),
        "functions_total": 6,
        "functions_recompiled": sum(1 for r in results if r.get("recompiled")),
        "vectors_total": total_vectors,
        **{f"{k}_vectors": v for k, v in totals.items()},
        "total_decompile_wall_seconds": round(total_decomp_s, 4),
        "results": results,
    }
    out_json = work / "live-gate-summary.json"
    out_json.write_text(json.dumps(summary, indent=2), encoding="utf-8")
    passed = (
        summary["functions_recompiled"] == 6
        and summary["original_matches_spec_vectors"] == 33
        and summary["recompiled_matches_spec_vectors"] == 33
        and summary["original_matches_recompiled_vectors"] == 33
    )
    print(f"PARITY GATE {'PASS' if passed else 'FAIL'}: summary={out_json}")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
