# Zword Fork Modification & Provenance Notices (`FORK-NOTICES.md`)

These binaries and source files are a **modified derivative work** of **Zword** by **sai2fast**
(`https://github.com/sai2fast/zword`), licensed under the **Apache License, Version 2.0** (`LICENSE`).
Zword is third-party software; Sub-REx64 is not the upstream author of Zword. Modifications were made by
the Sub-REx64 maintainers in December 2026 for VEX.128 / SIMD decompilation fidelity and targeted subset sweeps.

## 1. Exact base and binary provenance

- Upstream base source snapshot: commit `4d673c9e62317a427e9fc52c3e2df7061a020b94` (Zword package version `0.1.0` preview, imported as `build-commit.txt`).
- Upstream `Cargo.toml`, `Cargo.lock`, and `build.rs` are **unchanged in content** relative to that base snapshot (no new crate dependencies).
- Line endings in the shipped source archive are LF; the base git snapshot contained CRLF in many files (line-ending-only differences are not modifications of behavior).
- Two test-only comment strings containing the original proprietary executable filename were anonymized to generic sample descriptions after testing; rebuilding proved the resulting binaries **byte-identical** to the tested binaries.
- `zword.exe` `--version` prints: `zword 0.1.0 (commit 4d673c9e6231, x86_64-pc-windows-msvc)`
  - Why it says `0.1.0` and `4d673c9e6231`: Zword's `Cargo.toml` version and `build-commit.txt` base hash were left unchanged so dependency locks and upstream tooling behavior stay exact. **Use the SHA-256 digests below — not `--version` — to identify this fork build.**
- **Newer upstream exists:** upstream Zword published `v0.2.7` on 2026-12-28 (`https://github.com/sai2fast/zword/releases/tag/v0.2.7`). This fork is pinned to the older tested `0.1.0` snapshot plus the changes listed here; it is **not** upstream `0.2.7` and is not claimed to outperform or supersede `0.2.7`.
- Point `ZWORD_BIN` or `PATH` at an upstream `zword.exe` if you prefer upstream releases over this fork.

### Shipped release binary SHA-256 (x86_64-pc-windows-msvc, `--release --locked`)

Built with `cargo +1.98.1 build --release --locked --offline --bin zword --bin zword-mcp` (rustc 1.98.1, MSVC target).

**Official release path remapping:** these published release binaries were compiled with `RUSTFLAGS` containing `--remap-path-prefix=<builder_user_home>=/rust-home` and `--remap-path-prefix=<build_dir>=/build/zword` so Rust panic-location strings (`file!()`) do not embed the builder's personal user home directory (mapped to `/rust-home`). (For `sub-nano-rust.exe` builds, `CFLAGS=-DNDEBUG` is also set so MSVC C `assert()` macros in C dependencies compile out their `_wassert` `L"__FILE__"` wide-string literals, which otherwise embed `.cargo` registry source paths.) Path remapping affects only diagnostic source-path strings, not program logic or machine code semantics. The full lib suite (**2,545 passed, 0 failed, 27 ignored**) and navigation suite (**9 passed, 0 failed**) were re-run with the same `RUSTFLAGS` on this exact build, and `scripts/verify_live_pe_parity.py` passed **6/6** recompilation and **33/33** behavior vectors on the exact `zword.exe` SHA-256 above. Both shipped `zword.exe` and `zword-mcp.exe` were verified to contain **0** occurrences of the builder's username in ASCII or UTF-16LE.

- `zword.exe`: `34914fdec345c70d788421fe7b5a510d8bee57309e35b2f99f1a6832cc668c02`
- `zword-mcp.exe`: `c4e2c049ba5dd586c0b4e0ea9c032198e630c8c70820345e1e102e34b33877ca`

## 2. Complete list of content-modified and added files vs base `4d673c9e`

Only these 17 `.rs` files differ in content from base snapshot `4d673c9e` (ignoring CRLF/LF). SHA-256 values below are of the exact bytes in the release source archive.

| File | SHA-256 | What changed |
| --- | --- | --- |
| `src/decompile/calls.rs` | `a6c71ea2d68a293d4e2bf76d0cfb46e0a8e2cc53a4ee98b005c49027c99d161b` | `written_lane` handles `Effect::X86FloatVector` (scalar non-compare -> float/double lane; packed/compare -> register lane) to type VEX float return values. |
| `src/decompile/profile.rs` | `e10d9d83963906a03cefc725e892c566ee0d7b3db38b77ef1cd57f2163fa8a90` | Selects packed-convert profiles (row 72 and successors 74/75, IR schema 48) for graphs containing VEX schema-48 lifts even when destination is a GPR or high XMM register; updated profile selection test expectation. |
| `src/decompile/ssa_build.rs` | `2e4c8d679627f5665eaae12875fe59a52b6f10be44fa2303ad6676d15efa268a` | SSA lowering and validity checks for `Effect::X86FloatVector`. |
| `src/decompile.rs` | `5732a7355c93396b2da51c475f824e1caa94f723f0a3b97310057422e1342fbc` | Legacy renderer fallback arm for `Effect::X86FloatVector` (matching `X86Float` handling; modern pipeline emits intrinsics). |
| `src/emulate/eval/width_tests.rs` | `ec02a999f1c3fb08c8bc7b65cffcf68e972387c08df2916b555131fec175e5a5` | Added emulator unit tests for packed/scalar float merges, FMA, and comparisons. |
| `src/emulate/eval.rs` | `fca62955aa4f0effe6d3e6467c83210549aa4667091a518868b915e3c6f3618c` | Machine evaluator (`x86_float_vector`) for `Effect::X86FloatVector` effects. |
| `src/ir.rs` | `77893734affeaf7773840ce6a8245741b727f5f60b7bb5da1ef16597bb04e0cf` | Added `X86FloatVectorOp`, `Effect::X86FloatVector`, `x86_float_vector_valid`, module declaration for `x86_simd_float`, and `graph_has_x86_vex_ir48` profile detector (IR schema 48). |
| `src/main.rs` | `c3c764a366ee17d3152f6e9f51032162a2ab2d80a273eb31ac5cc9f217635a4f` | Added `subset-sweep` CLI subcommand (clap `hide = true`, functional): `zword subset-sweep <binary_id_or_path> <sweep_id> --addresses-file <json_va_array> --out <jsonl> [--store <dir>] [--workers N] [--opaque-sources-only]`. |
| `src/ssa.rs` | `1a7dfb832b579fd8cce888473ccd4d63e61b007bb78dbdb573809924b3345134` | SSA read/write/effect-access handling for `Effect::X86FloatVector`. |
| `src/sweep/complete.rs` | `6fc068f028a13c1d27fff52658b53c4ced67fb392e7d130518a48405961bb2f9` | Added `run_targeted_sweep_text` and support types to drive Zword sweep worker decompilation on an explicit VA list into JSONL rows. |
| `src/sweep/export.rs` | `db347f606f6d6d91a73a097b5c69bcfbc69324052fbafd321f8755948a837162` | Added internal `body_utf8` helper for extracting decompiled body text into targeted sweep JSONL rows. |
| `src/sweep.rs` | `81eac4bab676c6d8d95bd75548cd7dc7a9d948dc45210da125ffe5286de2aab7` | Re-exports `run_targeted_sweep_text` from sweep completion module. |
| `src/x86_core.rs` | `f5bc33b480d2a3375ecf08fcf9810e583adf073c35beff1268cb18339c2dc458` | Dispatches `lift_vex128`, `x86_simd_shuffle::lift_vex`, and `x86_simd_float::lift_vex_float` for VEX 128-bit instructions at IR schema 48. |
| `src/x86_simd.rs` | `e6e8c33fa47c0f662acc999081ff57313313b10ff171d1c972f98ce7dcab5801` | Added `lift_vex128` (VEX.128 XMM moves, 3-operand packed logic, scalar zero-extend/move forms; rounds 1-3) plus unit tests; YMM/misaligned-width and unmodeled forms return `None` (stay `__opaque`). |
| `src/x86_simd_float.rs` | `e78c419b2ce748eb8029fea01f62e1babcdde6682f6430a5ef740cc37cd37ff0` | New module (`lift_vex_float`): VEX 128-bit scalar/packed float arithmetic (`vadd*`, `vsub*`, `vmul*`, `vdiv*`, `vmin*`, `vmax*`, `vsqrt*`, `vrcp*`, `vrsqrt*`), compares (`vcmp*`, `vcomiss/sd`, `vucomiss/sd`), conversions (`vcvt*`, incl. GPR targets), and FMA3 `vfmadd`/`vfmsub`/`vfnmadd`/`vfnmsub` (132/213/231). |
| `src/x86_simd_shuffle.rs` | `5a73214867dcb8977775982ed41be3cedaed1e360047935a1a8899f3aed704e5` | Added/extended `lift_vex` for VEX integer/lane/shuffle ops (blends, `VPSHUFB`, `VPALIGNR`, `VPERMIL*`, variable/immediate shifts, packs, `VPMOVSX/ZX*`, compares, sign/abs, `VPHADD*`, `VPADD*`/`VPSUB*`/`VPMULL*`, `VZEROUPPER` no-op) using existing IR `Value`/`Effect::Write` forms; compact ASTs stay under the 256-node lowering budget. |
| `tests/navigation.rs` | `fc82b63f803f6b9f7c833949e8d418b61486a16d5895065870d49131e3d1a28b` | Updated VEX conversion/navigation integration test expectations for VEX profile selection. |

All other files in `src/`, `tests/`, `Cargo.toml`, `Cargo.lock`, and `build.rs` are unchanged from the base snapshot (apart from CRLF-to-LF normalization).

## 3. `subset-sweep` usage (fork-specific)

```text
zword subset-sweep <binary_id_or_path> <sweep_id> --addresses-file <vas.json> --out <out.jsonl> \
  [--store <store_dir>] [--workers N (default 16)] [--opaque-sources-only]
```

- `<vas.json>` is a JSON array of integer virtual addresses (VAs).
- Drives Zword's sweep worker pipeline over just that explicit VA list and appends JSONL pseudocode rows to `--out`; already-succeeded VAs in `--out` are skipped on resume.
- Always pass an explicit `--store <dir>` in an owner-only directory outside repositories and cloud-synced folders (default is `.zword` in the current directory).

## 4. Verification performed on this exact fork source

- `cargo +1.98.1 test --lib --locked --offline` (clean non-AppData temp env): **2,545 passed, 0 failed, 27 ignored**.
- `cargo +1.98.1 test --test navigation --locked --offline`: **9 passed, 0 failed**.
- Round-4 targeted VEX CLI verification (isolated stores, synthetic inputs / non-published corpora): **176/176** register/GPR/flag/return VEX forms and **81/81** valid VEX memory-source forms produced `complete` status with `unknown_count = 0`. Seven memory-source immediate shift mnemonics turned out to be EVEX (`62 ...`) encodings rather than VEX and correctly remain opaque.

## 5. Deliberately unmodeled / limitations (remains `__opaque` or rejected)

- YMM/ZMM (256/512-bit) and AVX-512 / EVEX encodings are rejected by the VEX lifters because Zword IR roots here track the low 128 bits of XMM registers.
- FMA4 four-operand forms, `VTESTPS/PD`, saturating min/max/pairwise families (`VPMINS*`, `VPADDS*`, `VPAVGB/W`, `VPMADD*`, `VHADDPS/PD`, etc.), string compares (`VPCMPESTRI/M`, `VPCMPISTRI/M`), and `VPCLMULQDQ` are not modeled by these passes.
- Non-VEX niche instructions (AES/VAES, `PCLMULQDQ`, `ADCX`/`ADOX`, `CMPXCHG16B` etc.) are unchanged from upstream base.
- Semantic caveats: `vrcp*`/`vrsqrt*` evaluate as exact IEEE reciprocal / reciprocal square root in the machine evaluator rather than hardware ~12-bit approximations. `X86FloatVector` pseudocode renders as `__x86_float_vector_...(...).xmm0` intrinsic-style expressions; packed vector returns in XMM0 render as `uint128_t` (`/*xmm0*/`). All large-corpus pseudocode rows remain `status = "partial"` (C-like reading pseudocode, not verified recompilable source).
