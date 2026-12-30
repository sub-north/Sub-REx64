<p align="center">
  <img src="docs/assets/sub-rex64-banner.png" alt="Sub-REx64 — Native reverse engineering and evidence-gated multi-agent orchestration" width="960">
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache 2.0" src="https://img.shields.io/badge/license-Apache%202.0-blue"></a>
  <a href="https://github.com/sub-north/Sub-REx64/releases"><img alt="Release v0.2.0" src="https://img.shields.io/badge/release-v0.2.0-8b5cf6"></a>
  <img alt="Platform: Windows x64" src="https://img.shields.io/badge/platform-Windows%20x64-lightgrey">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-orange">
</p>

# Sub-REx64

**Native Rust reverse-engineering desktop app and evidence-gated multi-agent orchestration controller.**

Sub-REx64 (`v0.2.0`) combines two native Rust binaries with a bundled, VEX-enhanced **Zword** fork:

- **`sub-rex64-gpui.exe`** — native desktop UI built on [`gpui-kit`](https://github.com/longbridge/gpui-kit) (`1.2.0`, GPUI). Indexes selected files or folders into a live hub/function graph, routes PE and `.NET` targets to the right backend, pages large graphs, and runs a 64-slot worker drawer (`W0..W63`) with `400 ms` native PC telemetry (CPU, RAM, disk, NVML GPU/VRAM — zero subprocesses for telemetry).
- **`sub-nano-rust.exe`** — headless controller, MCP server, and verification CLI (`rust/Cargo.toml`, crate `sub-nano-rust 0.2.0`). Drives Nanolize-style scope selection, frozen behavior checks, job/review lifecycles, and brick-wall run control (`serve-run`).
- **`zword/zword.exe`** and **`zword/zword-mcp.exe`** — bundled **modified fork** of [`sai2fast/zword`](https://github.com/sai2fast/zword) (Apache-2.0) adding x86-64 VEX.128 lifting for moves/logic, integer lanes/shuffles, scalar/packed float math, FMA3, compares, and conversions, plus a targeted `subset-sweep` command.

> **Bottom line on evidence:** Sub-REx64 produces function graphs, decompiler pseudocode, rewrites, and check logs. Passing a gate means the rewritten code compiled and passed its frozen behavior checks on tested inputs. It does **not** mean decompiled output is byte-identical to the original program or that full source was recovered.

---

## Contents

- [Architecture](#architecture)
- [Capabilities](#capabilities)
- [What the evidence levels mean](#what-the-evidence-levels-mean)
- [Installation](#installation)
- [Configuration (`agents.json` and Zword discovery)](#configuration-agentsjson-and-zword-discovery)
- [CLI examples](#cli-examples)
- [Supported inputs and formats](#supported-inputs-and-formats)
- [Performance and measured evidence](#performance-and-measured-evidence)
- [Tests and verification](#tests-and-verification)
- [Limitations and non-goals](#limitations-and-non-goals)
- [Third-party software, attribution, and licensing](#third-party-software-attribution-and-licensing)

---

## Architecture

<p align="center">
  <img src="docs/assets/architecture.png" alt="Sub-REx64 architecture and data flow" width="1000">
</p>

Editable vector source: [`docs/assets/architecture.svg`](docs/assets/architecture.svg).

### Components

| Component | Source | Role |
| --- | --- | --- |
| Desktop UI (`sub-rex64-gpui`) | `app/sub-rex64-gpui/src/` | GPUI window, binary router, progressive graph (`GraphIndex`), semantic zoom, worker slots, `400 ms` telemetry thread. |
| Backend library & CLI (`sub-nano-rust`) | `rust/src/lib.rs`, `rust/src/main.rs` | 51-operation Nanolize-compatible operation catalog, job/review state machines, runners, verification, `run_control` orchestration, PE tools, `sky_server` dashboard. |
| Run controller (`serve-run`) | `rust/src/run_control.rs` | Stage machine (`decompile` → `rewrite` → `verify` → `deliver`), target selection, worker slots, AIMD adaptive scaling, retry limits, hold/resume/cancel, `run.json` and `commands.jsonl` persistence. |
| PE engine adapter | `rust/src/pe_engine.rs`, `rust/src/pe_tools.rs`, `rust/src/pe_gate.rs` | Bounded subprocess wrapper around `zword.exe` (`--store`, `--budget-ms`, output size caps), 8 `pe_*` MCP tools, `GateResult` parsing and selection-matrix rendering. |
| Zword fork (bundled in release zip) | Built from modified [`sai2fast/zword`](https://github.com/sai2fast/zword) source (`4d673c9e` base + VEX passes) | Native binary inspection, function discovery, IR lifting, SSA-based C-like pseudocode, MCP tools, and targeted `subset-sweep`. |

### Data flow

1. **Open a file or folder (non-blocking map).** `binary_router` classifies each input (`NativePe`, `DotNetAssembly`, `DotNetSingleFile`, `Unknown`), skips known .NET runtime assemblies when expanding folders, and builds per-binary hub nodes. Nothing executes decompilation or an agent merely because a target is visible (`Discovered` ≠ `Selected`).
2. **Decompile on demand for selected targets.**
   - Native PE → bundled `zword/zword.exe` (`sweep-prepare` / `sweep-page` in the UI; `decompile`/`inspect` in `pe_*` tools), writing into a Zword store (`--store`).
   - .NET assembly or single-file bundle → external `ilspycmd` (with `--bundle-entry` for single-file bundles). `ilspycmd` is **not** bundled.
3. **Freeze before rewriting.** In `serve-run` workflows, selected nodes get freeze checks before a worker is asked to rewrite them.
4. **Run external CLI workers only on queued scope.** `agents.json` defines how prompts are passed (stdin by default, or `{prompt}` / `{prompt_file}`). Workers receive bounded prompts and return candidate Rust code.
5. **Verify and record evidence.** Candidates are compiled and run against frozen checks, JUnit XML comparisons, or scenario runners (`runners.rs`, `verification.rs`). Artifacts and SHA-256 digests are recorded under the run directory (`--out-dir`).

---

## Capabilities

- **3-Phase Nanolize-style workflow** — map non-blockingly, keep `Discovered` separate from `Selected`, run only on chosen scope (`[Isolated Test Wall]` vs `[Single-Pass]`, `[Leaf-First]`, `[Verify]`, `[Berry Guard]`).
- **Native GPUI desktop** — progressive graph paging (`12` rows at root in the 150k-node test, `100` max per drill-in page), semantic zoom thresholds (`1.55` / `0.64`), hub grouping for multi-binary folders, per-node binary routing, scrollable `W0..W63` worker drawer, model/effort presets persisted in `ui-prefs.json`.
- **Built-in `.NET` and multi-binary router** — detects PE CLR headers and .NET single-file bundles via the 32-byte bundle signature, unpacks via `ilspycmd`, groups C# types by namespace, and extracts sibling call edges from decompiled C#.
- **MCP servers (`stdio`)**
  - `sub-nano-rust serve` — 51-tool Nanolize-compatible operation catalog (`tools/list` verified to return 51 tools).
  - `sub-nano-rust serve-pe` — separate 8-tool `pe_*` registry (`inspect`, decompile, strings, xrefs, evidence, gate selection, job recipes) kept disjoint from the 51-tool digest.
- **Verification primitives** — `baseline` / `verify` frozen checks, `scope-audit` / `scope_check`, JUnit XML parse/compare (`runners.rs`), scenario record/compare, job ledger and review state machines with hold/resume/cancel refusals.
- **Live local run dashboard** — `sub-nano-rust sky` serves local HTML/JS views (run overview, flow, graph, A2UI dock) over loopback HTTP with ETag/`304` support.
- **Bundled VEX.128 Zword fork** — models VEX.128 moves/logic, blends/shuffles/align/shifts, packs and lane widens, scalar/packed float arithmetic and FMA3, float compares and conversions. See [`docs/ZWORD-FORK-NOTICES.md`](docs/ZWORD-FORK-NOTICES.md) for the exact 17 modified/added source files, SHA-256s, and `subset-sweep` flags.

---

## What the evidence levels mean

These five stages are frequently conflated in decompiler marketing. They are different here, and we report them separately:

| Stage | What it means | What Sub-REx64 / bundled Zword provides | What we have measured |
| --- | --- | --- | --- |
| **1. Decoded instructions** | Raw machine-code bytes decoded into mnemonics/operands (e.g. `iced-x86` / architecture decoders). | Decoded instruction listings, addresses, and byte spans; `xrefs` and evidence records reference original byte spans. | **20.40M instructions decoded** in the recorded 120 MB corpus run (94.5 MB scanned, 83.3 MB decoded). Decoding an instruction does **not** prove it is lifted into IR. |
| **2. Discovered functions** | Candidate function entry points found by headers (`.pdata` / symbols / entry points), call targets, and discovery heuristics. | Discovered candidate functions with addresses, names where available, and call/caller edges. | **417,258** discovered/exported candidates in the recorded 120 MB corpus sweep (`100%` of candidates exported to chunks/SQLite). Different discovery heuristics yield different totals on the same binary. |
| **3. Lifted IR** | Machine instructions lifted into an intermediate representation (`IR` / SSA form) with explicit semantics. | Zword IR documents and SSA lowering; VEX schema-48 profiles lift modeled VEX.128 ops; unmodeled instructions stay explicit opaque markers. | Targeted Round-4 CLI checks: **176/176** register/flag/return VEX forms and **81/81** valid VEX memory forms lifted to `complete` IR/SSA with `unknown_count = 0`. EVEX and YMM are intentionally not lifted by the VEX pass. |
| **4. Generated pseudocode** | Human-readable C-like text rendered from HIR/SSA with inferred types and intrinsics. | C-like pseudocode text and `function` / `decompile` JSON responses. Unmodeled ops appear as `__opaque(...)` or explicit opaque markers. | In the large recorded corpus, **all 417,258 rows still have `status = "partial"`**. Upgrades reduced `__opaque` counts (`3,542,904 → 1,374,267`, `-61.2%`) — **pseudocode for reading, not complete source**. |
| **5. Verified recompilation & behavioural parity** | Recompiling emitted code with a real compiler and checking outputs on concrete inputs (and, where claimed, comparing to an original build). | `pe_gate.rs` selection from `GateResult` evidence, `run_msvc_fixture_check`, worker check execution (`rustc`/Cargo/JUnit/scenario checks), and `scripts/verify_live_pe_parity.py`. | On the **6 synthetic MSVC fixture exports**: **6/6** decompiled with `0` `__opaque`, **6/6** recompiled with MSVC, **33/33** vectors match spec on both original and recompiled DLLs, **33/33** original-vs-recompiled outputs match. Not claimed on full binaries. |

Additional parity context: `sub-nano-rust` was developed as a Rust rewrite of [NVIDIA Nanolize](https://github.com/NVlabs/nanolize). Full Python-vs-Rust `nanolize scope-verify` parity (**10/10 frozen checks passed**) was recorded earlier on `sub-north/sub-nano-rust` branch `candidate/rust` at commit `3c3af890a46aba6fd9f3e1ae034be6e7a4974204` against baseline `89e9547ffbbb4b1ab56df8299003492e`. The Python runtime is removed from this repository; in this release we verify that the 10 contract CLI cases run on the Rust binary and emit valid JSON (plus 249 backend unit tests), **not** a fresh Python differential comparison.

---

## Installation

Supported release target: **Windows 10/11 x64 (MSVC)**. Non-Windows builds from source are not verified for this release (MSVC gate tools, Win32 telemetry, and GPUI packaging are Windows-focused).

### Option A — Download the release archive (no Rust toolchain required)

1. Download from the [GitHub Releases](https://github.com/sub-north/Sub-REx64/releases) page:
   - `Sub-REx64-v0.2.0-windows-x64.zip` (app + controller + bundled Zword fork + licenses/notices)
   - `SHA256SUMS.txt` (SHA-256 of the release zips)
2. Verify the zip checksum (PowerShell):
   ```powershell
   Get-FileHash -Algorithm SHA256 .\Sub-REx64-v0.2.0-windows-x64.zip
   # Compare the Hash value against Sub-REx64-v0.2.0-windows-x64.zip in SHA256SUMS.txt:
   Select-String -Path .\SHA256SUMS.txt -Pattern 'Sub-REx64-v0.2.0-windows-x64.zip'
   ```
   Once unzipped, you can also verify every member file inside the folder (using Git Bash or MSYS `sha256sum`):
   ```bash
   sha256sum -c SHA256SUMS.txt
   ```
3. Extract anywhere (e.g. `C:\Tools\Sub-REx64\`). Layout:
   ```text
   sub-rex64-gpui.exe                          Native GPUI desktop app
   sub-nano-rust.exe                           Headless controller / CLI / MCP server
   agents.example.json                         Worker configuration template
   README.md, LICENSE, NOTICE                  Project docs and Apache-2.0 license/attribution
   THIRD-PARTY-NOTICES-sub-nano-rust.txt       Locked backend dependency notices
   THIRD-PARTY-NOTICES-sub-rex64-gpui.txt      Locked desktop UI dependency notices (incl. fonts & AV1 patent notice)
   licenses/theme-fonts-LICENSE.txt           OFL 1.1 licenses for fonts embedded in the HTML dashboard assets
   benchmarks/windows-x64-pe/fixture.c         Synthetic fixture source for `pe fixture-check`
   SHA256SUMS.txt                              Hashes of all files above (except itself)
   zword/
     zword.exe, zword-mcp.exe                  Bundled Zword VEX fork binaries
     LICENSE, README.md, CHANGELOG.md         Upstream Zword license and docs
     FORK-NOTICES.md                          Exact fork modifications, file SHA-256s, binary SHA-256s, limits
     THIRD-PARTY-NOTICES.txt                  Zword locked dependency + Rust stdlib notices
   ```
4. Create your worker config (only needed for agent-driven runs):
   ```powershell
   Copy-Item agents.example.json agents.json
   notepad agents.json   # adjust commands/models to match the CLI agents you have installed
   ```
5. Run either binary:
   - Double-click **`sub-rex64-gpui.exe`** for the desktop UI. It finds `zword/zword.exe` beside itself automatically (see Zword resolution order below).
   - Use **`sub-nano-rust.exe`** from PowerShell for CLI or MCP (`stdio`).

### Option B — Build from source

Prerequisites:
- **Rustup** with the following toolchains (installed automatically by `build-and-run.ps1` if missing):
  - `stable` for the backend (tested with `rustc 1.101.0 (4fe83d837 2026-12-22)`).
  - `nightly-2026-10-08` for the GPUI UI (`gpui-kit 1.2.0`; tested with `rustc 1.101.0-nightly (1d81eb4ad 2026-10-07)`).
  - `rust-docs` component if you want to regenerate `THIRD-PARTY-NOTICES-*.txt` (`rustup component add rust-docs` and `rustup component add --toolchain nightly-2026-10-08 rust-docs`).
- **Visual C++ build tools** (MSVC linker `link.exe` and `vcvars64.bat` via Visual Studio Build Tools / Community) — required to link Rust MSVC binaries and to run the MSVC fixture/recompile gates.

#### One-command build (and optional launch)

```powershell
git clone https://github.com/sub-north/Sub-REx64.git
cd Sub-REx64

# Build both release binaries and launch the desktop app:
.\build-and-run.ps1

# Build only (CI / QA — does not open a GUI window):
.\build-and-run.ps1 -NoLaunch
```

`build-and-run.ps1`:
- Checks/installs `nightly-2026-10-08` if missing (via `rustup toolchain install`).
- Creates `agents.json` from `agents.example.json` if absent.
- Builds with `--release --locked` using both committed `Cargo.lock` files, honoring `CARGO_TARGET_DIR` if you set one (defaulting to each crate's `target/` directory).
- Prints Zword and `ilspycmd` availability notes and (unless `-NoLaunch`) starts `sub-rex64-gpui.exe`.

#### Manual Cargo builds

```powershell
# Backend controller (stable)
cargo build --release --locked --manifest-path rust/Cargo.toml

# Desktop UI (pinned nightly)
cargo +nightly-2026-10-08 build --release --locked --manifest-path app/sub-rex64-gpui/Cargo.toml
```

Output binaries:
- `rust/target/release/sub-nano-rust.exe`
- `app/sub-rex64-gpui/target/release/sub-rex64-gpui.exe`

> **Zword in source builds:** source builds do **not** vendor or compile Zword automatically. Either extract `zword/` from the release zip next to your binaries, set `ZWORD_BIN` to any `zword.exe` (upstream or fork), add `zword.exe` to `PATH`, or build the matching fork source yourself (source archive `Sub-REx64-Zword-fork-v0.2.0-source.zip` on the `v0.2.0` release page, Rust toolchain `1.98.1`).

### Optional external dependencies

| Tool | Needed for | How to provide it |
| --- | --- | --- |
| `ilspycmd` | `.NET` assembly decompilation and single-file bundle unpacking | `dotnet tool install -g ilspycmd` (requires .NET SDK) |
| MSVC (`vcvars64.bat`, `cl.exe`) | Windows x64 recompile-and-compare gates, `pe fixture-check`, `live_msvc_fixture_check_smoke` unit test | Visual Studio Build Tools / Community with Desktop C++ workload (located automatically via `vswhere.exe`) |
| CLI agents (`codex`, `claude`, `agy`, `ollama`) | Agent rewrite / fix / freeze-suggestion workers | Install and authenticate whichever CLIs you want in `agents.json`. **Ollama is never auto-started.** None are bundled. |

---

## Configuration (`agents.json` and Zword discovery)

### Worker configuration (`agents.json`)

`agents.example.json` defines four example worker entries (`codex`, `agy`, `claude`, `ollama`). Each entry has:
- `id` / `label`
- `command`: argument vector to spawn; prompts go to **stdin** unless an argument contains `{prompt}` or `{prompt_file}`.
- `model_args`, `effort_args`: inserted only when you explicitly pick a model or effort.
- `models`, `effort_levels`: selectable presets shown in the UI.

The built-in example model names are presets in a template — **edit `models` and `command` to match your installed CLI versions**; nothing is executed until you explicitly queue work on selected targets.

### Zword executable resolution order

**Desktop UI (`binary_router::find_zword_exe`):**
1. `ZWORD_BIN` environment variable (used only if it points to an existing file).
2. `<directory of sub-rex64-gpui.exe>/zword.exe` and then `<exe_dir>/zword/zword.exe` (matches the release zip layout — works regardless of current working directory).
3. `zword.exe` on `PATH`.

**Backend (`pe_engine::ZwordConfig::resolve`):**
1. Explicit path passed in code / `--zword` where supported (`serve-run` supports `--zword <exe>`).
2. `ZWORD_BIN` environment variable.
3. `<directory of running binary>/zword.exe` and then `<exe_dir>/zword/zword.exe`.
4. `zword.exe` in the current working directory if present, then `zword.exe` on `PATH`.

If you pass `--zword <path>` to `serve-run`, it overrides binary lookup for that run.

### Zword store locations (data written to disk)

- Zword caches analysis in a **store** (`--store <dir>`). Always prefer passing an explicit `--store` inside an **owner-only** folder you control (outside source repositories).
- The desktop UI's native sweep path (`default_zword_store`) and `serve-run`'s default (when `~/.zword` exists) use **`%USERPROFILE%\.zword`** (or `$HOME/.zword`).
- Zword enforces Windows directory ACL checks to stop other principals from replacing store files. If Zword refuses a path with `Windows path grants replacement rights to another principal`, choose an owner-only directory outside permissive shared temp/Desktop paths.

---

## CLI examples

Every command shape below is implemented in `main.rs`, `pe_tools.rs`, or `run_control.rs`, and the ones using placeholder `<paths>` have been smoke-tested on the synthetic MSVC `fixture_original.dll` and fixture JSON.

### Backend metadata and repository inspection

```powershell
.\sub-nano-rust.exe --version
# -> sub-nano-rust 0.2.0

.\sub-nano-rust.exe --help

# Operation catalog identity (51 operations, contract digest)
.\sub-nano-rust.exe identity --json

# Inspect a source repository or folder (JSON report on stdout; scope/limit options)
.\sub-nano-rust.exe inspect examples/capability_project --scope . --limit 5 --json

# Discover files, tests, and entrypoint groups in a folder
.\sub-nano-rust.exe discover examples/capability_project --json

# Harness subcommands have their own built-in help:
.\sub-nano-rust.exe harness --help
```

### Native PE analysis via Zword (`pe` CLI)

Substitute your own PE path and an owner-only store directory for `<dll>` and `<store>`:

```powershell
$ZW = ".\zword\zword.exe"          # optional: set ZWORD_BIN if zword is not auto-discovered
$env:ZWORD_BIN = (Resolve-Path $ZW).Path

# Inspect PE metadata (kind, architecture, entry, image size, target SHA-256)
.\sub-nano-rust.exe pe inspect "C:\path\to\target.dll" --store "C:\zword-stores\demo"

# Decompile one exported or named function (or omit name with --limit N to decompile a bounded batch)
.\sub-nano-rust.exe pe decompile "C:\path\to\target.dll" ExportedFunc --store "C:\zword-stores\demo"
.\sub-nano-rust.exe pe decompile "C:\path\to\target.dll" --limit 10 --store "C:\zword-stores\demo"

# Strings, cross-references, and evidence records
.\sub-nano-rust.exe pe strings "C:\path\to\target.dll" --query Create --limit 10 --store "C:\zword-stores\demo"
.\sub-nano-rust.exe pe xrefs "C:\path\to\target.dll" ExportedFunc --store "C:\zword-stores\demo"
.\sub-nano-rust.exe pe evidence "C:\path\to\target.dll" ExportedFunc --store "C:\zword-stores\demo"

# Selection matrix from a recorded gate result (JSON output or .inc header with --inc)
.\sub-nano-rust.exe pe select "tests\fixtures\gate-rust-cpp\result.json"     # source checkout

# Persist selection artifacts (selection.json, selection_table.inc, gate-summary.json)
.\sub-nano-rust.exe pe gate "tests\fixtures\gate-rust-cpp\result.json" --out "C:\zword-out\gate"

# Compile the synthetic fixture.c with MSVC and run the 6-export driver check on the original DLL
# (works from the release zip too because fixture.c is bundled at benchmarks/windows-x64-pe/fixture.c)
.\sub-nano-rust.exe pe fixture-check --out "C:\zword-out\fixture-check"
```

### Run controller (`serve-run`)

Headless multi-target orchestration over a binary (`--graph graph.json` or `--targets a,b` required unless resuming an existing `--out-dir`):

```powershell
# Show exact flags:
.\sub-nano-rust.exe serve-run --help

# Concrete example (verified on the synthetic fixture built by `pe fixture-check`):
# decompile zAdd and exit when queue is idle (no rewrite workers launched):
.\sub-nano-rust.exe serve-run `
  --out-dir "C:\runs\sample-1" `
  --binary "C:\path\to\fixture_original.dll" `
  --targets "zAdd" `
  --queue decompile `
  --workers 1 `
  --store "C:\zword-stores\sample-1" `
  --zword ".\zword\zword.exe" `
  --exit-when-idle
```

Queue actions are `decompile`, `rewrite`, `verify`, `deliver`, or `all`. With `--queue rewrite` or `--queue all`, `--agents agents.json` and `--agent <id>` select which configured CLI workers may be spawned.

### MCP over stdio

Configure your MCP client to launch a stdio server:

```json
{
  "mcpServers": {
    "sub-rex64": {
      "command": "C:\\Tools\\Sub-REx64\\sub-nano-rust.exe",
      "args": ["serve"]
    },
    "sub-rex64-pe": {
      "command": "C:\\Tools\\Sub-REx64\\sub-nano-rust.exe",
      "args": ["serve-pe"],
      "env": { "ZWORD_BIN": "C:\\Tools\\Sub-REx64\\zword\\zword.exe" }
    }
  }
}
```

### Bundled Zword CLI directly

`zword.exe` is a standalone engine and works independently of Sub-REx64:

```powershell
.\zword\zword.exe --version
# -> zword 0.1.0 (commit 4d673c9e6231, x86_64-pc-windows-msvc)   [fork base stamp — see FORK-NOTICES.md]

# Inspect a PE file and decompile a function to text
.\zword\zword.exe inspect "C:\path\to\target.dll" --pe-detail --store "C:\zword-stores\direct"
.\zword\zword.exe decompile "C:\path\to\target.dll" ExportedFunc --text --no-pdb --budget-ms 600000 --store "C:\zword-stores\direct"

# Fork-only targeted sweep over an explicit JSON array of integer VAs (appends resumable JSONL):
.\zword\zword.exe subset-sweep "C:\path\to\target.dll" demo-sweep --addresses-file ".\vas.json" --out ".\rows.jsonl" --store "C:\zword-stores\direct" --workers 4
```

`zword-mcp.exe` is also included under `zword/` for users who want Zword's own MCP server; consult `zword/README.md` and `zword/SECURITY.md` for its `--import-root` and security flags before exposing it to agents.

---

## Supported inputs and formats

### Sub-REx64 desktop router (`binary_router.rs`)

| Input class | Detection | Routing and behavior |
| --- | --- | --- |
| **Native Windows PE** (`PE32`, `PE32+`) | `MZ`/`PE\0\0` headers and optional header magic without CLR directory | Routed to `zword.exe` (x86-64 PE is the primary tested target; `.exe`, `.dll`, `.sys` etc.). |
| **.NET managed PE assembly** | PE CLR header (`DataDirectory[14]`, COM descriptor directory non-zero) | Unpacked/decompiled via external `ilspycmd`; grouped by C# namespace with sibling type call edges. |
| **.NET single-file bundle** | Native PE with 32-byte .NET single-file bundle placeholder signature | `ilspycmd` single-file listing, filters out runtime/framework/resource assemblies, unpacks named managed entries via `--bundle-entry`. |
| **Folders** | Directory expansion (`expand_binary_inputs`) | Expands candidate binaries while skipping known .NET/Windows runtime DLLs (`System.*`, runtime `Microsoft.*` assemblies, `Presentation*`, `vcruntime*`, `ucrtbase.dll`, etc.); keeps each binary's own `binary_path`. |
| **Source repositories** | Filesystem snapshot / scope walkers | Python (`rustpython-parser` with `num-bigint`), JavaScript/TypeScript (`tree-sitter-javascript`/`tree-sitter-typescript`), scope audits, token counting (`tiktoken-rs`), plans, and frozen checks. |

### Bundled Zword fork engine (called directly or via `--store` CLI)

Zword itself supports a wider input surface than Sub-REx64's GUI router. From upstream Zword's documented capability table (`sai2fast/zword` base snapshot, preserved in `zword/README.md`):

- **Executables/libraries:** ELF and `.so`, PE/PE32+ (`.exe`, `.dll`, `.sys`, `.efi`), Mach-O (thin, universal, fileset).
- **Instruction sets:** x86-64, i386, AArch64 (incl. arm64e), ARM32/Thumb, RISC-V, PowerPC, MIPS32/64, R5900, Cell PPU/SPU (support varies per architecture lifter maturity).
- **Managed/bytecode/containers (via Zword CLI, not Sub-REx64's GUI router):** .NET CIL, DEX, Java class/JAR/JMOD, WebAssembly, ZIP/APK/IPA, static archives, and various Apple/firmware formats documented upstream.

Note: our VEX extensions specifically target **x86-64 PE**; non-x86-64 decompilation is unchanged from upstream base snapshot `4d673c9e`.

---

## Performance and measured evidence

### 1. Recorded large-corpus decompilation + VEX upgrade passes (`SUB-ECIV` sweep)

<p align="center">
  <img src="docs/assets/sub-eciv-decomp-stats.png" alt="SUB-ECIV recorded large-corpus sweep statistics and VEX opaque reduction" width="1000">
</p>

**Caption / provenance:** Recorded local sweep (2026-12-25) and three post-sweep VEX upgrade passes (2026-12-27) of the Zword fork on a **120 MB (120,181,760-byte) stripped x64 PE binary**. Publication copy edited from the original vector chart solely to replace the original proprietary executable filename/branding line with `120 MB stripped x64 PE` and a Zword upstream credit; **every numeric measurement is unchanged** from the recorded source chart (verified by token comparison). Original source chart SHA-256: `b0faa98d285ce4ece92db63b1bec6f473e57cfb1fe6438bd1de7a14c61364a7f`. Editable publication vector copy: [`docs/assets/sub-eciv-decomp-stats.svg`](docs/assets/sub-eciv-decomp-stats.svg).

**Environment and method (as recorded in the sweep logs):**
- CPU: Intel Core i9-14900KF; RAM: 32 GB DDR5; OS: Windows x64.
- Parallelism: **12** Zword sweep workers configured; profile `0.1.0+image-sweep-v124` with `8,192`–`16,384` instruction limits per function (original sweep profile).
- Timing method: **active compute time** sums leg runtimes and **excludes PC sleep/pause** between runs (`wall clock` span including sleep was `9h 51m`).

| Measurement | Recorded value |
| --- | ---: |
| Discovered/exported function candidates | **417,258** (`100%` of candidates; 1,044 `.c` chunks) |
| Instructions decoded | **20.40M** (94.5 MB `.text` scanned, 83.3 MB decoded) |
| Active compute time (sweep only, excl. sleep) | **2h 02m 47s** (Leg 1 `1h 27m 32s` for 286,400 funcs; Leg 2 `35m 15s` for 130,858 funcs) |
| Average active throughput (12 workers) | **~56.6 functions/sec** (~3,397/min) |
| Export & status | **~2.5 min** export to `functions.sqlite` (~1.19 GB), **0 failed on resume** |
| `__opaque` placeholders after 3 upgrade passes | **3,542,904 → 1,374,267 (`-61.2%`)** |
| Functions containing `__opaque` | **114,112 → 69,753 (`-38.9%`, 44,359 fewer)** |
| Independently reviewed VAs (non-author reviewer vs disassembly) | **77 / 77 PASS** |
| Rust lib tests at the Dec 27 pass | **2,530 passed, 0 failed (27 ignored)** in both parallel and serial runs |

**Caveats printed on the chart itself (kept verbatim and emphasized here):**
- **All 417,258 functions remain `status = 'partial'` pseudocode** (not complete, rebuildable source).
- **285 oversized candidates** were skipped by the batch (`code: null` > 64 KB bodies) and were **not verified**.
- The Set L strict cohort gate is recorded as **`FAIL`** on 2 switch-arm-duplication rows; both rows were **excluded** from promotion (`286` `__opaque`-increased rows excluded overall; only 2 inspected in detail, cause checked on those 2).
- The `2,530 / 0` test count on the chart is the **2026-12-27** pass count. The **2026-12-30** Round-4 code bundled in `v0.2.0` includes additional VEX float/FMA and lane lifts and passes **2,545 lib tests + 9 navigation tests** (next section). **Corpus-wide `__opaque` totals were not re-measured for the Round-4 build** — do not extrapolate `1,374,267` lower from the Round-4 targeted checks.

### 2. Bundled Zword fork verification (measured 2026-12-30, this release)

Built with `cargo +1.98.1 build --release --locked --offline --bin zword --bin zword-mcp` (`rustc 1.98.1 (48a229cea 2026-09-01)`, target `x86_64-pc-windows-msvc`) with official-release `RUSTFLAGS` path remapping (`--remap-path-prefix` of user home to `/rust-home` and build dir to `/build/...`, so builder usernames do not appear in embedded panic-location strings; verified zero occurrences of the builder username in all four shipped executables). `sub-nano-rust.exe` and `sub-rex64-gpui.exe` were likewise built with those `RUSTFLAGS` plus `CFLAGS=-DNDEBUG` (which compiles out MSVC C `assert()` `_wassert` wide `__FILE__` strings in C dependencies):
- `zword.exe` SHA-256: `34914fdec345c70d788421fe7b5a510d8bee57309e35b2f99f1a6832cc668c02`
- `zword-mcp.exe` SHA-256: `c4e2c049ba5dd586c0b4e0ea9c032198e630c8c70820345e1e102e34b33877ca`
- **Lib tests:** `2,545 passed; 0 failed; 27 ignored` (`--test-threads=8`, clean non-AppData `TMP`/`TEMP`/`LOCALAPPDATA` directories so Windows path-trust checks pass). The 27 ignored tests are Zword's measurement-only tests.
- **Navigation integration suite:** `9 passed; 0 failed`.
- **Round-4 targeted VEX forms (CLI end-to-end):** `176/176` register/memory/GPR/flag/return forms and `81/81` valid VEX memory forms complete with `unknown_count = 0` (7 additional shift mnemonics emitted as EVEX `62 ...` by clang 23 were verified to be EVEX-only encodings and remain intentionally opaque).

### 3. Live MSVC recompile-and-compare + behavioural parity on the bundled fork (measured 2026-12-30)

Reproduce this exact check with the committed script (requires MSVC `vcvars64.bat` on Windows x64):

```powershell
# Run from a source checkout; pass an isolated work directory (non-AppData recommended on Windows):
python scripts/verify_live_pe_parity.py --zword "C:\Tools\Sub-REx64\zword\zword.exe" --work-dir "C:\sre-qa\parity"
```

**Method:**
1. Compile `benchmarks/windows-x64-pe/fixture.c` (SHA-256 `64d7445fe49e1a76f471b5934777979ec6f3ded63ec1261b4a4fc29b72992350`) with MSVC `cl /nologo /LD /O2` into `fixture_original.dll`.
2. For each of its 6 exports (`zAdd`, `zMix`, `zSumTo`, `zLoop`, `zSwitch`, `zStore`), invoke `zword decompile <dll> <name> --text --no-pdb --budget-ms 600000 --store <work>/zword-store` sequentially.
3. Prepend `<stdint.h>`, `<stdbool.h>`, `<stddef.h>` and compile Zword's C output with MSVC `cl /nologo /LD /Od ... /link /EXPORT:<name>`.
4. Execute original and recompiled DLLs via `ctypes` on the **33 deterministic vectors** from `pe_gate.rs::fixture_specs()` (expected `u32` return bits; for `zStore`, a 16-element `i32` buffer with null-pointer case and `mem[0]` expectations — full 16-element buffers also compared original-vs-recompiled).

**Measured results (Intel Core i9-14900KF, 32 GB DDR5, Windows build 26300, MSVC `cl` `19.51.36260.0` / toolset `14.51.36260.0`):**

| Metric | Measured |
| --- | ---: |
| Functions decompiled by bundled Zword fork with **zero `__opaque`** | **6 / 6** |
| Functions successfully recompiled by MSVC (`/Od`) | **6 / 6** |
| Vectors matching expected spec — original DLL | **33 / 33** |
| Vectors matching expected spec — recompiled DLL | **33 / 33** |
| Vectors where recompiled DLL output == original DLL output | **33 / 33** |
| Decompile wall time per function (CLI subprocess) | **`0.3374 s`** cold store import; **`0.0488 s` – `0.0639 s`** for the 5 subsequent warm-store calls |
| Total decompile wall time across 6 sequential CLI runs | **`0.6155` s** (excludes MSVC compile/link time) |

This recorded clean-checkout run (2026-12-30) used the exact shipped `zword.exe` SHA-256 above; `fixture_original.dll` was 103,424 bytes with SHA-256 `aada85f3bb0f941353302d51bd75cc36f424ab21185b328e699a2e28a6b3f7a7` (MSVC embeds build timestamp/debug GUIDs in DLLs and file path length affects layout, so DLL hashes vary per compile directory unless reproducible-build flags are supplied). The timings above are the measured wall times of those six recorded invocations, not a statistical median benchmark. Scope of proof: **these 6 small integer/control-flow functions only** — it demonstrates the pipeline and real recompile parity on the fixture, not general recompilation fidelity.

### 4. Desktop UI performance-related verification (functional bounds, not wall-clock SLAs)

- **Progressive graph paging:** unit test `pages_150k_nodes_fast_and_accurately` constructs **150,151** nodes (150 region hubs × 1,000 leaves + 151 hubs) in `GraphIndex` and asserts exact paged results (`12`/page at root, `100`/page drill-in, page-size clamp to `100`, out-of-bounds page clamp). It is a correctness/bounding test, **not** a millisecond benchmark.
- **Semantic zoom:** `semantic_zoom_respects_155_and_064_thresholds` asserts drill-in/out thresholds `1.55` / `0.64`.
- **Telemetry cadence:** native sampler is designed to tick every **`400 ms`** on a background thread (disk free-space queried every ~10 ticks ≈ 4 s), using direct Win32 APIs and dynamically loaded `nvml.dll` with no child processes.
- We do not publish unverified GUI frame-time or memory-footprint numbers.

---

## Tests and verification

All test commands below use `--locked` against committed `Cargo.lock` files for reproducibility.

### 1. Full backend test suite (lib + bin + doc)

```powershell
cargo test --release --locked --manifest-path rust/Cargo.toml --no-fail-fast
```

Result on this release candidate: **`227` lib passed + `22` bin passed + `0` doc failed = `249 passed, 0 failed`** (re-verified from a clean checkout — see the `v0.2.0` release notes for clean-checkout logs and exact counts).

Two tests inside that suite involve external tools:
- `pe_tools::tests::live_msvc_fixture_check_smoke` compiles `benchmarks/windows-x64-pe/fixture.c` with MSVC and runs the 6-export driver. It runs for real (6/6) when `vswhere.exe` finds `vcvars64.bat` on Windows; on non-Windows or systems without MSVC it logs an explicit skip and returns.
- `pe_engine::tests::optional_real_zword_smoke_test` is opt-in (`ZWORD_SMOKE_STORE`). To run it **live** against your Zword binary and a small test DLL (never pass proprietary binaries if you only want local testing, or any PE you are authorized to analyze):
  ```powershell
  $env:ZWORD_BIN = (Resolve-Path ".\zword\zword.exe" -ErrorAction SilentlyContinue).Path
  # Or point ZWORD_BIN at your built Zword binary:
  $env:ZWORD_BIN = "C:\path\to\zword.exe"
  $env:ZWORD_SMOKE_STORE = "C:\sre-qa\zword-smoke-store"
  $env:ZWORD_SMOKE_TARGET = "C:\sre-qa\fixture_original.dll"   # e.g. produced by pe fixture-check --out C:\sre-qa\fixture
  cargo test --release --locked --manifest-path rust/Cargo.toml --lib pe_engine::tests::optional_real_zword_smoke_test -- --exact --nocapture
  ```
  When `ZWORD_SMOKE_STORE` is set, missing `zword` or target DLL **fails** the test rather than skipping silently.

In `v0.2.0`, all previously archive-dependent unit tests (`harness.rs`, `pe_gate.rs` parity, `pe_tools.rs` selection/job/CLI tests) use committed fixtures under `tests/fixtures/gate-rust-cpp/` and do not read machine-specific user home directory paths.

### 2. Desktop UI test suite

```powershell
cargo +nightly-2026-10-08 test --release --locked --manifest-path app/sub-rex64-gpui/Cargo.toml --no-fail-fast
```

Result: **`15 passed, 0 failed`** (binary router, bundled Zword resolution, progressive graph, state).

### 3. CLI + MCP + frozen contract smoke suite

After building the backend release binary:

```powershell
python scripts/smoke_cli.py
# Or with an explicit binary path (e.g. inside an unzipped release archive):
python scripts/smoke_cli.py --binary "C:\Tools\Sub-REx64\sub-nano-rust.exe"
```

Checks 14 items: `--version`, `--help`, `identity --json` (`operation_count == 51`), a live MCP `serve` `initialize` + `tools/list` session asserting **51 tools**, and all **10** `tests/frozen/cli_contract.py` cases exiting `0` with valid JSON. Result: **14/14 passed**.

> `tests/frozen/cli_contract.py` runs the 10 cases against `SUB_NANO_BIN` (or `rust/target/release/sub-nano-rust(.exe)`) and prints canonical JSON. It is the execution harness used by Nanolize's `scope-verify`; standalone invocation verifies execution and valid deterministic output, not a stored baseline diff.

### 4. Live recompile parity script and third-party notices

- **Live recompile parity:** `python scripts/verify_live_pe_parity.py --zword <path\to\zword.exe> --work-dir <isolated-dir>` (method and results in [Performance §3](#3-live-msvc-recompile-and-compare--behavioural-parity-on-the-bundled-fork-measured-2026-12-30)).
- **Regenerate third-party notices** (requires `rust-docs` component on the matching toolchain so Rust stdlib notices are present):
  ```powershell
  # Backend (stable):
  $env:RUSTC = (rustup which rustc --toolchain stable)
  python scripts/generate_third_party_notices.py --manifest-path rust/Cargo.toml --target x86_64-pc-windows-msvc --label sub-nano-rust --output THIRD-PARTY-NOTICES-sub-nano-rust.txt

  # Desktop UI (pinned nightly):
  $env:RUSTC = (rustup which rustc --toolchain nightly-2026-10-08)
  python scripts/generate_third_party_notices.py --manifest-path app/sub-rex64-gpui/Cargo.toml --target x86_64-pc-windows-msvc --label sub-rex64-gpui --output THIRD-PARTY-NOTICES-sub-rex64-gpui.txt
  ```
  The generator fails closed if any non-dev dependency lacks packaged license text and has no reviewed fallback in `scripts/license-fallbacks/` (license texts pinned to `.cargo_vcs_info.json` commits and SHA-256s in `sources.json`).

---

## Limitations and non-goals

1. **Pseudocode is partial.** The bundled Zword fork produces `status = "partial"` pseudocode on large real-world binaries, with `__opaque` placeholders for unmodeled semantics. It is not a matching decompiler and is not byte-exact rebuildable source.
2. **Fork Zword is older than upstream Zword.** Bundled Zword is based on `0.1.0` preview commit `4d673c9e` + VEX passes (`zword --version` prints `0.1.0 (commit 4d673c9e6231)`). Upstream [`sai2fast/zword`](https://github.com/sai2fast/zword) is already at **`v0.2.7`** (2026-12-28) with major changes we have not rebased onto. Use upstream Zword via `ZWORD_BIN`/`PATH` if you prefer its newer baseline.
3. **Explicitly unmodeled VEX/SIMD scope:** YMM/ZMM (256/512-bit) and EVEX/AVX-512 are not lifted by these passes (low-128-bit XMM IR only); FMA4, `VTESTPS/PD`, saturating min/max/pairwise families, string compare instructions, and carry-less multiply remain opaque. `vrcp*`/`vrsqrt*` evaluate as exact IEEE reciprocals in the emulator rather than hardware ~12-bit approximations. `X86FloatVector` pseudocode renders as intrinsic-style calls; packed vector returns render as `uint128_t` in `XMM0`. Non-VEX niche ops (AES/VAES, `ADCX`/`ADOX`, etc.) are unchanged from base.
4. **Large-corpus limitations recorded, not hidden:** 285 oversized functions from the 2026-12-27 corpus batch were not verified; Set L cohort strict gate recorded `FAIL` on 2 excluded rows; corpus-wide improvement of the Round-4 float/FMA additions has not been re-swept over all 417,258 functions. All corpora and databases from that private analysis stay **outside** this repository and release zips.
5. **Platform and external tool boundaries:**
   - Verified on **Windows x64 (MSVC)** only. MSVC Build Tools are required for the recompile gate and `pe fixture-check`; `ilspycmd` is required for `.NET` targets and is not bundled.
   - Only the 8 `pe_*` MCP tools and CLI `pe` subcommands are Sub-REx64-specific MCP wrappers around Zword; other Zword capabilities (firmware, Apple containers, non-x86 architectures) are reachable through Zword's own CLI/MCP, not promised by Sub-REx64's GUI router.
   - Default store paths in GUI/`serve-run` point to `%USERPROFILE%\.zword`; Zword's Windows ACL trust checks can refuse shared/permissive directories — use an explicit owner-only `--store` if that happens.
6. **Agent-dependent rewrites:** Rust rewrite quality and check pass rates depend on the external CLI agent/model you configure, prompt scope size, and how thorough your frozen checks are. External CLIs require their own accounts/credentials. Nothing auto-updates your toolchain, third-party mod stacks, binaries, or OS components, and no external software updates are applied by Sub-REx64.
7. **GUI store / background use:** Decompiling very large PEs in the desktop UI runs in background threads with progress events; keep interactive graphs to selected hubs rather than queueing an entire multi-gigabyte directory unfiltered.

---

## Third-party software, attribution, and licensing

Sub-REx64 is distributed under the **Apache License, Version 2.0** — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). We preserve upstream copyright notices and do not relabel third-party work as ours:

- **[NVIDIA Nanolize](https://github.com/NVlabs/nanolize)** (`NVlabs/nanolize`, Apache-2.0, `Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES`):
  - `LICENSE` retains NVIDIA's copyright header (which must remain).
  - The `sub-nano-rust` Rust rewrite follows Nanolize's run flow, scope rules, frozen checks, and CLI contract semantics; `tests/frozen/cli_contract.py` and `examples/capability_project` originate from the Nanolize verification harness.
  - `rust/assets/` HTML/CSS/JS UI files (run overview, flow, dashboard, theme, A2UI/dock scripts) carry NVIDIA copyright and `SPDX-License-Identifier: Apache-2.0` headers. Embedded fonts — **Source Serif 4** (Google Inc.), **DM Sans** (The DM Sans Project Authors), and **Geist Mono** (The Geist Project Authors) — are under **SIL Open Font License 1.1**; their full license texts ship in `rust/assets/theme-fonts-LICENSE.txt` (and `licenses/theme-fonts-LICENSE.txt` in release zips).
  - Methodology reference: *Nanolize Code with Agents*, arXiv:2612.10354.
- **[Zword](https://github.com/sai2fast/zword)** (`sai2fast/zword`, Apache-2.0): bundled `zword/` binaries and source are a modified fork of Zword; `rust/src/pe_gate.rs` also ports gate/selection logic derived from Zword's SubNano scripts. Zword's own `LICENSE`, `THIRD-PARTY-NOTICES.txt` (214 Cargo packages + Rust stdlib notices), upstream `README.md`/`CHANGELOG.md`, and our `FORK-NOTICES.md` (17 changed/added source files and SHA-256s) ship alongside `zword.exe` and inside the fork source archive.
- **GPUI & GPUI Kit:**
  - [`longbridge/gpui-kit`](https://github.com/longbridge/gpui-kit) (`gpui-kit`, `gpui-base`, `gpui-component`, `gpui-kit-assets` `1.2.0`, Apache-2.0) — desktop component kit.
  - [`zed-industries/gpui`](https://github.com/zed-industries/gpui) (`gpui 0.3.0`, Apache-2.0) — underlying GPU-accelerated UI framework.
- **Rust crate dependencies:** `THIRD-PARTY-NOTICES-sub-nano-rust.txt` (108 Cargo packages, 87 unique license/notice documents) and `THIRD-PARTY-NOTICES-sub-rex64-gpui.txt` (463 Cargo packages in the conservative normal/build closure — including build-time proc-macros — and 277 unique documents, including the Alliance for Open Media `PATENTS` notice for `rav1e` and Rust standard library notices) are included in the release zip and attached to the GitHub release. Declared licenses are permissive (MIT, Apache-2.0, BSD-2/3-Clause, Unicode-3.0, Zlib, ISC, 0BSD/Unlicense, Boost `BSL-1.0` — `ryu` is dual `Apache-2.0 OR BSL-1.0`, Apache-2.0 selected).
  - **LGPL removed:** `v0.2.0` switches `rustpython-parser` and `rustpython-ast` to their `num-bigint` feature (`default-features = false`) instead of default `malachite-bigint`, removing `LGPL-3.0-only` `malachite*` crates from the backend binary and lockfile.
  - **MPL-2.0 note:** `option-ext 0.2.0` (`MPL-2.0`) appears only in the build-time proc-macro graph (`dirs-sys` → `rust-embed-impl`, which expands at compile time and is not linked into `sub-rex64-gpui.exe`). Its license text is included in the UI notices file as a conservative superset.
- Rust toolchain standard library notices are included in each `THIRD-PARTY-NOTICES-*.txt` and governed by Rust's licenses (MIT/Apache-2.0 for std, with bundled component notices as listed).
