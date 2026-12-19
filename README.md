# Sub-REx64

**Native Rust reverse-engineering & multi-agent brick-wall orchestration desktop app (`gpui-kit`) + headless controller (`sub-nano-rust`).**

## Highlights

- **Native Desktop UI (`app/sub-rex64-gpui`)** — pure Rust + `gpui-kit` (zero browser/WebView/HTML/JS, no console window on Windows release builds):
  - **3-Phase Nanolize Workflow:**
    1. Build the complete connected capability graph up front on a background thread with live progress LEDs (`Zword`, `ILSpy`, `Controller`, `Workers`):
       `Root Project -> Binary/DLL Hubs -> C# Namespaces / Classes / Memory Pages -> Functions` with real `callers` / `callees` edges.
    2. `Discovered` ≠ `Selected` — nothing runs until you click a target/hub and trigger an action.
    3. Execute only your selected scope with `[Isolated Test Wall]` vs `[Single-Pass]`, `[Leaf-First]`, `[Verify]`, and `[Berry Guard]`.
  - **Built-in `.NET` & Multi-Binary Router (`binary_router.rs`)** — PE CLR header & `.NET` single-file bundle detection, automatic `ilspycmd --bundle-entry` unpacking, namespace grouping, sibling type dependency edges, and Zword native PE sweeps attached inside each owning DLL hub.
  - **Progressive Graph & Semantic Zoom (`progressive_graph.rs`)** — paged hierarchy navigation (`1..=100` nodes/frame) tested to `150k+` nodes with `1.55x`/`0.64x` zoom drill-in/out.
  - **Scrollable Worker Control Drawer (`W0..W63`)** — 1-click full presets (`All: Helium · Low`, `All: Carbon · High`, global `low` / `med` / `high` reasoning, persisted `ui-prefs.json`).
  - **Lightweight `400ms` Native PC Telemetry (`telemetry.rs`)** — direct Windows APIs (`GetSystemTimes`, `GlobalMemoryStatusEx`, `GetDiskFreeSpaceExW`) + dynamic `nvml.dll` (zero subprocesses, zero console flashes).
- **Brick-Wall Controller Backend (`rust/src/run_control.rs`)** — `serve-run` controller with:
  - Per-node `binary_path` routing (multi-binary folder runs decompile each DLL against its own binary)
  - Durable claims (`claimed_by`, `verified_result`), `Stage::Discovered`, `PipelineMode` (`isolated_wall` / `single_pass`), `leaf_first`, `verify_enabled`, and `berry_guard`
  - Parallel `FreezeChecks` (Test Designer) ∥ `Rewrite` (Author) behind the brick wall, gated `Verify` (sanitized feedback only), and `Deliver`
- **Model Registry (`agents.example.json`)** — copy to `agents.json` and configure your preferred CLI agents, models, and reasoning levels. Ollama is never auto-started.

## Quick Start

### 1. Build Backend Controller
```powershell
cargo build --release --manifest-path rust/Cargo.toml
```

### 2. Build Native Desktop App
*(Update the `gpui-kit` path in `app/sub-rex64-gpui/Cargo.toml` to your local `gpui-kit` checkout.)*
```powershell
cargo +nightly-2026-10-08-x86_64-pc-windows-msvc build --release --manifest-path app/sub-rex64-gpui/Cargo.toml
```

### 3. Run Unit Tests
```powershell
cargo test --release --manifest-path rust/Cargo.toml run_control
cargo +nightly-2026-10-08-x86_64-pc-windows-msvc test --release --manifest-path app/sub-rex64-gpui/Cargo.toml
```

## External Tools
- **Zword** (native PE discovery & decompilation) — set `ZWORD_BIN` or put `zword.exe` on `PATH` (uses owner-only store `~/.zword`).
- **ILSpy CLI** (`.NET` / single-file bundle unpacking) — `dotnet tool install -g ilspycmd`.

## License
Apache-2.0 — see [LICENSE](LICENSE).
