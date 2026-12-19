# Sub-REx64

**One native Rust, agent-facing RE & multi-agent orchestration harness.**

Built on top of the verified Python-free `sub-nano-rust` foundation (`7634764`) by fusing:
- **PE engine bridge** (`rust/src/pe_engine.rs`) — typed wrapper over received `zword` (`rewrite/x64-pe` @ `5655908`, untouched source)
- **Native SubNano gate & selector** (`rust/src/pe_gate.rs`, `rust/src/pe_bench.rs`) — evidence-driven Rust/C++ auto-selection (`original`/`rust`/`cpp`), `selection_table.inc`, and live 4-way Windows Job Object benchmark runner (zero `unsafe` Rust)
- **Separate PE MCP namespace & CLI** (`rust/src/pe_tools.rs`, `serve-pe`, `pe`) — 8 `pe_*` tools preserving Nanolize's 51-tool contract & digest (`86d44433067e9d6d315844ef14e35788f0ea18c60383eb4071199ad978db88c4`)
- **SubBerry orchestration kernel** (`rust/src/subberry.rs`) — 5 primitives (sessions, threads, calls, ports, immutable history), 9-step pre-exec gate, `Outcome::Unknown` crash receipts, 34-entry pattern router, and host-calibrated concurrency lanes
- **Single viewer + A2UI `v0.9.1` generative UI** (`rust/src/a2ui.rs`, `rust/src/harness.rs`) — built-in live basics (roles/counts, stages, PC stats, budgets/lanes) + schema-validated dynamic panels for Zword, PE gate, AutoFA cards, and config forms
- **AutoFA failure learning loop** (`rust/src/autofa.rs`) — preflight shortcut screen, 8 deterministic detectors, model/harness/env/grader taxonomy, trajectory efficiency diff, and SHA-256 deduplicated failure-card bank
- **Option A Nanolize extensions** (`rust/src/prompts_ext.rs`, `rust/src/runtime_ext.rs`, `rust/src/scope_ext.rs`) — 471 prompts / 9 real roles (`show`/`find`/`check`/`role`), cross-process lock, budgeted retry/repair loop (never blind-retries `Unknown`), Git worktree/checkpoint helpers, and native multi-language codegraph (`codegraph build`/`check`)

## Verified state

- **Tests:** `168` lib + `17` bin = **`185/185` passing** (`cargo test --release --manifest-path rust/Cargo.toml`), zero new crates, zero `unsafe` in new modules
- **Nanolize contract:** `51` operations, exact digest `86d44433067e9d6d315844ef14e35788f0ea18c60383eb4071199ad978db88c4`
- **Frozen checks (via `candidate/rust` @ `496ccb9`):** **10/10 passed**, budget met (`1,493,500` vs `9,516,565` baseline, target `4,758,282`). Note: overall status reported `unverified` solely due to `environment_changed` (`PATH` updated from `tbrze` to `G4mer`).
- **Live 4-way PE benchmark (Windows x64, pinned single core):** all 4 builds **6/6 functions, 33/33 vectors PASS**; selection `original: 0, rust: 2, cpp: 4`; Ultra `0.0904 s` vs Original `0.6066 s` (**6.7x faster**), `3.45 MiB` vs `5.13 MiB`, `774,656 B` vs `39,587,840 B` (**51x smaller**)
- **SubBerry lane benchmark (i9-14900KF, 32 logical threads):** `1,000` waiting sessions admitted & serialized in **`2.75 ms`**, `421 B/session`, `backpressure_verified: true`
- **Zero JS/Python runtime at execution.**

## Build & quick start

```powershell
cargo build --release --manifest-path rust/Cargo.toml
$bin = ".\rust\target\release\sub-nano-rust.exe"

& $bin identity --json
& $bin serve-pe
& $bin pe fixture-check
& $bin pe-bench run --work .\bench-out --warmups 1 --trials 3
& $bin harness questions
& $bin harness bench-lanes --sessions 1000
& $bin harness dashboard --out .\dashboard.html --title "Sub-REx64"
& $bin prompts check --json
& $bin codegraph build .\rust\src --out .\codegraph.json
```

Origin: anchored from `sub-nano-rust` commit `8df5073` (28/51 Nanolize MCP tools wired + 8 separate `pe_*` tools). License: Apache-2.0.
