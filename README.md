# Sub-REx64

**Native Rust reverse-engineering & multi-agent brick-wall orchestration desktop app (`gpui-kit`) + headless controller (`sub-nano-rust`).**

## Option A — Download & Run (No Rust Required)

1. Download **`Sub-REx64-v0.1.0-windows-x64.zip`** from the [Releases](https://github.com/sub-north/Sub-REx64/releases) page.
2. Unzip it anywhere (e.g. `C:\Tools\Sub-REx64\`).
3. Copy `agents.example.json` → `agents.json` (and tweak agents/models if desired).
4. Double-click **`sub-rex64-gpui.exe`** (no console window pops up; `sub-nano-rust.exe` is found automatically beside it).

## Option B — Clone & Build in One Command

```powershell
git clone https://github.com/sub-north/Sub-REx64.git
cd Sub-REx64
.\build-and-run.ps1
```

`build-and-run.ps1` automatically:
- Installs the pinned nightly toolchain (`nightly-2026-10-08-x86_64-pc-windows-msvc`) if missing
- Creates `agents.json` from `agents.example.json` if missing
- Builds both `sub-nano-rust.exe` (backend controller) and `sub-rex64-gpui.exe` (desktop UI)
- Launches `sub-rex64-gpui.exe`

## Highlights

- **3-Phase Nanolize Workflow**
  1. **Map first (non-blocking):** opening a binary or folder indexes all binaries on a background thread with live LED progress (`Zword`, `ILSpy`, `Controller`, `Workers`):
     `Root Project -> Binary/DLL Hubs -> C# Namespaces / Classes / Memory Pages -> Functions` with real `callers` / `callees` edges.
  2. **`Discovered` ≠ `Selected`:** nothing runs until you click a target/hub and trigger an action.
  3. **Run only selected scope:** `[Isolated Test Wall]` vs `[Single-Pass]`, `[Leaf-First]`, `[Verify]`, and `[Berry Guard]`.
- **Built-in `.NET` & Multi-Binary Router** — detects PE CLR headers & `.NET` single-file bundles, unpacks via `ilspycmd --bundle-entry`, groups by C# namespace, extracts sibling type dependency edges, and sweeps native PE DLLs inside each owning hub.
- **Per-Node Binary Routing** — every target tracks its own `binary_path`, so multi-DLL folders decompile each function against the right binary.
- **Progressive Graph & Semantic Zoom** — paged hierarchy navigation (`1..=100` nodes/frame) tested to `150k+` nodes with `1.55x`/`0.64x` zoom drill-in/out.
- **Scrollable Worker Drawer (`W0..W63`)** — 16-worker default, 1-click presets (`All: Helium · Low`, `All: Carbon · High`, global `low` / `med` / `high` reasoning, persisted `ui-prefs.json`).
- **Lightweight `400ms` Native PC Telemetry** — direct Windows APIs (`GetSystemTimes`, `GlobalMemoryStatusEx`, `GetDiskFreeSpaceExW`) + dynamic `nvml.dll` (zero subprocesses, zero console flashes).

## External Tools (Optional by Target Type)
- **Zword** (native PE sweeps & decompilation): set `ZWORD_BIN` or put `zword.exe` on `PATH` (uses owner-only store `~/.zword`).
- **ILSpy CLI** (`.NET` / single-file bundle unpacking): `dotnet tool install -g ilspycmd`.
- **CLI Agents** (`agents.json`): configure whichever agents you use (`agy`, `codex`, `claude`, etc.). Ollama is never auto-started.

## Tests
```powershell
cargo test --release --manifest-path rust/Cargo.toml run_control
cargo +nightly-2026-10-08-x86_64-pc-windows-msvc test --release --manifest-path app/sub-rex64-gpui/Cargo.toml
```

## License
Apache-2.0 — see [LICENSE](LICENSE).
