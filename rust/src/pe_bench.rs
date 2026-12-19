//! Live Windows x86-64 PE 4-way recompile-and-benchmark runner.
//!
//! Zero `unsafe` Rust: true Windows Job Object accounting (`PeakJobMemoryUsed`,
//! `TotalUserTime + TotalKernelTime`, single-core `JOB_OBJECT_LIMIT_AFFINITY`,
//! `QueryPerformanceCounter`) and DLL ABI invocation are executed by two tiny
//! self-contained C helpers (`job_runner.c`, `verify_driver.c`) compiled with
//! MSVC `cl.exe` (via `vcvars64.bat`) inside `cfg.work_dir`.
//!
//! Strictly read-only against `repos/zword`: all copied sources, Cargo target
//! directories, compiled binaries, recompiled DLLs, and result artifacts live
//! inside `cfg.work_dir`, while Zword's `--store` directory uses owner-only
//! per-run subdirectories under `cfg.zword_store`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::pe_gate::{
    ArtifactBundle, BehaviorEntry, BinaryInfo, CandidateImpl, FixtureArgValue, FixtureSpec,
    FunctionEvidence, GateResult, PerFunctionSummary, SelectionCounts, SelectionTable,
    SelectionThresholds, SummaryGroup, TotalSummary, discover_vcvars64, fixture_specs,
    persist_gate_artifacts, render_selection_table_inc, select_implementations, sha256_bytes,
    sha256_file,
};

pub const LABEL_ORIGINAL: &str = "Original Zword";
pub const LABEL_RUST: &str = "SubNano Rust";
pub const LABEL_CPP: &str = "SubNano C++";
pub const LABEL_ULTRA: &str = "SubNano Ultra";

pub const DEFAULT_ZWORD_BIN: &str = r"C:\Users\G4mer\Desktop\RE\zword\bin\zword.exe";

const GATE_NAME: &str = "windows-x64-pe-recompile-and-compare";
const DECOMPILE_BUDGET_MS: u64 = 600_000;
const JOB_TIMEOUT_MS: u64 = DECOMPILE_BUDGET_MS + 30_000;
const STDERR_TAIL_BYTES: usize = 8192;

static STORE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Configuration for [`run_four_way_gate`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchConfig {
    pub work_dir: PathBuf,
    pub zword_bin: PathBuf,
    pub zword_store: PathBuf,
    pub subnano_dir: PathBuf,
    pub fixture_c: PathBuf,
    pub warmups: usize,
    pub trials: usize,
    pub pin_cpu: bool,
    pub min_improvement: f64,
    pub max_regression: f64,
    /// When `true`, keep per-(binary, build) `--store` directories warm across functions
    /// and trials instead of wiping them after every single decompile call.
    #[serde(default)]
    pub keep_store: bool,
}

impl BenchConfig {
    /// Create a configuration rooted at `work_dir` using repository defaults.
    pub fn new(work_dir: impl Into<PathBuf>) -> Self {
        let ws = default_workspace_root();
        let user_home = env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Default"));
        Self {
            work_dir: work_dir.into(),
            zword_bin: PathBuf::from(DEFAULT_ZWORD_BIN),
            zword_store: user_home.join("zword").join("sub-nano-store"),
            subnano_dir: ws.join("repos").join("zword").join("subnano"),
            fixture_c: ws
                .join("archive")
                .join("publish-snapshots")
                .join("subnano-ultra-publish")
                .join("benchmarks")
                .join("windows-x64-pe")
                .join("fixture.c"),
            warmups: 1,
            trials: 3,
            pin_cpu: true,
            min_improvement: 0.05,
            max_regression: 0.10,
            keep_store: false,
        }
    }
}

impl Default for BenchConfig {
    fn default() -> Self {
        let ws = default_workspace_root();
        Self::new(ws.join("zword-bench").join("sub-rex64-live"))
    }
}

fn default_workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// One measured or warmup invocation recorded by `job_runner.exe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleRecord {
    pub trial: usize,
    pub position: usize,
    pub is_warmup: bool,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub peak_job_mib: f64,
    pub processes: u64,
    pub returncode: i32,
    pub stdout_sha256: String,
}

/// Warmup and measured sample buckets for a single `(implementation, function)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FunctionSamples {
    pub warmups: Vec<SampleRecord>,
    pub measured: Vec<SampleRecord>,
}

/// Relative metric ratios against `Original Zword`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricRatios {
    pub wall: f64,
    pub cpu: f64,
    pub memory: f64,
    pub size: f64,
}

/// Full report returned by [`run_four_way_gate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FourWayReport {
    pub fixture_dll: PathBuf,
    pub fixture_sha256: String,
    pub affinity: Option<u64>,
    pub passed: bool,
    pub rollback_performed: bool,
    pub binary_sizes: BTreeMap<String, u64>,
    pub behavior_passed: BTreeMap<String, bool>,
    pub medians: BTreeMap<String, SummaryGroup>,
    pub ratios: BTreeMap<String, MetricRatios>,
    pub selection: SelectionTable,
    pub artifacts: ArtifactBundle,
    pub samples: BTreeMap<String, BTreeMap<String, FunctionSamples>>,
    pub result_json: PathBuf,
    pub evidence_result_json: PathBuf,
    pub selection_table_inc: PathBuf,
}

#[derive(Debug, Deserialize)]
struct JobRunnerOutput {
    wall_s: f64,
    cpu_s: f64,
    peak_job_mib: f64,
    processes: u64,
    returncode: i32,
    affinity: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct VectorOutput {
    ret: u64,
    #[serde(default)]
    mem: Vec<i32>,
}

struct BuiltToolchain {
    vcvars: PathBuf,
    job_runner: PathBuf,
    verify_driver: PathBuf,
    fixture_dll: PathBuf,
    fixture_sha256: String,
    src_cpp: PathBuf,
    rust_lib: PathBuf,
    rust_exe: PathBuf,
    cpp_exe: PathBuf,
    ultra_exe: PathBuf,
    bin_dir: PathBuf,
    obj_dir: PathBuf,
    tmp_dir: PathBuf,
}

const JOB_RUNNER_C: &str = r#"#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

static void append_ch(wchar_t **buf, size_t *len, size_t *cap, wchar_t ch) {
    if (*len + 2 > *cap) {
        size_t ncap = (*cap == 0) ? 512 : (*cap * 2);
        wchar_t *nbuf = (wchar_t *)realloc(*buf, ncap * sizeof(wchar_t));
        if (!nbuf) { fprintf(stderr, "oom\n"); exit(2); }
        *buf = nbuf;
        *cap = ncap;
    }
    (*buf)[(*len)++] = ch;
    (*buf)[*len] = L'\0';
}

static void append_quoted_arg(wchar_t **buf, size_t *len, size_t *cap, const wchar_t *arg) {
    int need_quote = (arg[0] == L'\0');
    for (const wchar_t *p = arg; *p; ++p) {
        if (*p == L' ' || *p == L'\t' || *p == L'"') { need_quote = 1; break; }
    }
    if (!need_quote) {
        for (const wchar_t *p = arg; *p; ++p) append_ch(buf, len, cap, *p);
        return;
    }
    append_ch(buf, len, cap, L'"');
    for (const wchar_t *p = arg; ; ++p) {
        size_t bs = 0;
        while (*p == L'\\') { ++p; ++bs; }
        if (*p == L'\0') {
            for (size_t i = 0; i < bs * 2; ++i) append_ch(buf, len, cap, L'\\');
            break;
        } else if (*p == L'"') {
            for (size_t i = 0; i < bs * 2 + 1; ++i) append_ch(buf, len, cap, L'\\');
            append_ch(buf, len, cap, L'"');
        } else {
            for (size_t i = 0; i < bs; ++i) append_ch(buf, len, cap, L'\\');
            append_ch(buf, len, cap, *p);
        }
    }
    append_ch(buf, len, cap, L'"');
}

int wmain(int argc, wchar_t **argv) {
    if (argc < 6) {
        fwprintf(stderr, L"usage: job_runner <pin_cpu:0|1> <stdout_file> <stderr_file> <timeout_ms> <binary> [args...]\n");
        return 2;
    }
    int pin_cpu = _wtoi(argv[1]);
    const wchar_t *stdout_path = argv[2];
    const wchar_t *stderr_path = argv[3];
    unsigned long timeout_ul = wcstoul(argv[4], NULL, 10);
    if (timeout_ul == 0 || timeout_ul >= 0xFFFFFFFFUL) {
        fprintf(stderr, "invalid timeout_ms: must be in 1..4294967294\n");
        return 2;
    }
    DWORD timeout_ms = (DWORD)timeout_ul;

    HANDLE job = CreateJobObjectW(NULL, NULL);
    if (!job) {
        fprintf(stderr, "CreateJobObjectW failed: %lu\n", GetLastError());
        return 3;
    }

    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits;
    ZeroMemory(&limits, sizeof(limits));
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

    DWORD_PTR chosen_core = 0;
    if (pin_cpu) {
        DWORD_PTR proc_mask = 0, sys_mask = 0;
        if (!GetProcessAffinityMask(GetCurrentProcess(), &proc_mask, &sys_mask) || proc_mask == 0) {
            fprintf(stderr, "GetProcessAffinityMask failed: %lu\n", GetLastError());
            CloseHandle(job);
            return 4;
        }
        chosen_core = proc_mask & (~proc_mask + 1);
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_AFFINITY;
        limits.BasicLimitInformation.Affinity = chosen_core;
    }
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
        fprintf(stderr, "SetInformationJobObject failed: %lu\n", GetLastError());
        CloseHandle(job);
        return 5;
    }

    wchar_t *cmdline = NULL;
    size_t cmdlen = 0, cmdcap = 0;
    for (int i = 5; i < argc; ++i) {
        if (i > 5) append_ch(&cmdline, &cmdlen, &cmdcap, L' ');
        append_quoted_arg(&cmdline, &cmdlen, &cmdcap, argv[i]);
    }

    SECURITY_ATTRIBUTES sa;
    ZeroMemory(&sa, sizeof(sa));
    sa.nLength = sizeof(sa);
    sa.bInheritHandle = TRUE;

    HANDLE h_out = CreateFileW(stdout_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                               &sa, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    HANDLE h_in = CreateFileW(L"NUL", GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                              &sa, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    HANDLE h_err = CreateFileW(stderr_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                               &sa, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h_out == INVALID_HANDLE_VALUE || h_in == INVALID_HANDLE_VALUE || h_err == INVALID_HANDLE_VALUE) {
        fprintf(stderr, "CreateFileW stdio redirect failed: %lu\n", GetLastError());
        if (h_out != INVALID_HANDLE_VALUE) CloseHandle(h_out);
        if (h_in != INVALID_HANDLE_VALUE) CloseHandle(h_in);
        if (h_err != INVALID_HANDLE_VALUE) CloseHandle(h_err);
        free(cmdline);
        CloseHandle(job);
        return 6;
    }

    STARTUPINFOW si;
    ZeroMemory(&si, sizeof(si));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = h_in;
    si.hStdOutput = h_out;
    si.hStdError = h_err;

    PROCESS_INFORMATION pi;
    ZeroMemory(&pi, sizeof(pi));

    LARGE_INTEGER freq, t0, t1;
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&t0);

    BOOL ok = CreateProcessW(NULL, cmdline, NULL, NULL, TRUE,
                             CREATE_SUSPENDED | CREATE_NO_WINDOW,
                             NULL, NULL, &si, &pi);
    free(cmdline);
    if (!ok) {
        fprintf(stderr, "CreateProcessW failed: %lu\n", GetLastError());
        CloseHandle(h_out); CloseHandle(h_in); CloseHandle(h_err);
        CloseHandle(job);
        return 7;
    }

    if (!AssignProcessToJobObject(job, pi.hProcess)) {
        DWORD err = GetLastError();
        TerminateProcess(pi.hProcess, 1);
        CloseHandle(pi.hThread); CloseHandle(pi.hProcess);
        CloseHandle(h_out); CloseHandle(h_in); CloseHandle(h_err);
        CloseHandle(job);
        fprintf(stderr, "AssignProcessToJobObject failed: %lu\n", err);
        return 8;
    }

    ResumeThread(pi.hThread);
    DWORD wait_rc = WaitForSingleObject(pi.hProcess, timeout_ms);
    QueryPerformanceCounter(&t1);

    if (wait_rc == WAIT_TIMEOUT) {
        TerminateJobObject(job, 124);
        CloseHandle(pi.hThread); CloseHandle(pi.hProcess);
        CloseHandle(h_out); CloseHandle(h_in); CloseHandle(h_err);
        CloseHandle(job);
        fprintf(stderr, "child timed out after %lu ms\n", (unsigned long)timeout_ms);
        return 9;
    }

    DWORD exit_code = 1;
    GetExitCodeProcess(pi.hProcess, &exit_code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    CloseHandle(h_out);
    CloseHandle(h_in);
    CloseHandle(h_err);

    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION acct;
    ZeroMemory(&acct, sizeof(acct));
    QueryInformationJobObject(job, JobObjectBasicAccountingInformation, &acct, sizeof(acct), NULL);

    JOBOBJECT_EXTENDED_LIMIT_INFORMATION ext;
    ZeroMemory(&ext, sizeof(ext));
    QueryInformationJobObject(job, JobObjectExtendedLimitInformation, &ext, sizeof(ext), NULL);
    CloseHandle(job);

    double wall_s = (double)(t1.QuadPart - t0.QuadPart) / (double)freq.QuadPart;
    double cpu_s = (double)(acct.TotalUserTime.QuadPart + acct.TotalKernelTime.QuadPart) / 1e7;
    double peak_mib = (double)ext.PeakJobMemoryUsed / 1048576.0;

    printf("{\"wall_s\":%.9f,\"cpu_s\":%.9f,\"peak_job_mib\":%.9f,\"processes\":%lu,\"returncode\":%lu,\"affinity\":%llu}\n",
           wall_s, cpu_s, peak_mib,
           (unsigned long)acct.TotalProcesses,
           (unsigned long)exit_code,
           (unsigned long long)chosen_core);
    return 0;
}
"#;

const VERIFY_DRIVER_C: &str = r#"#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint64_t (*fn_i_t)(int32_t);
typedef uint64_t (*fn_ii_t)(int32_t, int32_t);
typedef uint64_t (*fn_uu_t)(uint32_t, uint32_t);
typedef uint64_t (*fn_pi_t)(int32_t *, int32_t);

int wmain(int argc, wchar_t **argv) {
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    if (argc < 3) {
        fwprintf(stderr, L"usage: verify_driver <dll_path> <func_name>\n");
        return 2;
    }
    HMODULE mod = LoadLibraryW(argv[1]);
    if (!mod) {
        fprintf(stderr, "LoadLibraryW failed: %lu\n", GetLastError());
        return 3;
    }
    char func_name[256];
    WideCharToMultiByte(CP_UTF8, 0, argv[2], -1, func_name, (int)sizeof(func_name), NULL, NULL);
    FARPROC proc = GetProcAddress(mod, func_name);
    if (!proc) {
        fprintf(stderr, "GetProcAddress(%s) failed: %lu\n", func_name, GetLastError());
        FreeLibrary(mod);
        return 4;
    }

    char line[256];
    while (fgets(line, (int)sizeof(line), stdin)) {
        char kind[16] = {0};
        char a_s[64] = {0};
        char b_s[64] = {0};
        int n = sscanf(line, "%15s %63s %63s", kind, a_s, b_s);
        if (n < 2) continue;

        if (strcmp(kind, "i") == 0) {
            int32_t a = (int32_t)strtoll(a_s, NULL, 10);
            uint64_t ret = ((fn_i_t)proc)(a);
            printf("{\"ret\":%llu}\n", (unsigned long long)ret);
        } else if (strcmp(kind, "ii") == 0 && n == 3) {
            int32_t a = (int32_t)strtoll(a_s, NULL, 10);
            int32_t b = (int32_t)strtoll(b_s, NULL, 10);
            uint64_t ret = ((fn_ii_t)proc)(a, b);
            printf("{\"ret\":%llu}\n", (unsigned long long)ret);
        } else if (strcmp(kind, "uu") == 0 && n == 3) {
            uint32_t a = (uint32_t)strtoull(a_s, NULL, 10);
            uint32_t b = (uint32_t)strtoull(b_s, NULL, 10);
            uint64_t ret = ((fn_uu_t)proc)(a, b);
            printf("{\"ret\":%llu}\n", (unsigned long long)ret);
        } else if (strcmp(kind, "pi") == 0 && n == 3) {
            int non_null = atoi(a_s);
            int32_t b = (int32_t)strtoll(b_s, NULL, 10);
            int32_t buf[16];
            memset(buf, 0, sizeof(buf));
            uint64_t ret = ((fn_pi_t)proc)(non_null ? buf : NULL, b);
            printf("{\"ret\":%llu,\"mem\":[", (unsigned long long)ret);
            for (int k = 0; k < 16; ++k) {
                if (k > 0) putchar(',');
                printf("%d", buf[k]);
            }
            printf("]}\n");
        } else {
            fprintf(stderr, "invalid vector line: %s", line);
            FreeLibrary(mod);
            return 5;
        }
    }

    FreeLibrary(mod);
    return 0;
}
"#;

const RUST_CLI_WRAPPER_RS: &str = r#"use anyhow::{Result, ensure};
use std::{env, process};

fn main() {
    if let Err(err) = run() {
        eprintln!("{err:#}");
        process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!("Usage: zword-rewrite decompile <PE> <FUNCTION> [--text] [options]");
        return Ok(());
    }
    ensure!(args[0] == "decompile", "only decompile is implemented on this branch");
    ensure!(args.len() >= 3, "missing PE path or function name");
    let text = subnano_rust_core::decompile_text(&args[1], &args[2])?;
    print!("{text}");
    Ok(())
}
"#;

const ORIGINAL_ONLY_TABLE_INC: &str =
    "// Rollback fallback table generated by pe_bench.rs.\nstatic const SelectionEntry SELECTION[] = {\n    {nullptr, IMPL_ORIGINAL}\n};\n";

/// Validate that a path contains no characters that break Windows batch quoting or
/// allow line injection (`"`, `\r`, `\n`, `\0`).
fn validate_bat_path(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    ensure!(
        !raw.chars().any(|c| matches!(c, '\0' | '\r' | '\n' | '"')),
        "path contains characters disallowed for Windows batch execution: {raw:?}"
    );
    Ok(())
}

/// Validate that a value passed via process environment to a hardened `.bat` script
/// contains no characters that break Windows batch quoting or allow line injection.
fn validate_bat_value(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.chars().any(|c| matches!(c, '\0' | '\r' | '\n' | '"')),
        "{label} contains characters disallowed for Windows batch execution: {value:?}"
    );
    Ok(())
}

/// Build a hardened Windows `.bat` script using `setlocal DisableDelayedExpansion` and
/// environment-variable indirection (`%%SUBNANO_VCVARS%%` survives `cmd.exe`'s double-parse
/// of `call` even when paths contain `&`, `%`, `(`, `)`, `!`, `^`, or spaces).
fn build_msvc_batch_script(cl_line: &str) -> Result<String> {
    ensure!(
        !cl_line.chars().any(|c| matches!(c, '\0' | '\r' | '\n')),
        "MSVC batch command template contains disallowed control characters"
    );
    Ok(format!(
        "@echo off\r\n\
setlocal DisableDelayedExpansion\r\n\
call \"%%SUBNANO_VCVARS%%\" >nul\r\n\
if errorlevel 1 exit /b 10\r\n\
{cl_line}\r\n"
    ))
}

fn run_msvc_batch(
    vcvars: &Path,
    cl_line: &str,
    envs: &[(&str, String)],
    cwd: &Path,
    tmp_dir: &Path,
    tag: &str,
) -> Result<()> {
    validate_bat_path(vcvars)?;
    validate_bat_path(cwd)?;
    validate_bat_path(tmp_dir)?;
    for (key, value) in envs {
        validate_bat_value(value, key)?;
    }

    fs::create_dir_all(tmp_dir)
        .with_context(|| format!("creating temp batch dir {}", tmp_dir.display()))?;
    let seq = STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let bat_path = tmp_dir.join(format!("msvc-{tag}-{}-{seq}.bat", std::process::id()));
    validate_bat_path(&bat_path)?;

    let script = build_msvc_batch_script(cl_line)?;
    fs::write(&bat_path, script.as_bytes())
        .with_context(|| format!("writing batch file {}", bat_path.display()))?;

    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/d", "/c"])
        .arg(&bat_path)
        .current_dir(cwd)
        .env("SUBNANO_VCVARS", vcvars);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = cmd
        .output()
        .with_context(|| format!("invoking cmd.exe /d /c {}", bat_path.display()))?;
    let _ = fs::remove_file(&bat_path);

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "MSVC build step '{tag}' failed (status={}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
    }
    Ok(())
}

fn copy_file_checked(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating parent dir {}", parent.display()))?;
    }
    fs::copy(src, dst)
        .with_context(|| format!("copying {} -> {}", src.display(), dst.display()))?;
    Ok(())
}

fn escape_c_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out
}

fn build_dll(
    vcvars: &Path,
    source: &Path,
    output: &Path,
    exports: &[&str],
    optimize: bool,
    tmp_dir: &Path,
    tag: &str,
) -> Result<()> {
    let parent = output
        .parent()
        .ok_or_else(|| anyhow!("DLL output path has no parent: {}", output.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("creating DLL output dir {}", parent.display()))?;
    let stem = output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module");
    let obj_dir = parent.join(format!("{stem}_obj"));
    fs::create_dir_all(&obj_dir)
        .with_context(|| format!("creating DLL obj dir {}", obj_dir.display()))?;
    let opt = if optimize { "/O2" } else { "/Od" };
    let mut owned_envs: Vec<(String, String)> = vec![
        ("SUBNANO_OUT".to_string(), output.display().to_string()),
        ("SUBNANO_OBJ".to_string(), obj_dir.display().to_string()),
        ("SUBNANO_SRC".to_string(), source.display().to_string()),
    ];
    let mut line = format!(
        "cl /nologo /LD {opt} /Fe:\"%SUBNANO_OUT%\" /Fo:\"%SUBNANO_OBJ%\\\\\" \"%SUBNANO_SRC%\""
    );
    if !exports.is_empty() {
        line.push_str(" /link");
        for (idx, name) in exports.iter().enumerate() {
            let key = format!("SUBNANO_EXP_{idx}");
            line.push_str(&format!(" \"/EXPORT:%{key}%\""));
            owned_envs.push((key, (*name).to_string()));
        }
    }
    let env_refs: Vec<(&str, String)> = owned_envs
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    run_msvc_batch(vcvars, &line, &env_refs, parent, tmp_dir, tag)?;
    ensure!(
        output.is_file(),
        "MSVC reported success but DLL missing: {}",
        output.display()
    );
    Ok(())
}

fn compile_c_tool(
    vcvars: &Path,
    src_path: &Path,
    source_text: &str,
    exe_path: &Path,
    obj_dir: &Path,
    tmp_dir: &Path,
    extra_libs: &str,
    tag: &str,
) -> Result<()> {
    if let Some(parent) = src_path.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(parent) = exe_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir_all(obj_dir)?;
    fs::write(src_path, source_text.as_bytes())
        .with_context(|| format!("writing C helper {}", src_path.display()))?;
    let mut owned_envs: Vec<(String, String)> = vec![
        ("SUBNANO_OUT".to_string(), exe_path.display().to_string()),
        ("SUBNANO_OBJ".to_string(), obj_dir.display().to_string()),
        ("SUBNANO_SRC".to_string(), src_path.display().to_string()),
    ];
    let mut line = "cl /nologo /O2 /MT /W3 /Fe:\"%SUBNANO_OUT%\" /Fo:\"%SUBNANO_OBJ%\\\\\" \"%SUBNANO_SRC%\"".to_string();
    for (idx, lib) in extra_libs.split_whitespace().enumerate() {
        let key = format!("SUBNANO_LIB_{idx}");
        line.push_str(&format!(" \"%{key}%\""));
        owned_envs.push((key, lib.to_string()));
    }
    let env_refs: Vec<(&str, String)> = owned_envs
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    run_msvc_batch(vcvars, &line, &env_refs, obj_dir, tmp_dir, tag)?;
    ensure!(
        exe_path.is_file(),
        "MSVC reported success but tool missing: {}",
        exe_path.display()
    );
    Ok(())
}

fn prepare_sources(cfg: &BenchConfig) -> Result<(PathBuf, PathBuf)> {
    let src_root = cfg.work_dir.join("src");
    let dst_rust = src_root.join("rust-core");
    let dst_cpp = src_root.join("cpp");
    fs::create_dir_all(dst_rust.join("src").join("bin"))?;
    fs::create_dir_all(&dst_cpp)?;

    let orig_rust = cfg.subnano_dir.join("rust-core");
    copy_file_checked(&orig_rust.join("Cargo.toml"), &dst_rust.join("Cargo.toml"))?;
    copy_file_checked(&orig_rust.join("Cargo.lock"), &dst_rust.join("Cargo.lock"))?;
    copy_file_checked(
        &orig_rust.join("src").join("lib.rs"),
        &dst_rust.join("src").join("lib.rs"),
    )?;
    fs::write(
        dst_rust.join("src").join("bin").join("zword-rewrite.rs"),
        RUST_CLI_WRAPPER_RS.as_bytes(),
    )?;

    let orig_cpp = cfg.subnano_dir.join("cpp");
    for file in [
        "decompiler.hpp",
        "decompiler.cpp",
        "subnano-cpp.cpp",
        "subnano-ultra.cpp",
    ] {
        copy_file_checked(&orig_cpp.join(file), &dst_cpp.join(file))?;
    }

    // Override SUBNANO_ORIGINAL_ZWORD cleanly via /FI header without batch quote escaping.
    let override_header = format!(
        "#pragma once\n#define SUBNANO_ORIGINAL_ZWORD \"{}\"\n",
        escape_c_string_literal(&cfg.zword_bin.display().to_string())
    );
    fs::write(dst_cpp.join("zword_override.hpp"), override_header.as_bytes())?;

    // Start with an explicit placeholder table until evidence selection writes the real one.
    fs::write(dst_cpp.join("selection_table.inc"), ORIGINAL_ONLY_TABLE_INC.as_bytes())?;

    Ok((dst_rust, dst_cpp))
}

fn build_rust_core_and_cli(cfg: &BenchConfig, dst_rust: &Path) -> Result<(PathBuf, PathBuf)> {
    let target_dir = cfg.work_dir.join("cargo-target");
    fs::create_dir_all(&target_dir)?;
    let manifest = dst_rust.join("Cargo.toml");
    let output = Command::new("cargo")
        .args([
            "build",
            "--release",
            "--offline",
            "--manifest-path",
            &manifest.display().to_string(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .current_dir(dst_rust)
        .output()
        .context("running cargo build --release --offline for copied subnano-rust-core")?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "cargo build for subnano-rust-core failed (status={}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
    }
    let release = target_dir.join("release");
    let rust_lib = release.join("subnano_rust_core.lib");
    let rust_exe = release.join("zword-rewrite.exe");
    ensure!(rust_lib.is_file(), "missing built {}", rust_lib.display());
    ensure!(rust_exe.is_file(), "missing built {}", rust_exe.display());
    Ok((rust_lib, rust_exe))
}

fn build_subnano_cpp(tc: &BuiltToolchain) -> Result<()> {
    let obj_cpp = tc.obj_dir.join("subnano-cpp");
    fs::create_dir_all(&obj_cpp)?;
    let line = "cl /nologo /O2 /MT /EHsc /std:c++20 /Fe:\"%SUBNANO_OUT%\" /Fo:\"%SUBNANO_OBJ%\\\\\" \"%SUBNANO_SRC_0%\" \"%SUBNANO_SRC_1%\"";
    let envs = [
        ("SUBNANO_OUT", tc.cpp_exe.display().to_string()),
        ("SUBNANO_OBJ", obj_cpp.display().to_string()),
        (
            "SUBNANO_SRC_0",
            tc.src_cpp.join("decompiler.cpp").display().to_string(),
        ),
        (
            "SUBNANO_SRC_1",
            tc.src_cpp.join("subnano-cpp.cpp").display().to_string(),
        ),
    ];
    run_msvc_batch(&tc.vcvars, line, &envs, &tc.bin_dir, &tc.tmp_dir, "subnano-cpp")?;
    ensure!(tc.cpp_exe.is_file(), "missing {}", tc.cpp_exe.display());
    Ok(())
}

fn build_subnano_ultra(tc: &BuiltToolchain) -> Result<()> {
    let obj_ultra = tc.obj_dir.join("subnano-ultra");
    fs::create_dir_all(&obj_ultra)?;
    let override_hdr = tc.src_cpp.join("zword_override.hpp");
    let line = "cl /nologo /O2 /MT /EHsc /std:c++20 /I\"%SUBNANO_INC%\" /FI\"%SUBNANO_FI%\" /Fe:\"%SUBNANO_OUT%\" /Fo:\"%SUBNANO_OBJ%\\\\\" \"%SUBNANO_SRC_0%\" \"%SUBNANO_SRC_1%\" \"%SUBNANO_LIB_0%\" advapi32.lib ws2_32.lib userenv.lib bcrypt.lib ntdll.lib";
    let envs = [
        ("SUBNANO_INC", tc.src_cpp.display().to_string()),
        ("SUBNANO_FI", override_hdr.display().to_string()),
        ("SUBNANO_OUT", tc.ultra_exe.display().to_string()),
        ("SUBNANO_OBJ", obj_ultra.display().to_string()),
        (
            "SUBNANO_SRC_0",
            tc.src_cpp.join("decompiler.cpp").display().to_string(),
        ),
        (
            "SUBNANO_SRC_1",
            tc.src_cpp.join("subnano-ultra.cpp").display().to_string(),
        ),
        ("SUBNANO_LIB_0", tc.rust_lib.display().to_string()),
    ];
    run_msvc_batch(
        &tc.vcvars,
        line,
        &envs,
        &tc.bin_dir,
        &tc.tmp_dir,
        "subnano-ultra",
    )?;
    ensure!(tc.ultra_exe.is_file(), "missing {}", tc.ultra_exe.display());
    Ok(())
}

fn prepare_toolchain(cfg: &BenchConfig) -> Result<BuiltToolchain> {
    ensure!(
        cfg.zword_bin.is_file(),
        "original zword binary not found: {}",
        cfg.zword_bin.display()
    );
    ensure!(
        cfg.fixture_c.is_file(),
        "fixture source not found: {}",
        cfg.fixture_c.display()
    );
    ensure!(
        cfg.subnano_dir.is_dir(),
        "subnano source directory not found: {}",
        cfg.subnano_dir.display()
    );

    fs::create_dir_all(&cfg.work_dir)?;
    fs::create_dir_all(&cfg.zword_store)?;

    let vcvars = discover_vcvars64()
        .ok_or_else(|| anyhow!("vcvars64.bat not found; install Visual Studio C++ build tools"))?;

    let tools_dir = cfg.work_dir.join("tools");
    let obj_dir = cfg.work_dir.join("obj");
    let bin_dir = cfg.work_dir.join("bin");
    let tmp_dir = cfg.work_dir.join("tmp");
    let fixture_dir = cfg.work_dir.join("fixture");
    fs::create_dir_all(&tools_dir)?;
    fs::create_dir_all(&obj_dir)?;
    fs::create_dir_all(&bin_dir)?;
    fs::create_dir_all(&tmp_dir)?;
    fs::create_dir_all(&fixture_dir)?;

    let job_runner = tools_dir.join("job_runner.exe");
    compile_c_tool(
        &vcvars,
        &tools_dir.join("job_runner.c"),
        JOB_RUNNER_C,
        &job_runner,
        &obj_dir.join("job_runner"),
        &tmp_dir,
        "kernel32.lib",
        "job_runner",
    )?;

    let verify_driver = tools_dir.join("verify_driver.exe");
    compile_c_tool(
        &vcvars,
        &tools_dir.join("verify_driver.c"),
        VERIFY_DRIVER_C,
        &verify_driver,
        &obj_dir.join("verify_driver"),
        &tmp_dir,
        "kernel32.lib",
        "verify_driver",
    )?;

    let fixture_dll = fixture_dir.join("fixture_original.dll");
    build_dll(
        &vcvars,
        &cfg.fixture_c,
        &fixture_dll,
        &[],
        true,
        &tmp_dir,
        "fixture_original",
    )?;
    let fixture_sha256 = sha256_file(&fixture_dll)?;

    let (dst_rust, src_cpp) = prepare_sources(cfg)?;
    let (rust_lib, rust_exe) = build_rust_core_and_cli(cfg, &dst_rust)?;

    let tc = BuiltToolchain {
        vcvars,
        job_runner,
        verify_driver,
        fixture_dll,
        fixture_sha256,
        src_cpp,
        rust_lib,
        rust_exe,
        cpp_exe: bin_dir.join("subnano-cpp.exe"),
        ultra_exe: bin_dir.join("subnano-ultra.exe"),
        bin_dir,
        obj_dir,
        tmp_dir,
    };
    build_subnano_cpp(&tc)?;
    Ok(tc)
}

fn next_store_dir(store_root: &Path, tag: &str) -> Result<PathBuf> {
    let seq = STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = store_root.join(format!("pe-bench-{}-{tag}-{seq}", std::process::id()));
    if path.exists() {
        let _ = fs::remove_dir_all(&path);
    }
    Ok(path)
}

fn binary_store_tag(binary: &Path) -> String {
    sha256_file(binary)
        .map(|h| h[..h.len().min(16)].to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn persistent_store_dir(store_root: &Path, label: &str, binary_tag: &str) -> PathBuf {
    let safe_label = safe_label_dir(label);
    let safe_tag: String = binary_tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    store_root.join(format!("pe-bench-persist-{safe_label}-{safe_tag}"))
}

/// Resolve the `--store` directory for a decompile call and whether to delete it afterwards.
///
/// When `cfg.keep_store` is `false`, returns a unique ephemeral directory to remove after the
/// call (preserving strict cold-start isolation). When `cfg.keep_store` is `true`, returns a
/// persistent directory scoped to `(label, binary_tag)` so the index cache stays warm across
/// functions and trials for the same binary build without leaking state across distinct builds.
fn resolve_store_dir(
    cfg: &BenchConfig,
    phase: &str,
    label: &str,
    binary_tag: &str,
) -> Result<(PathBuf, bool)> {
    if cfg.keep_store {
        let path = persistent_store_dir(&cfg.zword_store, label, binary_tag);
        fs::create_dir_all(&path)
            .with_context(|| format!("creating persistent store dir {}", path.display()))?;
        Ok((path, false))
    } else {
        Ok((next_store_dir(&cfg.zword_store, phase)?, true))
    }
}

fn format_vector_input(spec: &FixtureSpec) -> Result<String> {
    let mut out = String::new();
    for vec in &spec.vectors {
        match vec.args.as_slice() {
            [FixtureArgValue::Int(a)] => out.push_str(&format!("i {a}\n")),
            [FixtureArgValue::Int(a), FixtureArgValue::Int(b)] => {
                out.push_str(&format!("ii {a} {b}\n"))
            }
            [FixtureArgValue::Unsigned(a), FixtureArgValue::Unsigned(b)] => {
                out.push_str(&format!("uu {a} {b}\n"))
            }
            [FixtureArgValue::Ptr(ptr), FixtureArgValue::Int(b)] => {
                let flag = if ptr.is_some() { 1 } else { 0 };
                out.push_str(&format!("pi {flag} {b}\n"));
            }
            other => bail!("unsupported vector signature for {}: {other:?}", spec.name),
        }
    }
    Ok(out)
}

fn invoke_verify_driver(
    verify_driver: &Path,
    dll: &Path,
    spec: &FixtureSpec,
) -> Result<Vec<VectorOutput>> {
    let input = format_vector_input(spec)?;
    let mut child = Command::new(verify_driver)
        .args([&dll.display().to_string(), &spec.name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawning verify_driver for {} on {}", spec.name, dll.display()))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .with_context(|| format!("writing vectors to verify_driver for {}", spec.name))?;
    }
    let output = child
        .wait_with_output()
        .with_context(|| format!("waiting for verify_driver on {}", spec.name))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "verify_driver failed for {} on {} (status={}): {stderr}",
            spec.name,
            dll.display(),
            output.status
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut rows = Vec::with_capacity(spec.vectors.len());
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: VectorOutput = serde_json::from_str(trimmed)
            .with_context(|| format!("parsing verify_driver output line: {trimmed}"))?;
        rows.push(row);
    }
    ensure!(
        rows.len() == spec.vectors.len(),
        "verify_driver returned {} rows for {}, expected {}",
        rows.len(),
        spec.name,
        spec.vectors.len()
    );
    Ok(rows)
}

fn verify_fixture_baseline(
    verify_driver: &Path,
    fixture_dll: &Path,
    specs: &[FixtureSpec],
) -> Result<BTreeMap<String, Vec<VectorOutput>>> {
    let mut baseline = BTreeMap::new();
    for spec in specs {
        let outputs = invoke_verify_driver(verify_driver, fixture_dll, spec)?;
        for (idx, (vec, out)) in spec.vectors.iter().zip(outputs.iter()).enumerate() {
            let low32 = (out.ret & 0xFFFF_FFFF) as u32;
            ensure!(
                low32 == vec.expected_return_bits,
                "fixture_original.dll {} vector {idx} expected low32={}, got {}",
                spec.name,
                vec.expected_return_bits,
                low32
            );
            if let Some(expected_mem0) = vec.expected_mem0 {
                let got_mem0 = out.mem.first().copied();
                ensure!(
                    got_mem0 == Some(expected_mem0),
                    "fixture_original.dll {} vector {idx} expected mem[0]={expected_mem0}, got {got_mem0:?}",
                    spec.name
                );
            }
        }
        baseline.insert(spec.name.clone(), outputs);
    }
    Ok(baseline)
}

fn safe_label_dir(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn check_behavior_for_binary(
    cfg: &BenchConfig,
    tc: &BuiltToolchain,
    label: &str,
    binary: &Path,
    specs: &[FixtureSpec],
    baseline: &BTreeMap<String, Vec<VectorOutput>>,
    work_root: &Path,
) -> Result<(Vec<FunctionEvidence>, BTreeMap<String, String>)> {
    let work = work_root.join(safe_label_dir(label));
    let recomp_dir = work.join("recompiled");
    fs::create_dir_all(&recomp_dir)?;

    let mut rows = Vec::with_capacity(specs.len());
    let mut text_hashes = BTreeMap::new();

    let budget_arg = DECOMPILE_BUDGET_MS.to_string();
    let bin_tag = binary_store_tag(binary);
    for spec in specs {
        let (store, remove_store) = resolve_store_dir(cfg, "behav", label, &bin_tag)?;
        let output = Command::new(binary)
            .args([
                "decompile",
                &tc.fixture_dll.display().to_string(),
                &spec.name,
                "--text",
                "--no-pdb",
                "--budget-ms",
                &budget_arg,
                "--store",
                &store.display().to_string(),
            ])
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {label} decompile on {}", spec.name))?;
        if remove_store {
            let _ = fs::remove_dir_all(&store);
        }

        if !output.status.success() {
            let err_text = if !output.stderr.is_empty() {
                String::from_utf8_lossy(&output.stderr).into_owned()
            } else {
                String::from_utf8_lossy(&output.stdout).into_owned()
            };
            rows.push(FunctionEvidence {
                function: spec.name.clone(),
                passed: false,
                stage: Some("decompile".to_string()),
                vectors: Some(spec.vectors.len()),
                mismatches: Vec::new(),
                error: Some(err_text),
                text_sha256: None,
            });
            continue;
        }

        let text_sha = sha256_bytes(&output.stdout);
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text_hashes.insert(spec.name.clone(), text_sha.clone());
        fs::write(work.join(format!("{}.txt", spec.name)), &output.stdout)?;

        let c_src = recomp_dir.join(format!("recompiled_{}.c", spec.name));
        let wrapped = format!(
            "#include <stdint.h>\n#include <stdbool.h>\n#include <stddef.h>\n{text}\n"
        );
        fs::write(&c_src, wrapped.as_bytes())?;
        let dll = recomp_dir.join(format!("recompiled_{}.dll", spec.name));

        if let Err(err) = build_dll(
            &tc.vcvars,
            &c_src,
            &dll,
            &[spec.name.as_str()],
            false,
            &tc.tmp_dir,
            &format!("recomp-{}", spec.name),
        ) {
            rows.push(FunctionEvidence {
                function: spec.name.clone(),
                passed: false,
                stage: Some("compile".to_string()),
                vectors: Some(spec.vectors.len()),
                mismatches: Vec::new(),
                error: Some(format!("{err:#}")),
                text_sha256: Some(text_sha),
            });
            continue;
        }

        let expected_rows = baseline
            .get(&spec.name)
            .ok_or_else(|| anyhow!("missing baseline vector output for {}", spec.name))?;
        let actual_rows = match invoke_verify_driver(&tc.verify_driver, &dll, spec) {
            Ok(v) => v,
            Err(err) => {
                rows.push(FunctionEvidence {
                    function: spec.name.clone(),
                    passed: false,
                    stage: Some("compare".to_string()),
                    vectors: Some(spec.vectors.len()),
                    mismatches: vec![serde_json::json!({ "error": format!("{err:#}") })],
                    error: Some(format!("{err:#}")),
                    text_sha256: Some(text_sha),
                });
                continue;
            }
        };

        let mut mismatches = Vec::new();
        for (idx, (orig, cand)) in expected_rows.iter().zip(actual_rows.iter()).enumerate() {
            if orig != cand {
                mismatches.push(serde_json::json!({
                    "vector": idx,
                    "original": { "ret": orig.ret, "mem": orig.mem },
                    "recompiled": { "ret": cand.ret, "mem": cand.mem },
                }));
            }
        }
        rows.push(FunctionEvidence {
            function: spec.name.clone(),
            passed: mismatches.is_empty(),
            stage: Some("compare".to_string()),
            vectors: Some(spec.vectors.len()),
            mismatches,
            error: None,
            text_sha256: Some(text_sha),
        });
    }

    Ok((rows, text_hashes))
}

fn read_stderr_tail(path: &Path, max_bytes: usize) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = len > max_bytes as u64;
    if truncated {
        let start = len.saturating_sub(max_bytes as u64);
        let _ = file.seek(SeekFrom::Start(start));
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    if text.is_empty() {
        return text;
    }
    if truncated {
        format!("...[truncated, showing last {} bytes]\n{text}", buf.len())
    } else {
        text
    }
}

fn measure_many(
    cfg: &BenchConfig,
    tc: &BuiltToolchain,
    binaries: &[(String, PathBuf)],
    specs: &[FixtureSpec],
) -> Result<(Option<u64>, BTreeMap<String, BTreeMap<String, FunctionSamples>>)> {
    let total_trials = cfg.warmups + cfg.trials;
    ensure!(cfg.trials > 0, "trials must be >= 1");

    let mut all_samples: BTreeMap<String, BTreeMap<String, FunctionSamples>> = BTreeMap::new();
    for (label, _) in binaries {
        all_samples.insert(label.clone(), BTreeMap::new());
    }
    let mut observed_affinity: Option<u64> = None;
    let pin_flag = if cfg.pin_cpu { "1" } else { "0" };
    let budget_arg = DECOMPILE_BUDGET_MS.to_string();
    let timeout_arg = JOB_TIMEOUT_MS.to_string();
    let binary_tags: BTreeMap<String, String> = binaries
        .iter()
        .map(|(label, path)| (label.clone(), binary_store_tag(path)))
        .collect();

    for spec in specs {
        let mut per_label: BTreeMap<String, FunctionSamples> = binaries
            .iter()
            .map(|(label, _)| (label.clone(), FunctionSamples::default()))
            .collect();

        for trial in 0..total_trials {
            let mut order: Vec<&(String, PathBuf)> = binaries.iter().collect();
            if trial % 2 == 1 {
                order.reverse();
            }
            for (pos_idx, (label, binary)) in order.iter().enumerate() {
                let bin_tag = binary_tags
                    .get(label)
                    .map(String::as_str)
                    .unwrap_or("unknown");
                let (store, remove_store) = resolve_store_dir(cfg, "meas", label, bin_tag)?;
                let out_file = tc.tmp_dir.join(format!(
                    "stdout-{}-{}-{trial}-{pos_idx}.txt",
                    std::process::id(),
                    spec.name
                ));
                let err_file = tc.tmp_dir.join(format!(
                    "stderr-{}-{}-{trial}-{pos_idx}.txt",
                    std::process::id(),
                    spec.name
                ));
                let jr_output = Command::new(&tc.job_runner)
                    .args([
                        pin_flag,
                        &out_file.display().to_string(),
                        &err_file.display().to_string(),
                        &timeout_arg,
                        &binary.display().to_string(),
                        "decompile",
                        &tc.fixture_dll.display().to_string(),
                        &spec.name,
                        "--text",
                        "--no-pdb",
                        "--budget-ms",
                        &budget_arg,
                        "--store",
                        &store.display().to_string(),
                    ])
                    .output()
                    .with_context(|| {
                        format!("running job_runner for {label} on {}", spec.name)
                    })?;
                if remove_store {
                    let _ = fs::remove_dir_all(&store);
                }

                let child_stderr = read_stderr_tail(&err_file, STDERR_TAIL_BYTES);
                if !jr_output.status.success() {
                    let _ = fs::remove_file(&out_file);
                    let _ = fs::remove_file(&err_file);
                    let stderr = String::from_utf8_lossy(&jr_output.stderr);
                    let child_note = if child_stderr.is_empty() {
                        String::new()
                    } else {
                        format!("\nchild stderr:\n{child_stderr}")
                    };
                    bail!(
                        "job_runner failed for {label} on {} (status={}): {stderr}{child_note}",
                        spec.name,
                        jr_output.status
                    );
                }

                let json_line = String::from_utf8_lossy(&jr_output.stdout);
                let parsed: JobRunnerOutput = match serde_json::from_str(json_line.trim()) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = fs::remove_file(&out_file);
                        let _ = fs::remove_file(&err_file);
                        let child_note = if child_stderr.is_empty() {
                            String::new()
                        } else {
                            format!("\nchild stderr:\n{child_stderr}")
                        };
                        return Err(anyhow!(err)).with_context(|| {
                            format!("parsing job_runner JSON: {json_line}{child_note}")
                        });
                    }
                };
                let stdout_sha256 = sha256_file(&out_file).unwrap_or_default();
                let _ = fs::remove_file(&out_file);
                let _ = fs::remove_file(&err_file);

                if parsed.returncode != 0 {
                    let child_note = if child_stderr.is_empty() {
                        String::new()
                    } else {
                        format!("\nchild stderr:\n{child_stderr}")
                    };
                    bail!(
                        "{label} returned non-zero exit code {} on {}{child_note}",
                        parsed.returncode,
                        spec.name
                    );
                }

                if observed_affinity.is_none() && parsed.affinity != 0 {
                    observed_affinity = Some(parsed.affinity);
                }

                let is_warmup = trial < cfg.warmups;
                let rec = SampleRecord {
                    trial: trial + 1,
                    position: pos_idx + 1,
                    is_warmup,
                    wall_s: parsed.wall_s,
                    cpu_s: parsed.cpu_s,
                    peak_job_mib: parsed.peak_job_mib,
                    processes: parsed.processes,
                    returncode: parsed.returncode,
                    stdout_sha256,
                };
                let bucket = per_label.get_mut(label).expect("label initialized");
                if is_warmup {
                    bucket.warmups.push(rec);
                } else {
                    bucket.measured.push(rec);
                }
            }
        }

        for (label, samples) in per_label {
            all_samples
                .get_mut(&label)
                .expect("label initialized")
                .insert(spec.name.clone(), samples);
        }
    }

    Ok((observed_affinity, all_samples))
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

fn summarize_samples(rows: &BTreeMap<String, FunctionSamples>) -> SummaryGroup {
    let mut per_function = BTreeMap::new();
    let mut total_wall = 0.0;
    let mut total_cpu = 0.0;
    let mut max_mem = 0.0_f64;

    for (name, bucket) in rows {
        let med_wall = median(bucket.measured.iter().map(|s| s.wall_s).collect());
        let med_cpu = median(bucket.measured.iter().map(|s| s.cpu_s).collect());
        let max_peak = bucket
            .measured
            .iter()
            .map(|s| s.peak_job_mib)
            .fold(0.0_f64, f64::max);
        let med_procs = median(bucket.measured.iter().map(|s| s.processes as f64).collect());

        total_wall += med_wall;
        total_cpu += med_cpu;
        max_mem = max_mem.max(max_peak);

        per_function.insert(
            name.clone(),
            PerFunctionSummary {
                median_wall_s: med_wall,
                median_cpu_s: med_cpu,
                max_peak_job_mib: max_peak,
                median_processes: Some(med_procs),
            },
        );
    }

    SummaryGroup {
        per_function,
        total: Some(TotalSummary {
            median_total_wall_s: total_wall,
            median_total_cpu_s: total_cpu,
            max_peak_job_mib: max_mem,
        }),
    }
}

fn ratio_or_zero(num: f64, den: f64) -> f64 {
    if den > 0.0 {
        num / den
    } else if num == 0.0 {
        1.0
    } else {
        f64::INFINITY
    }
}

struct GatePassOutput {
    gate: GateResult,
    behavior_passed: BTreeMap<String, bool>,
    binary_sizes: BTreeMap<String, u64>,
    ratios: BTreeMap<String, MetricRatios>,
    samples: BTreeMap<String, BTreeMap<String, FunctionSamples>>,
}

fn execute_gate_pass(
    cfg: &BenchConfig,
    tc: &BuiltToolchain,
    specs: &[FixtureSpec],
    baseline: &BTreeMap<String, Vec<VectorOutput>>,
    binaries: &[(String, PathBuf)],
    pass_name: &str,
) -> Result<GatePassOutput> {
    let pass_work = cfg.work_dir.join("work").join(pass_name);
    if pass_work.exists() {
        let _ = fs::remove_dir_all(&pass_work);
    }
    fs::create_dir_all(&pass_work)?;

    let mut binary_info = BTreeMap::new();
    let mut binary_sizes = BTreeMap::new();
    for (label, path) in binaries {
        let size_bytes = fs::metadata(path)
            .with_context(|| format!("stat binary {}", path.display()))?
            .len();
        let sha256 = sha256_file(path)?;
        binary_sizes.insert(label.clone(), size_bytes);
        binary_info.insert(
            label.clone(),
            BinaryInfo {
                path: path.display().to_string(),
                sha256,
                size_bytes,
            },
        );
    }

    let mut behavior = BTreeMap::new();
    let mut behavior_passed = BTreeMap::new();
    let mut texts = BTreeMap::new();
    let mut passed = true;

    for (label, path) in binaries {
        let (rows, text_map) =
            check_behavior_for_binary(cfg, tc, label, path, specs, baseline, &pass_work)?;
        let ok = rows.iter().all(|r| r.passed);
        if !ok {
            passed = false;
        }
        behavior_passed.insert(label.clone(), ok);
        behavior.insert(label.clone(), BehaviorEntry::Rows(rows));
        behavior.insert(format!("{label}__passed"), BehaviorEntry::Passed(ok));
        texts.insert(label.clone(), text_map);
    }

    let orig_texts = texts.get(LABEL_ORIGINAL);
    let mut texts_identical_map = serde_json::Map::new();
    for (label, _) in binaries {
        if label == LABEL_ORIGINAL {
            continue;
        }
        let same = orig_texts.is_some() && orig_texts == texts.get(label);
        texts_identical_map.insert(label.clone(), serde_json::Value::Bool(same));
    }

    let (affinity, samples) = measure_many(cfg, tc, binaries, specs)?;
    let mut summary = BTreeMap::new();
    let mut measurements = BTreeMap::new();
    for (label, _) in binaries {
        let label_samples = samples.get(label).expect("label samples");
        summary.insert(label.clone(), summarize_samples(label_samples));
        measurements.insert(label.clone(), serde_json::to_value(label_samples)?);
    }

    let max_ratio = 1.0 + cfg.max_regression;
    let base_total = summary
        .get(LABEL_ORIGINAL)
        .and_then(|g| g.total.as_ref())
        .ok_or_else(|| anyhow!("missing original total summary"))?;
    let base_size = *binary_sizes.get(LABEL_ORIGINAL).unwrap_or(&0) as f64;

    let mut ratios = BTreeMap::new();
    let mut ratios_json_map = serde_json::Map::new();
    for (label, _) in binaries {
        if label == LABEL_ORIGINAL {
            continue;
        }
        let cand_total = summary
            .get(label)
            .and_then(|g| g.total.as_ref())
            .ok_or_else(|| anyhow!("missing total summary for {label}"))?;
        let cand_size = *binary_sizes.get(label).unwrap_or(&0) as f64;
        let r = MetricRatios {
            wall: ratio_or_zero(cand_total.median_total_wall_s, base_total.median_total_wall_s),
            cpu: ratio_or_zero(cand_total.median_total_cpu_s, base_total.median_total_cpu_s),
            memory: ratio_or_zero(cand_total.max_peak_job_mib, base_total.max_peak_job_mib),
            size: ratio_or_zero(cand_size, base_size),
        };
        let label_ok = behavior_passed.get(label).copied().unwrap_or(false)
            && r.wall <= max_ratio
            && r.cpu <= max_ratio
            && r.memory <= max_ratio;
        passed = passed && label_ok;
        ratios_json_map.insert(label.clone(), serde_json::to_value(r)?);
        ratios.insert(label.clone(), r);
    }

    let gate = GateResult {
        gate: GATE_NAME.to_string(),
        affinity,
        fixture_source: Some(cfg.fixture_c.display().to_string()),
        fixture_dll: Some(tc.fixture_dll.display().to_string()),
        fixture_sha256: Some(tc.fixture_sha256.clone()),
        binaries: binary_info,
        behavior,
        texts,
        measurements,
        summary,
        passed,
        texts_identical: Some(serde_json::Value::Object(texts_identical_map)),
        ratios: Some(serde_json::Value::Object(ratios_json_map)),
    };

    Ok(GatePassOutput {
        gate,
        behavior_passed,
        binary_sizes,
        ratios,
        samples,
    })
}

fn unescape_cpp_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(d) if d.is_ascii_digit() && d <= '7' => {
                let mut val = d.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    if let Some(&nd) = chars.peek()
                        && nd.is_ascii_digit()
                        && nd <= '7'
                    {
                        val = val * 8 + nd.to_digit(8).unwrap_or(0);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if let Some(c) = char::from_u32(val) {
                    out.push(c);
                }
            }
            Some('u') => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    if let Some(&hc) = chars.peek()
                        && hc.is_ascii_hexdigit()
                    {
                        hex.push(hc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if let Ok(val) = u32::from_str_radix(&hex, 16)
                    && let Some(c) = char::from_u32(val)
                {
                    out.push(c);
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn parse_selection_table_inc(inc_text: &str) -> BTreeMap<String, CandidateImpl> {
    let mut map = BTreeMap::new();
    for line in inc_text.lines() {
        let trimmed = line.trim();
        let Some(inner) = trimmed
            .strip_prefix("{\"")
            .and_then(|s| s.strip_suffix("},"))
        else {
            continue;
        };
        let Some((escaped_name, impl_part)) = inner.rsplit_once("\",") else {
            continue;
        };
        let impl_kind = match impl_part.trim() {
            "IMPL_ORIGINAL" => CandidateImpl::Original,
            "IMPL_RUST" => CandidateImpl::Rust,
            "IMPL_CPP" => CandidateImpl::Cpp,
            _ => continue,
        };
        let name = unescape_cpp_string_literal(escaped_name);
        map.insert(name, impl_kind);
    }
    map
}

fn build_rollback_selection(
    base: &SelectionTable,
    restored_table_inc: &str,
    reason: &str,
) -> SelectionTable {
    let restored_map = parse_selection_table_inc(restored_table_inc);
    let functions: Vec<_> = base
        .functions
        .iter()
        .map(|decision| {
            let restored_impl = restored_map
                .get(&decision.function)
                .copied()
                .unwrap_or(CandidateImpl::Original);
            if restored_impl == decision.implementation {
                decision.clone()
            } else {
                let mut updated = decision.clone();
                updated.implementation = restored_impl;
                updated.reason = reason.to_string();
                updated.metrics = None;
                updated.improvements = None;
                updated.regressions = None;
                updated
            }
        })
        .collect();
    let counts = SelectionCounts::from_decisions(&functions);
    SelectionTable {
        gate: base.gate.clone(),
        gate_sha256: base.gate_sha256.clone(),
        thresholds: base.thresholds,
        labels: base.labels.clone(),
        functions,
        counts,
    }
}

/// Run the full live 4-way Windows x86-64 PE recompile-and-benchmark pipeline.
pub fn run_four_way_gate(cfg: &BenchConfig) -> Result<FourWayReport> {
    let tc = prepare_toolchain(cfg)?;
    let specs = fixture_specs();
    let baseline = verify_fixture_baseline(&tc.verify_driver, &tc.fixture_dll, &specs)?;

    let results_dir = cfg.work_dir.join("results");
    fs::create_dir_all(&results_dir)?;

    // 1. Evidence pass: Original Zword, SubNano Rust, SubNano C++.
    let evidence_bins = vec![
        (LABEL_ORIGINAL.to_string(), cfg.zword_bin.clone()),
        (LABEL_RUST.to_string(), tc.rust_exe.clone()),
        (LABEL_CPP.to_string(), tc.cpp_exe.clone()),
    ];
    let evidence = execute_gate_pass(cfg, &tc, &specs, &baseline, &evidence_bins, "evidence")?;
    let evidence_result_json = results_dir.join("evidence-result.json");
    let evidence_str = serde_json::to_string_pretty(&evidence.gate)?;
    fs::write(&evidence_result_json, evidence_str.as_bytes())?;
    let evidence_sha = sha256_file(&evidence_result_json)?;

    // 2. Select fastest verified candidate per function and write selection_table.inc.
    let thresholds = SelectionThresholds {
        min_improvement: cfg.min_improvement,
        max_regression: cfg.max_regression,
    };
    let selection = select_implementations(
        &evidence.gate,
        &evidence_result_json.display().to_string(),
        &evidence_sha,
        thresholds,
    )?;
    let table_inc = render_selection_table_inc(&selection);
    let selection_table_inc = tc.src_cpp.join("selection_table.inc");
    let backup_table_inc = tc.src_cpp.join("selection_table.inc.bak");
    if selection_table_inc.is_file() {
        let _ = fs::copy(&selection_table_inc, &backup_table_inc);
    }
    fs::write(&selection_table_inc, table_inc.as_bytes())?;

    // 3. Build hybrid SubNano Ultra linking the freshly generated selection_table.inc.
    build_subnano_ultra(&tc)?;

    // 4. Full 4-way gate: Original Zword, SubNano Rust, SubNano C++, SubNano Ultra.
    let four_way_bins = vec![
        (LABEL_ORIGINAL.to_string(), cfg.zword_bin.clone()),
        (LABEL_RUST.to_string(), tc.rust_exe.clone()),
        (LABEL_CPP.to_string(), tc.cpp_exe.clone()),
        (LABEL_ULTRA.to_string(), tc.ultra_exe.clone()),
    ];
    let mut final_pass = execute_gate_pass(cfg, &tc, &specs, &baseline, &four_way_bins, "four-way")?;
    let mut rollback_performed = false;
    let mut effective_selection = selection;

    if !final_pass.gate.passed {
        rollback_performed = true;
        let rollback_table = if backup_table_inc.is_file() {
            fs::read_to_string(&backup_table_inc)
                .unwrap_or_else(|_| ORIGINAL_ONLY_TABLE_INC.to_string())
        } else {
            ORIGINAL_ONLY_TABLE_INC.to_string()
        };
        fs::write(&selection_table_inc, rollback_table.as_bytes())?;
        effective_selection = build_rollback_selection(
            &effective_selection,
            &rollback_table,
            "rolled back after four-way gate failed",
        );
        let rollback_json = serde_json::json!({
            "trigger": "four-way gate failed",
            "selection_restored": true,
            "restored_counts": effective_selection.counts,
            "previous_result": results_dir.join("result.json").display().to_string(),
        });
        fs::write(
            results_dir.join("rollback.json"),
            serde_json::to_string_pretty(&rollback_json)?,
        )?;
        build_subnano_ultra(&tc)?;
        final_pass = execute_gate_pass(cfg, &tc, &specs, &baseline, &four_way_bins, "four-way-rollback")?;
    }

    let result_json = results_dir.join("result.json");
    let result_str = serde_json::to_string_pretty(&final_pass.gate)?;
    fs::write(&result_json, result_str.as_bytes())?;

    let artifacts = persist_gate_artifacts(&results_dir, &final_pass.gate, &effective_selection)?;

    Ok(FourWayReport {
        fixture_dll: tc.fixture_dll,
        fixture_sha256: tc.fixture_sha256,
        affinity: final_pass.gate.affinity,
        passed: final_pass.gate.passed,
        rollback_performed,
        binary_sizes: final_pass.binary_sizes,
        behavior_passed: final_pass.behavior_passed,
        medians: final_pass.gate.summary,
        ratios: final_pass.ratios,
        selection: effective_selection,
        artifacts,
        samples: final_pass.samples,
        result_json,
        evidence_result_json,
        selection_table_inc: results_dir.join("selection_table.inc"),
    })
}

/// CLI entrypoint supporting:
/// `pe-bench run --work <dir> [--trials <n>] [--warmups <n>] [--zword <path>] [--store <dir>] [--subnano <dir>] [--fixture <path>] [--no-pin-cpu] [--keep-store] [--min-improvement <f64>] [--max-regression <f64>]`
pub fn run_pe_bench_cli(args: &[String]) -> Result<String> {
    let mut slice = args;
    if slice.first().is_some_and(|s| s == "pe-bench") {
        slice = &slice[1..];
    }
    let Some(cmd) = slice.first() else {
        bail!("usage: pe-bench run --work <dir> [--trials <n>] [--warmups <n>]");
    };
    if cmd == "--help" || cmd == "-h" {
        return Ok("usage: pe-bench run --work <dir> [--trials <n>] [--warmups <n>] [--zword <path>] [--store <dir>] [--subnano <dir>] [--fixture <path>] [--no-pin-cpu] [--keep-store] [--min-improvement <f64>] [--max-regression <f64>]".to_string());
    }
    ensure!(
        cmd == "run",
        "unknown pe-bench subcommand '{cmd}'; expected 'run'"
    );

    let mut cfg = BenchConfig::default();
    let mut saw_work = false;
    let mut i = 1;
    while i < slice.len() {
        match slice[i].as_str() {
            "--work" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --work"))?;
                cfg.work_dir = PathBuf::from(v);
                saw_work = true;
            }
            "--trials" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --trials"))?;
                cfg.trials = v.parse::<usize>().context("invalid --trials integer")?;
            }
            "--warmups" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --warmups"))?;
                cfg.warmups = v.parse::<usize>().context("invalid --warmups integer")?;
            }
            "--zword" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --zword"))?;
                cfg.zword_bin = PathBuf::from(v);
            }
            "--store" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --store"))?;
                cfg.zword_store = PathBuf::from(v);
            }
            "--subnano" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --subnano"))?;
                cfg.subnano_dir = PathBuf::from(v);
            }
            "--fixture" => {
                i += 1;
                let v = slice.get(i).ok_or_else(|| anyhow!("missing value for --fixture"))?;
                cfg.fixture_c = PathBuf::from(v);
            }
            "--min-improvement" => {
                i += 1;
                let v = slice
                    .get(i)
                    .ok_or_else(|| anyhow!("missing value for --min-improvement"))?;
                cfg.min_improvement = v
                    .parse::<f64>()
                    .context("invalid --min-improvement float")?;
            }
            "--max-regression" => {
                i += 1;
                let v = slice
                    .get(i)
                    .ok_or_else(|| anyhow!("missing value for --max-regression"))?;
                cfg.max_regression = v.parse::<f64>().context("invalid --max-regression float")?;
            }
            "--no-pin-cpu" => {
                cfg.pin_cpu = false;
            }
            "--keep-store" => {
                cfg.keep_store = true;
            }
            other => bail!("unknown pe-bench flag '{other}'"),
        }
        i += 1;
    }

    ensure!(saw_work, "missing required flag --work <dir>");
    let report = run_four_way_gate(&cfg)?;
    serde_json::to_string_pretty(&report).context("serializing FourWayReport")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_handles_odd_and_even_and_empty() {
        assert_eq!(median(vec![]), 0.0);
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![10.0, 2.0, 4.0, 6.0]), 5.0);
    }

    #[test]
    fn escapes_c_string_paths() {
        assert_eq!(
            escape_c_string_literal(r#"C:\Users\G4mer\Desktop\RE\"zword".exe"#),
            r#"C:\\Users\\G4mer\\Desktop\\RE\\\"zword\".exe"#
        );
    }

    #[test]
    fn formats_all_33_fixture_vectors() {
        let specs = fixture_specs();
        let total_vectors: usize = specs.iter().map(|s| s.vectors.len()).sum();
        assert_eq!(specs.len(), 6);
        assert_eq!(total_vectors, 33);
        for spec in &specs {
            let text = format_vector_input(spec).expect("format vectors");
            assert_eq!(text.lines().count(), spec.vectors.len());
        }
    }

    #[test]
    fn cli_rejects_missing_work_and_unknown_flag() {
        let err = run_pe_bench_cli(&["pe-bench".into(), "run".into()]).unwrap_err();
        assert!(err.to_string().contains("--work"));
        let err2 = run_pe_bench_cli(&[
            "pe-bench".into(),
            "run".into(),
            "--work".into(),
            "x".into(),
            "--bogus".into(),
        ])
        .unwrap_err();
        assert!(err2.to_string().contains("--bogus"));
        let help = run_pe_bench_cli(&["pe-bench".into(), "--help".into()]).unwrap();
        assert!(help.contains("pe-bench run --work"));
    }

    #[test]
    fn ratio_or_zero_guards_zero_baseline() {
        assert_eq!(ratio_or_zero(0.0, 0.0), 1.0);
        assert!(ratio_or_zero(1.0, 0.0).is_infinite());
        assert!((ratio_or_zero(2.5, 5.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn summarizes_samples_with_median_and_max_memory() {
        let mut rows = BTreeMap::new();
        rows.insert(
            "zAdd".to_string(),
            FunctionSamples {
                warmups: vec![SampleRecord {
                    trial: 1,
                    position: 1,
                    is_warmup: true,
                    wall_s: 9.0,
                    cpu_s: 9.0,
                    peak_job_mib: 99.0,
                    processes: 5,
                    returncode: 0,
                    stdout_sha256: "warm".into(),
                }],
                measured: vec![
                    SampleRecord {
                        trial: 2,
                        position: 1,
                        is_warmup: false,
                        wall_s: 0.03,
                        cpu_s: 0.02,
                        peak_job_mib: 3.0,
                        processes: 1,
                        returncode: 0,
                        stdout_sha256: "a".into(),
                    },
                    SampleRecord {
                        trial: 3,
                        position: 2,
                        is_warmup: false,
                        wall_s: 0.01,
                        cpu_s: 0.01,
                        peak_job_mib: 4.5,
                        processes: 1,
                        returncode: 0,
                        stdout_sha256: "b".into(),
                    },
                    SampleRecord {
                        trial: 4,
                        position: 1,
                        is_warmup: false,
                        wall_s: 0.02,
                        cpu_s: 0.015,
                        peak_job_mib: 3.5,
                        processes: 2,
                        returncode: 0,
                        stdout_sha256: "c".into(),
                    },
                ],
            },
        );
        let group = summarize_samples(&rows);
        let pf = group.per_function.get("zAdd").unwrap();
        assert!((pf.median_wall_s - 0.02).abs() < 1e-12);
        assert!((pf.median_cpu_s - 0.015).abs() < 1e-12);
        assert!((pf.max_peak_job_mib - 4.5).abs() < 1e-12);
        assert!((pf.median_processes.unwrap() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn rollback_selection_matches_restored_table() {
        let base = SelectionTable {
            gate: "evidence.json".to_string(),
            gate_sha256: "11".repeat(32),
            thresholds: SelectionThresholds::default(),
            labels: crate::pe_gate::SelectionLabels::default(),
            functions: vec![
                crate::pe_gate::SelectionDecision {
                    function: "zAdd".to_string(),
                    implementation: CandidateImpl::Rust,
                    reason: "fastest verified candidate".to_string(),
                    metrics: Some(crate::pe_gate::CandidateMetrics {
                        wall_s: 0.1,
                        cpu_s: 0.1,
                        peak_mib: 4.0,
                    }),
                    improvements: None,
                    regressions: None,
                    original_metrics: Some(crate::pe_gate::CandidateMetrics {
                        wall_s: 0.5,
                        cpu_s: 0.5,
                        peak_mib: 8.0,
                    }),
                    rejected: None,
                },
                crate::pe_gate::SelectionDecision {
                    function: "zMix".to_string(),
                    implementation: CandidateImpl::Cpp,
                    reason: "fastest verified candidate".to_string(),
                    metrics: Some(crate::pe_gate::CandidateMetrics {
                        wall_s: 0.2,
                        cpu_s: 0.2,
                        peak_mib: 5.0,
                    }),
                    improvements: None,
                    regressions: None,
                    original_metrics: None,
                    rejected: None,
                },
            ],
            counts: SelectionCounts {
                original: 0,
                rust: 1,
                cpp: 1,
            },
        };

        // Original-only fallback table rolls every function back to Original.
        let orig_only = build_rollback_selection(&base, ORIGINAL_ONLY_TABLE_INC, "rolled back");
        assert_eq!(orig_only.counts, SelectionCounts { original: 2, rust: 0, cpp: 0 });
        assert!(orig_only.functions.iter().all(|f| f.implementation == CandidateImpl::Original));
        assert!(orig_only.functions.iter().all(|f| f.metrics.is_none()));
        assert!(orig_only.functions.iter().all(|f| f.reason == "rolled back"));

        // Partial backup table keeps backed-up entries and falls back absent ones to Original.
        let backup = "static const SelectionEntry SELECTION[] = {\n    {\"zAdd\", IMPL_RUST},\n    {nullptr, IMPL_ORIGINAL}\n};\n";
        let partial = build_rollback_selection(&base, backup, "rolled back");
        assert_eq!(partial.counts, SelectionCounts { original: 1, rust: 1, cpp: 0 });
        assert_eq!(partial.functions[0].implementation, CandidateImpl::Rust);
        assert!(partial.functions[0].metrics.is_some());
        assert_eq!(partial.functions[1].implementation, CandidateImpl::Original);
        assert!(partial.functions[1].metrics.is_none());
    }

    #[test]
    fn read_stderr_tail_truncates_large_files() {
        let tmp = std::env::temp_dir().join(format!("pe-bench-stderr-tail-{}.txt", std::process::id()));
        let mut data = "A".repeat(100);
        data.push_str("TAIL_MARKER");
        fs::write(&tmp, data.as_bytes()).unwrap();
        let tail = read_stderr_tail(&tmp, 32);
        let _ = fs::remove_file(&tmp);
        assert!(tail.contains("truncated"));
        assert!(tail.ends_with("TAIL_MARKER"));
    }

    #[test]
    fn contains_zero_unsafe_keyword_in_source() {
        let src = include_str!("pe_bench.rs");
        // Verify this file itself contains no unsafe Rust token outside this test assertion.
        let needle = concat!("un", "safe");
        let code_only = src.split("#[cfg(test)]").next().unwrap_or(src);
        let code_lines: Vec<&str> = code_only
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        assert!(
            !code_lines.iter().any(|l| l.contains(needle)),
            "unexpected unsafe token in pe_bench.rs"
        );
    }

    #[test]
    fn validate_bat_path_and_script_hardening() {
        let tricky = Path::new(r"C:\Users\a & b (c) !d! %e% ^f\tool.exe");
        validate_bat_path(tricky).expect("tricky path without quotes/newlines allowed");
        assert!(validate_bat_path(Path::new("C:\\bad\"quote\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\nline\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\rline\\a.c")).is_err());
        assert!(validate_bat_path(Path::new("C:\\bad\0nul\\a.c")).is_err());

        let script = build_msvc_batch_script("cl /nologo \"%SUBNANO_SRC%\"").expect("build script");
        assert!(script.contains("setlocal DisableDelayedExpansion"));
        assert!(script.contains("call \"%%SUBNANO_VCVARS%%\" >nul"));
        assert!(script.contains("%SUBNANO_SRC%"));
        assert!(build_msvc_batch_script("cl\r\necho injected").is_err());
        assert!(build_msvc_batch_script("cl\necho injected").is_err());
        assert!(build_msvc_batch_script("cl\0bad").is_err());

        let tmp = std::env::temp_dir().join(format!("pe-bench-bat-guard-{}", std::process::id()));
        let bad_vcvars = Path::new("C:\\evil\"&calc\\vcvars64.bat");
        let err = run_msvc_batch(bad_vcvars, "cl /nologo", &[], &tmp, &tmp, "test").unwrap_err();
        assert!(err.to_string().contains("disallowed for Windows batch"));
        let env_err = run_msvc_batch(
            Path::new(r"C:\ok\vcvars64.bat"),
            "cl /nologo \"%SUBNANO_SRC%\"",
            &[("SUBNANO_SRC", "C:\\bad\"quote\\x.c".to_string())],
            &tmp,
            &tmp,
            "test",
        )
        .unwrap_err();
        assert!(env_err.to_string().contains("SUBNANO_SRC"));
    }

    #[test]
    fn resolve_store_dir_honors_keep_store_and_isolates_builds() {
        let root = std::env::temp_dir().join(format!("pe-bench-store-opt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let mut cfg = BenchConfig::new(&root);
        cfg.zword_store = root.join("store");
        assert!(!cfg.keep_store);

        let (ephem1, rem1) = resolve_store_dir(&cfg, "meas", LABEL_CPP, "aaaa1111").unwrap();
        let (ephem2, rem2) = resolve_store_dir(&cfg, "meas", LABEL_CPP, "aaaa1111").unwrap();
        assert!(rem1 && rem2);
        assert_ne!(ephem1, ephem2);

        cfg.keep_store = true;
        let (warm1, keep1) = resolve_store_dir(&cfg, "meas", LABEL_CPP, "aaaa1111").unwrap();
        let (warm2, keep2) = resolve_store_dir(&cfg, "meas", LABEL_CPP, "aaaa1111").unwrap();
        let (other_build, keep3) = resolve_store_dir(&cfg, "meas", LABEL_CPP, "bbbb2222").unwrap();
        let (other_label, keep4) = resolve_store_dir(&cfg, "meas", LABEL_ULTRA, "aaaa1111").unwrap();
        assert!(!keep1 && !keep2 && !keep3 && !keep4);
        assert_eq!(warm1, warm2);
        assert!(warm1.is_dir());
        assert_ne!(warm1, other_build);
        assert_ne!(warm1, other_label);

        let _ = fs::remove_dir_all(&root);
    }
}
