# Changelog

All notable changes to **Sub-REx64** are documented in this file.

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Sub-REx64 releases use annotated git tags (`vX.Y.Z`); note that the earlier `v0.1.0` tag was a lightweight tag pointing at commit `a5fc62466296f4fe4e6ff007550b3582c1c50bc1`.

## [0.2.0] - 2026-12-30

Second public release of Sub-REx64, published as an annotated tag with reproducible lockfiles, bundled VEX-enhanced Zword fork binaries and matching fork source, third-party license notices, and hermetic tests.

### Added

- **Bundled Zword VEX fork binaries** in `Sub-REx64-v0.2.0-windows-x64.zip` under `zword/` (`zword.exe` and `zword-mcp.exe`), plus matching fork source archive `Sub-REx64-Zword-fork-v0.2.0-source.zip`.
  - Based on upstream [`sai2fast/zword`](https://github.com/sai2fast/zword) snapshot `4d673c9e62317a427e9fc52c3e2df7061a020b94` (`0.1.0` preview; package version and base stamp unchanged — identify builds by SHA-256). Upstream Zword `v0.2.7` is newer; fork provenance and differences are documented in `FORK-NOTICES.md` / `docs/ZWORD-FORK-NOTICES.md`.
  - VEX.128 moves/logic (`lift_vex128`), integer/lane/shuffle VEX lifts, and VEX scalar/packed float, conversion, comparison, and FMA3 lifters (`X86FloatVectorOp` / `Effect::X86FloatVector` in IR schema 48), with profile selection via `graph_has_x86_vex_ir48`.
  - Fork `subset-sweep` CLI command for decompiling an explicit JSON VA list through Zword's sweep worker pipeline into resumable JSONL.
  - Measured fork tests (2026-12-30): **2,545 lib tests passed, 0 failed (27 ignored)** and **9 navigation tests passed, 0 failed**.
- **Bundled Zword auto-discovery** next to the running executables (`<exe_dir>/zword.exe` and `<exe_dir>/zword/zword.exe`) in both the GUI (`binary_router::find_zword_exe`) and backend (`pe_engine::ZwordConfig::resolve`) after `ZWORD_BIN` and before `PATH`, so unzipped archives work from any working directory.
- **Path-remapped official release binaries:** all four release `.exe` binaries are built with `RUSTFLAGS` `--remap-path-prefix` mappings of the build user home and checkout/build directories so Rust `file!()` panic-location strings do not embed the builder's personal username; verified zero occurrences of the builder username inside each shipped binary.
- **Committed `Cargo.lock` for the desktop UI** (`app/sub-rex64-gpui/Cargo.lock`) and `--locked` builds in `build-and-run.ps1` for reproducible dependency resolution (`gpui-kit` pinned to `1.2.0`, `gpui` `0.3.0`). `.gitignore` now exempts `Cargo.lock`.
- **`--help` / `-h` / `help` and `--version` / `-V` flags on `sub-nano-rust`** (`sub-nano-rust 0.2.0`), plus unit test `usage_text_lists_core_subcommands`.
- **`-NoLaunch` switch on `build-and-run.ps1`** for CI/clean-checkout verification without opening a GUI window; script also detects `zword\zword.exe` beside the repo root for local runs.
- **Hermetic test fixtures and synthetic fixture source:**
  - `tests/fixtures/gate-rust-cpp/` — recorded `windows-x64-pe-recompile-and-compare` `result.json` on the synthetic `fixture.c` exports (six local path strings replaced by relative paths; all SHA-256 digests, timings, and pass/fail values unchanged, verified recursively) plus recorded Python `selection.json` and `selection_table.inc` and provenance README.
  - `benchmarks/windows-x64-pe/fixture.c` (byte-identical to upstream Zword's fixture, SHA-256 `64d7445f…`) — bundled into release zips as well.
- **Third-party notices tooling and fallbacks:**
  - `scripts/generate_third_party_notices.py` (adapted from Zword's Apache-2.0 generator, extended with `--manifest-path` and lossless CP1252/UTF-16 transcoding for notices such as `rav1e`'s `PATENTS` patent grant).
  - `scripts/license-fallbacks/` (`fallbacks.json`, `sources.json`, `texts/`, `README.md`) — 28 crates that omit standalone license text files in their `.crate` archives, pinned to upstream `.cargo_vcs_info.json` commits with SHA-256s (plus two entries documented from upstream Cargo `authors` metadata where no license file or copyright header existed upstream).
  - `NOTICE` with NVIDIA Nanolize, Zword, GPUI Kit / GPUI, font (OFL 1.1), and patent attribution; `licenses/theme-fonts-LICENSE.txt` packaged alongside release executables.
- **Verification scripts and docs:**
  - `scripts/smoke_cli.py` (14 checks: `--version`, `--help`, `identity`, live MCP `initialize` + `tools/list` = 51 tools, and all 10 frozen CLI contract cases).
  - `scripts/verify_live_pe_parity.py` (reproducible MSVC `fixture.c` compile → Zword decompile → MSVC recompile → 33-vector `ctypes` parity check).
  - Rewritten `README.md` (architecture, capabilities, evidence-level definitions, installation, configuration, verified CLI examples, formats, measured performance with hardware/method, test commands, limitations, attribution) with new banner and architecture PNG/SVG diagrams and a cleaned publication stats graphic (`SUB-ECIV` kept, original executable filename/branding removed, all numeric values unchanged).
- **Backend and UI version alignment:** both `rust/Cargo.toml` (`sub-nano-rust`) and `app/sub-rex64-gpui/Cargo.toml` set to `version = "0.2.0"`, with `license = "Apache-2.0"`, `description`, and `repository` metadata (`publish = false` retained — releases ship via GitHub, not crates.io).

### Changed

- **Removed LGPL-3.0-only static dependencies from backend:** `rustpython-parser` and `rustpython-ast` now use `default-features = false, features = ["location", "num-bigint"]` instead of default `malachite-bigint`. `malachite*` crates (`LGPL-3.0-only`) are completely absent from `rust/Cargo.lock` and the dependency graph; backend non-dev dependency count is 108 Cargo packages (120 before lock update).
- **Portable Zword defaults:** `pe_bench.rs` and `pe_engine.rs` default `DEFAULT_ZWORD_BIN` is `zword.exe` (resolved via `ZWORD_BIN`, executable-relative locations, then `PATH`) rather than machine-specific `Desktop\RE` paths; the GUI's hardcoded `$USERPROFILE\Desktop\RE\zword\bin\zword.exe` fallback was removed in favor of executable-relative bundled locations.

### Fixed

- **Clean-checkout test failures (`harness` module):** `cli_subcommands_and_error_handling` and `dashboard_html_with_real_gate_cards_and_zword` previously panicked unless machine-specific user home directories outside the repository existed. They now run deterministically against committed fixtures. Result on Windows with MSVC and live Zword smoke enabled: **249 backend tests passed, 0 failed** (`227` lib + `22` bin; previously plain `cargo test` aborted after lib failure and never ran the 22 bin tests — `--no-fail-fast` is now documented).
- **Silent early-return test skips removed:** archive-dependent tests in `pe_gate.rs` (`reproduces_archived_selection_json` — Rust-vs-Python selection parity and `.inc` byte match) and `pe_tools.rs` (`pe_select_and_pe_gate_run_end_to_end`, `pe_job_recipe_roundtrip_and_tamper_detection`, `cli_subcommands_parse_and_execute`) now assert on committed fixtures instead of returning early when an external archive is absent. `live_msvc_fixture_check_smoke` now locates committed/bundled `benchmarks/windows-x64-pe/fixture.c` and genuinely runs MSVC on clean Windows+MSVC machines. `optional_real_zword_smoke_test` now **fails** (rather than returning silently) if `ZWORD_SMOKE_STORE` is set but `zword` or the target DLL is missing.
- **Private identifiers in test strings:** replaced personal user-profile literals in `harness.rs`, `pe_bench.rs`, and `pe_engine.rs` unit tests with synthetic relative or placeholder paths (e.g. `Alice` home paths or relative file names) while preserving the assertions they verify.
- **`build-and-run.ps1` target directory check:** `build-and-run.ps1` previously hardcoded `rust\target` and `app\sub-rex64-gpui\target` paths for its post-build binary existence check, so setting `CARGO_TARGET_DIR` caused a false `UI binary missing` error. It now resolves `CARGO_TARGET_DIR` (including relative paths against repo root) when locating both release binaries.

## [0.1.0] - 2026-12-19

First public release of Sub-REx64 (`v0.1.0`, commit `a5fc62466296f4fe4e6ff007550b3582c1c50bc1`, Windows x64 portable zip `Sub-REx64-v0.1.0-windows-x64.zip`).

- Native Rust rewrite of Nanolize controller semantics (`sub-nano-rust`) and native GPUI desktop app (`sub-rex64-gpui`), with `gpui-kit` from crates.io, relative `zword`/engine lookup, and one-command `build-and-run.ps1`.
- Three-phase Nanolize workflow: non-blocking background map, `Discovered` ≠ `Selected` scope gating, and selected-scope runs (`[Isolated Test Wall]` vs `[Single-Pass]`, `[Leaf-First]`, `[Verify]`, `[Berry Guard]`).
- Built-in `.NET` and single-file bundle router via `ilspycmd`, per-node binary routing, progressive graph paging tested to 150k+ nodes with `1.55`/`0.64` semantic zoom, and worker drawer `W0..W63`.
- Waves 1–3 hardening synced from `sub-nano-rust` (P0 fixes across A2UI, PE/Zword, SubBerry, AutoFA, MCP; live `engine_loop`, interactive `sky_server` and codegraph `scope_check`; live telemetry, AIMD adaptive scaler, worker slots, `400 ms` native PC telemetry, serve-run brick-wall controller, atomic rename race fix, canonical function contract).
- Portable `v0.1.0` release archive: `sub-rex64-gpui.exe`, `sub-nano-rust.exe`, `agents.example.json`, `README.md`, `LICENSE`, `SHA256SUMS.txt` (external Zword expected via `ZWORD_BIN` or `PATH`).

[0.2.0]: https://github.com/sub-north/Sub-REx64/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/sub-north/Sub-REx64/releases/tag/v0.1.0
