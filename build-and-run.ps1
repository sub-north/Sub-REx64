# One-click build & launch script for Sub-REx64 (Windows x64)
# Usage: .\build-and-run.ps1 [-NoLaunch]
[CmdletBinding()]
param(
    [switch]$NoLaunch
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host "==> Checking Rust toolchains..." -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Rust/cargo not found. Install from https://rustup.rs first."
}

$nightly = "nightly-2026-10-08-x86_64-pc-windows-msvc"
$hasNightly = (rustup toolchain list) -match [regex]::Escape($nightly)
if (-not $hasNightly) {
    Write-Host "==> Installing $nightly (required for gpui-kit)..." -ForegroundColor Yellow
    rustup toolchain install $nightly
}

if (-not (Test-Path (Join-Path $root "agents.json"))) {
    Copy-Item (Join-Path $root "agents.example.json") (Join-Path $root "agents.json")
    Write-Host "==> Created agents.json from agents.example.json (edit to configure your CLI agents)." -ForegroundColor Green
}

Write-Host "==> Building backend controller (sub-nano-rust)..." -ForegroundColor Cyan
cargo build --release --locked --manifest-path (Join-Path $root "rust\Cargo.toml")

Write-Host "==> Building native desktop UI (sub-rex64-gpui)..." -ForegroundColor Cyan
cargo +$nightly build --release --locked --manifest-path (Join-Path $root "app\sub-rex64-gpui\Cargo.toml")

$beTargetDir = Join-Path $root "rust\target"
$uiTargetDir = Join-Path $root "app\sub-rex64-gpui\target"
if ($env:CARGO_TARGET_DIR) {
    $customTarget = $env:CARGO_TARGET_DIR
    if (-not [System.IO.Path]::IsPathRooted($customTarget)) {
        $customTarget = Join-Path $root $customTarget
    }
    $beTargetDir = $customTarget
    $uiTargetDir = $customTarget
}
$uiExe = Join-Path $uiTargetDir "release\sub-rex64-gpui.exe"
$beExe = Join-Path $beTargetDir "release\sub-nano-rust.exe"
if (-not (Test-Path $uiExe)) { throw "UI binary missing: $uiExe" }
if (-not (Test-Path $beExe)) { throw "Backend binary missing: $beExe" }

$bundledZword = Join-Path $root "zword\zword.exe"
if (Test-Path $bundledZword) {
    if (-not $env:ZWORD_BIN) { $env:ZWORD_BIN = $bundledZword }
    Write-Host "[ok] Bundled Zword detected at $bundledZword" -ForegroundColor Green
} elseif (-not (Get-Command zword -ErrorAction SilentlyContinue) -and -not $env:ZWORD_BIN) {
    Write-Host "[note] zword not found on PATH (native PE sweeps need bundled zword\zword.exe, ZWORD_BIN, or zword.exe on PATH)." -ForegroundColor Yellow
}
if (-not (Get-Command ilspycmd -ErrorAction SilentlyContinue)) {
    Write-Host "[note] ilspycmd not found on PATH (install for .NET unpacking: dotnet tool install -g ilspycmd)." -ForegroundColor Yellow
}

if ($NoLaunch) {
    Write-Host "==> Build complete (-NoLaunch specified; not starting GUI)." -ForegroundColor Green
    return
}

Write-Host "==> Launching Sub-REx64..." -ForegroundColor Green
Start-Process -FilePath $uiExe -WorkingDirectory $root
