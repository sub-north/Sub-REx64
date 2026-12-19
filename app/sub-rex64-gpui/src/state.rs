//! Pure-Rust live data model for `sub-nano-rust serve-run` (`run.json` + `commands.jsonl`)
//! and live PC telemetry (CPU / RAM / Disk / GPU / VRAM / Temp).
//!
//! Zero `unsafe`. Zero hardcoded binary paths, cluster names, or default agents.
//! Every star, badge, count, and progress bar segment comes straight from `run.json`.

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const RUN_FILE: &str = "run.json";
pub const COMMANDS_FILE: &str = "commands.jsonl";
pub const AGENTS_FILE: &str = "agents.json";

// ---------------------------------------------------------------------------
// Live PC telemetry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PcTelemetry {
    pub logical_threads: usize,
    pub cpu_percent: Option<f64>,
    pub ram_used_gb: Option<f64>,
    pub ram_total_gb: Option<f64>,
    pub disk_drive: Option<String>,
    pub disk_free_gb: Option<f64>,
    pub disk_total_gb: Option<f64>,
    pub gpu_name: Option<String>,
    pub gpu_percent: Option<f64>,
    pub gpu_temp_c: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
}

impl PcTelemetry {
    pub fn ram_pct(&self) -> Option<f64> {
        match (self.ram_used_gb, self.ram_total_gb) {
            (Some(u), Some(t)) if t > 0.0 => Some(((u / t) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        }
    }

    pub fn vram_pct(&self) -> Option<f64> {
        match (self.vram_used_gb, self.vram_total_gb) {
            (Some(u), Some(t)) if t > 0.0 => Some(((u / t) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        }
    }

    pub fn disk_used_pct(&self) -> Option<f64> {
        match (self.disk_free_gb, self.disk_total_gb) {
            (Some(f), Some(t)) if t > 0.0 => Some((((t - f).max(0.0) / t) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        }
    }

    pub fn detect() -> Self {
        let mut out = Self {
            logical_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            ..Self::default()
        };
        #[cfg(windows)]
        {
            let script = "$os=Get-CimInstance Win32_OperatingSystem; \
                          $cpu=(Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average; \
                          $d=Get-CimInstance Win32_LogicalDisk -Filter \"DeviceID='C:'\"; \
                          Write-Output \"$cpu|$($os.TotalVisibleMemorySize)|$($os.FreePhysicalMemory)|C:|$($d.FreeSpace)|$($d.Size)\"";
            if let Some(text) = run_quiet(
                "powershell",
                &["-NoProfile", "-NonInteractive", "-Command", script],
            ) {
                parse_system_line(
                    text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(""),
                    &mut out,
                );
            }
            if let Some(text) = run_quiet(
                "nvidia-smi",
                &[
                    "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
                    "--format=csv,noheader,nounits",
                ],
            ) {
                parse_nvidia_line(
                    text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""),
                    &mut out,
                );
            }
        }
        out
    }
}

#[cfg(windows)]
fn run_quiet(bin: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("n/a") || t.contains("Not Supported") {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_system_line(line: &str, out: &mut PcTelemetry) {
    let p: Vec<&str> = line.trim().split('|').collect();
    if p.len() >= 3 {
        out.cpu_percent = parse_num(p[0]).map(|v| v.clamp(0.0, 100.0));
        if let (Some(total_kb), Some(free_kb)) = (parse_num(p[1]), parse_num(p[2]))
            && total_kb > 0.0
        {
            let total_gb = total_kb / (1024.0 * 1024.0);
            let used_gb = ((total_kb - free_kb).max(0.0)) / (1024.0 * 1024.0);
            out.ram_total_gb = Some((total_gb * 100.0).round() / 100.0);
            out.ram_used_gb = Some((used_gb * 100.0).round() / 100.0);
        }
    }
    if p.len() >= 6 {
        let drive = p[3].trim();
        if !drive.is_empty() {
            out.disk_drive = Some(drive.to_string());
        }
        if let (Some(free_b), Some(total_b)) = (parse_num(p[4]), parse_num(p[5]))
            && total_b > 0.0
        {
            let gib = 1024.0 * 1024.0 * 1024.0;
            out.disk_free_gb = Some(((free_b / gib) * 10.0).round() / 10.0);
            out.disk_total_gb = Some(((total_b / gib) * 10.0).round() / 10.0);
        }
    }
}

fn parse_nvidia_line(line: &str, out: &mut PcTelemetry) {
    let p: Vec<&str> = line.trim().split(',').collect();
    if p.len() < 5 {
        return;
    }
    let name = p[0].trim();
    if !name.is_empty() {
        out.gpu_name = Some(name.to_string());
    }
    out.gpu_percent = parse_num(p[1]).map(|v| v.clamp(0.0, 100.0));
    if let (Some(used_mib), Some(total_mib)) = (parse_num(p[2]), parse_num(p[3]))
        && total_mib > 0.0
    {
        out.vram_used_gb = Some(((used_mib / 1024.0) * 100.0).round() / 100.0);
        out.vram_total_gb = Some(((total_mib / 1024.0) * 100.0).round() / 100.0);
    }
    out.gpu_temp_c = parse_num(p[4]).map(|v| (v * 10.0).round() / 10.0);
}

// ---------------------------------------------------------------------------
// Exact mirror of `sub_nano_rust::run_control` schema (v1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Discovered,
    Selected,
    Decompiled,
    Frozen,
    Rewritten,
    Verified,
    Delivered,
    Failed,
    CannotVerify,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Discovered => "Discovered",
            Stage::Selected => "Selected",
            Stage::Decompiled => "Decompiled",
            Stage::Frozen => "Frozen",
            Stage::Rewritten => "Rewritten",
            Stage::Verified => "Verified",
            Stage::Delivered => "Delivered",
            Stage::Failed => "Failed",
            Stage::CannotVerify => "Cannot verify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Decompile,
    FreezeChecks,
    Rewrite,
    Verify,
    Deliver,
    All,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Decompile => "Decompile",
            Action::FreezeChecks => "Freeze checks",
            Action::Rewrite => "Rewrite",
            Action::Verify => "Verify",
            Action::Deliver => "Deliver",
            Action::All => "Run all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Idle,
    Queued,
    Working,
    Blocked,
}

impl NodeStatus {
    pub fn label(self) -> &'static str {
        match self {
            NodeStatus::Idle => "idle",
            NodeStatus::Queued => "queued",
            NodeStatus::Working => "working",
            NodeStatus::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Blocked,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_active(self) -> bool {
        matches!(self, TaskState::Queued | TaskState::Blocked | TaskState::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskState::Queued => "queued",
            TaskState::Blocked => "blocked",
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifacts {
    pub decompile: Option<String>,
    #[serde(default)]
    pub frozen_checks: Option<String>,
    pub rewrite: Option<String>,
    pub verify_log: Option<String>,
    pub delivered: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunNode {
    pub id: String,
    pub parent: Option<String>,
    pub label: String,
    #[serde(default)]
    pub addr: Option<String>,
    #[serde(default)]
    pub binary_path: Option<String>,
    pub is_target: bool,
    pub stage: Stage,
    pub status: NodeStatus,
    #[serde(default)]
    pub decompiled: bool,
    #[serde(default)]
    pub checks_frozen: bool,
    #[serde(default)]
    pub rewritten: bool,
    #[serde(default)]
    pub attempts: u32,
    pub last_error: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub tests_passed: u32,
    #[serde(default)]
    pub tests_total: u32,
    #[serde(default)]
    pub claimed_by: Option<String>,
    #[serde(default)]
    pub verified_result: Option<String>,
    #[serde(default)]
    pub callers: Vec<String>,
    #[serde(default)]
    pub callees: Vec<String>,
    #[serde(default)]
    pub artifacts: Artifacts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTask {
    pub id: String,
    pub target: String,
    pub action: Action,
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub chain: bool,
    pub state: TaskState,
    pub attempt: u32,
    pub note: Option<String>,
    pub worker: Option<usize>,
    pub agent_in_use: Option<String>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    #[serde(default)]
    pub repair_log: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunWorker {
    pub slot: usize,
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub task: Option<String>,
    pub target: Option<String>,
    pub action: Option<Action>,
    pub agent_in_use: Option<String>,
    pub started_at: Option<String>,
    #[serde(default)]
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSpec {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub model_args: Vec<String>,
    #[serde(default)]
    pub effort_args: Vec<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub effort_levels: Vec<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PipelineMode {
    #[default]
    IsolatedWall,
    SinglePass,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSettings {
    pub workers: usize,
    pub retry_limit: u32,
    pub agent_timeout_s: u64,
    pub verify_timeout_s: u64,
    #[serde(default)]
    pub pipeline_mode: PipelineMode,
    #[serde(default = "default_true")]
    pub leaf_first: bool,
    #[serde(default = "default_true")]
    pub verify_enabled: bool,
    #[serde(default = "default_true")]
    pub berry_guard: bool,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            workers: 1,
            retry_limit: 3,
            agent_timeout_s: 600,
            verify_timeout_s: 180,
            pipeline_mode: PipelineMode::IsolatedWall,
            leaf_first: true,
            verify_enabled: true,
            berry_guard: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunEvent {
    pub time: String,
    pub message: String,
    pub target: Option<String>,
    pub worker: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunCounts {
    pub total_targets: usize,
    #[serde(default)]
    pub discovered: usize,
    pub selected: usize,
    #[serde(default)]
    pub decompiled: usize,
    pub frozen: usize,
    pub rewritten: usize,
    pub verified: usize,
    pub delivered: usize,
    pub failed: usize,
    pub cannot_verify: usize,
    pub working: usize,
    pub queued: usize,
    pub blocked: usize,
    pub workers_busy: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunState {
    pub schema_version: u32,
    pub run_id: String,
    pub title: String,
    pub binary: String,
    pub created_at: String,
    pub updated_at: String,
    pub live: bool,
    pub paused: bool,
    pub stopping: bool,
    pub settings: RunSettings,
    pub agents: Vec<AgentSpec>,
    pub workers: Vec<RunWorker>,
    pub nodes: Vec<RunNode>,
    pub tasks: Vec<RunTask>,
    pub counts: RunCounts,
    pub events: Vec<RunEvent>,
    #[serde(default)]
    pub commands_offset: u64,
    #[serde(default)]
    pub next_task_seq: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlCommand {
    Queue {
        targets: Vec<String>,
        action: Action,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    Sweep {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        limit: usize,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        binary: Option<String>,
    },
    SetWorkers {
        count: usize,
    },
    SetWorkerAgent {
        slot: usize,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    SetRetryLimit {
        value: u32,
    },
    SetPipelineOptions {
        #[serde(default)]
        pipeline_mode: Option<PipelineMode>,
        #[serde(default)]
        leaf_first: Option<bool>,
        #[serde(default)]
        verify_enabled: Option<bool>,
        #[serde(default)]
        berry_guard: Option<bool>,
    },
    Pause,
    Resume,
    Cancel {
        task: String,
    },
    CancelAll,
    Stop,
}

// ---------------------------------------------------------------------------
// Star rendering model (1-to-1 with Nanolize key + Working=orange)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StarState {
    Working,
    Discovered,
    Selected,
    Decompiled,
    Frozen,
    Rewritten,
    Verified,
    Delivered,
    Failed,
    CannotVerify,
    Group,
}

impl StarState {
    pub fn from_node(node: &RunNode) -> Self {
        if !node.is_target {
            return StarState::Group;
        }
        if node.status == NodeStatus::Working {
            return StarState::Working;
        }
        match node.stage {
            Stage::Discovered => StarState::Discovered,
            Stage::Selected => StarState::Selected,
            Stage::Decompiled => StarState::Decompiled,
            Stage::Frozen => StarState::Frozen,
            Stage::Rewritten => StarState::Rewritten,
            Stage::Verified => StarState::Verified,
            Stage::Delivered => StarState::Delivered,
            Stage::Failed => StarState::Failed,
            Stage::CannotVerify => StarState::CannotVerify,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StarState::Working => "Working",
            StarState::Discovered => "Discovered",
            StarState::Selected => "Selected",
            StarState::Decompiled => "Decompiled",
            StarState::Frozen => "Frozen",
            StarState::Rewritten => "Rewritten",
            StarState::Verified => "Verified",
            StarState::Delivered => "Delivered",
            StarState::Failed => "Failed",
            StarState::CannotVerify => "Cannot verify",
            StarState::Group => "Group",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SkyNode {
    pub id: String,
    pub parent: Option<String>,
    pub cluster: String,
    pub label: String,
    pub addr: Option<String>,
    pub is_leaf: bool,
    pub stage: Stage,
    pub status: NodeStatus,
    pub state: StarState,
    /// Subtle outer ring for parent group hubs (never turns the hub solid green/red).
    pub ring_state: Option<StarState>,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub note: Option<String>,
    pub tests_passed: u32,
    pub tests_total: u32,
    pub claimed_by: Option<String>,
    pub verified_result: Option<String>,
    pub callers: Vec<String>,
    pub callees: Vec<String>,
    pub artifacts: Artifacts,
    pub child_count: usize,
}

/// Builds the renderable starfield nodes strictly from `run.json`.
pub fn build_sky_nodes(run: &RunState) -> Vec<SkyNode> {
    let by_id: BTreeMap<&str, &RunNode> = run.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut children_by_parent: BTreeMap<&str, Vec<&RunNode>> = BTreeMap::new();
    for n in &run.nodes {
        if let Some(pid) = n.parent.as_deref() {
            children_by_parent.entry(pid).or_default().push(n);
        }
    }

    // Generic cluster name = label of depth-1 ancestor (zero hardcoded names).
    let cluster_of = |node: &RunNode| -> String {
        let mut cur = node;
        let mut last = node;
        let mut seen = BTreeSet::new();
        while let Some(pid) = cur.parent.as_deref() {
            if !seen.insert(pid) {
                break;
            }
            let Some(&p) = by_id.get(pid) else {
                break;
            };
            last = cur;
            cur = p;
        }
        if cur.id == last.id {
            cur.label.clone()
        } else {
            last.label.clone()
        }
    };

    // Collect descendant targets for a group's subtle ring color.
    fn collect_targets<'a>(
        id: &'a str,
        children_by_parent: &BTreeMap<&'a str, Vec<&'a RunNode>>,
        out: &mut Vec<&'a RunNode>,
        seen: &mut BTreeSet<&'a str>,
    ) {
        if !seen.insert(id) {
            return;
        }
        if let Some(kids) = children_by_parent.get(id) {
            for &k in kids {
                if k.is_target {
                    out.push(k);
                } else {
                    collect_targets(k.id.as_str(), children_by_parent, out, seen);
                }
            }
        }
    }

    run.nodes
        .iter()
        .map(|n| {
            let state = StarState::from_node(n);
            let mut ring_state = None;
            let mut child_count = 0usize;
            if !n.is_target {
                let mut desc = Vec::new();
                let mut seen = BTreeSet::new();
                collect_targets(n.id.as_str(), &children_by_parent, &mut desc, &mut seen);
                child_count = desc.len();
                // Group hubs stay visually neutral — only pulse orange if a child is actively working right now.
                ring_state = if desc.iter().any(|c| c.status == NodeStatus::Working) {
                    Some(StarState::Working)
                } else {
                    None
                };
            } else if n.stage == Stage::Delivered {
                ring_state = Some(StarState::Delivered);
            } else if n.status == NodeStatus::Queued {
                ring_state = Some(StarState::Working);
            }
            SkyNode {
                id: n.id.clone(),
                parent: n.parent.clone(),
                cluster: cluster_of(n),
                label: n.label.clone(),
                addr: n.addr.clone(),
                is_leaf: n.is_target,
                stage: n.stage,
                status: n.status,
                state,
                ring_state,
                attempts: n.attempts,
                last_error: n.last_error.clone(),
                note: n.note.clone(),
                tests_passed: n.tests_passed,
                tests_total: n.tests_total,
                claimed_by: n.claimed_by.clone(),
                verified_result: n.verified_result.clone(),
                callers: n.callers.clone(),
                callees: n.callees.clone(),
                artifacts: n.artifacts.clone(),
                child_count,
            }
        })
        .collect()
}

/// Returns all target node IDs under a group hub (or `[id]` if it's already a target).
pub fn target_ids_for_node(nodes: &[SkyNode], node_id: &str) -> Vec<String> {
    let Some(node) = nodes.iter().find(|n| n.id == node_id) else {
        return Vec::new();
    };
    if node.is_leaf {
        return vec![node.id.clone()];
    }
    let mut children: BTreeMap<&str, Vec<&SkyNode>> = BTreeMap::new();
    for n in nodes {
        if let Some(pid) = n.parent.as_deref() {
            children.entry(pid).or_default().push(n);
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![node_id];
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if let Some(kids) = children.get(cur) {
            for &k in kids {
                if k.is_leaf {
                    out.push(k.id.clone());
                } else {
                    stack.push(k.id.as_str());
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Transitively expands `initial` target IDs along `callees` edges (for `[Include Dependencies ✓]`).
pub fn expand_with_dependencies(nodes: &[SkyNode], initial: &[String]) -> Vec<String> {
    let by_id: BTreeMap<&str, &SkyNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = initial.to_vec();
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(n) = by_id.get(cur.as_str()) {
            for dep in &n.callees {
                if by_id.contains_key(dep.as_str()) && !visited.contains(dep) {
                    stack.push(dep.clone());
                }
            }
        }
    }
    visited.into_iter().collect()
}

/// Returns `(leaf_count, caller_count)` within `selected`: a target is a leaf if none of
/// its `callees` are also inside `selected`.
pub fn subtree_leaf_caller_counts(nodes: &[SkyNode], selected: &BTreeSet<String>) -> (usize, usize) {
    let mut leaves = 0usize;
    let mut callers = 0usize;
    for n in nodes {
        if !selected.contains(&n.id) {
            continue;
        }
        let has_selected_callee = n.callees.iter().any(|c| selected.contains(c));
        if has_selected_callee {
            callers += 1;
        } else {
            leaves += 1;
        }
    }
    (leaves, callers)
}

/// Progress percentage straight from `RunCounts`: verified + delivered / total_targets.
pub fn verified_pct(c: &RunCounts) -> u32 {
    if c.total_targets == 0 {
        return 0;
    }
    (((c.verified + c.delivered) as f64 / c.total_targets as f64) * 100.0).round() as u32
}

// ---------------------------------------------------------------------------
// Workspace discovery, run listing, artifact reading, controller IPC
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RunSummary {
    pub dir: PathBuf,
    pub name: String,
    pub title: String,
    pub updated_at: String,
    pub live: bool,
    pub total_targets: usize,
    pub verified: usize,
    pub delivered: usize,
}

pub fn discover_workspace_root() -> PathBuf {
    let candidates = [
        std::env::current_dir().ok(),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.ancestors().nth(4).map(Path::to_path_buf)),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.ancestors().nth(5).map(Path::to_path_buf)),
    ];
    for c in candidates.into_iter().flatten() {
        if c.join("outputs").join("runs").is_dir() || c.join(AGENTS_FILE).is_file() {
            return c;
        }
        if let Some(anc) = c
            .ancestors()
            .find(|a| a.join("outputs").join("runs").is_dir() || a.join(AGENTS_FILE).is_file())
        {
            return anc.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn find_engine_binary(root: &Path) -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "sub-nano-rust.exe"
    } else {
        "sub-nano-rust"
    };
    let mut candidates = Vec::new();
    // 1. Portable release zip: `sub-nano-rust.exe` sitting right next to `sub-rex64-gpui.exe`
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(bin_name));
    }
    // 2. Cloned `Sub-REx64` repo layout (`rust/target/release`)
    candidates.push(root.join("rust").join("target").join("release").join(bin_name));
    candidates.push(root.join("rust").join("target").join("debug").join(bin_name));
    // 3. Multi-repo workspace layout (`repos/sub-nano-rust/rust/target/release`)
    candidates.push(
        root.join("repos")
            .join("sub-nano-rust")
            .join("rust")
            .join("target")
            .join("release")
            .join(bin_name),
    );
    candidates.push(
        root.join("repos")
            .join("sub-nano-rust")
            .join("rust")
            .join("target")
            .join("debug")
            .join(bin_name),
    );
    candidates.into_iter().find(|p| p.is_file())
}

pub fn list_runs(root: &Path) -> Vec<RunSummary> {
    let runs_dir = root.join("outputs").join("runs");
    let Ok(entries) = fs::read_dir(&runs_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let run_path = dir.join(RUN_FILE);
        if !run_path.is_file() {
            continue;
        }
        if let Ok(run) = load_run(&dir) {
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("run")
                .to_string();
            out.push(RunSummary {
                dir,
                name,
                title: run.title,
                updated_at: run.updated_at,
                live: run.live,
                total_targets: run.counts.total_targets,
                verified: run.counts.verified,
                delivered: run.counts.delivered,
            });
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.name.cmp(&b.name)));
    out
}

pub fn load_run(run_dir: &Path) -> Result<RunState> {
    let path = run_dir.join(RUN_FILE);
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let mut state: RunState =
        serde_json::from_str(&raw).with_context(|| format!("parse {}", path.display()))?;
    // Heartbeat truth check: `serve-run` rewrites `run.json` every ~1s while alive.
    // If the file hasn't been touched in >4s, the controller process is dead/killed.
    if state.live {
        let fresh = fs::metadata(&path)
            .and_then(|m| m.modified())
            .and_then(|t| Ok(t.elapsed().unwrap_or_default()))
            .map(|age| age.as_secs() <= 4)
            .unwrap_or(false);
        if !fresh {
            state.live = false;
        }
    }
    Ok(state)
}

pub fn send_command(run_dir: &Path, cmd: &ControlCommand) -> Result<()> {
    fs::create_dir_all(run_dir).with_context(|| format!("create {}", run_dir.display()))?;
    let path = run_dir.join(COMMANDS_FILE);
    let mut line = serde_json::to_string(cmd)?;
    line.push('\n');
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    f.write_all(line.as_bytes())?;
    f.flush()?;
    Ok(())
}

/// Cleans up a stale `run.lock` when the recorded PID is no longer running on this machine.
fn clear_stale_run_lock(run_dir: &Path) {
    let lock_path = run_dir.join("run.lock");
    let Ok(raw) = fs::read_to_string(&lock_path) else {
        return;
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let Some(pid) = v.get("pid").and_then(Value::as_u64) else {
        return;
    };
    #[cfg(windows)]
    let alive = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
        .unwrap_or(true);
    #[cfg(not(windows))]
    let alive = true;
    if !alive {
        let _ = fs::remove_file(&lock_path);
    }
}

/// Ensures `sub-nano-rust serve-run` is running for an existing `run_dir` (resumes cleanly).
pub fn start_controller_resume(root: &Path, run_dir: &Path, run: &RunState) -> Result<()> {
    clear_stale_run_lock(run_dir);
    let exe = find_engine_binary(root).ok_or_else(|| {
        anyhow!("sub-nano-rust binary not found under repos/sub-nano-rust/rust/target/release")
    })?;
    let mut cmd = Command::new(&exe);
    cmd.arg("serve-run")
        .arg("--out-dir")
        .arg(run_dir)
        .arg("--binary")
        .arg(&run.binary)
        .arg("--title")
        .arg(&run.title)
        .arg("--workers")
        .arg(run.settings.workers.max(1).to_string())
        .arg("--retry-limit")
        .arg(run.settings.retry_limit.max(1).to_string());
    if let Some(store) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".zword"))
        .filter(|p| p.is_dir())
    {
        cmd.arg("--store").arg(store);
    }
    let agents_path = root.join(AGENTS_FILE);
    if agents_path.is_file() {
        cmd.arg("--agents").arg(agents_path);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .with_context(|| format!("spawn {} serve-run", exe.display()))?;
    Ok(())
}

/// Returns `true` for Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`)
/// so `+ New Run` never creates an undeletable folder.
pub fn is_windows_reserved_name(name: &str) -> bool {
    let base = name
        .trim()
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Stops a run's background `serve-run` controller (if alive) and deletes its folder
/// from disk, using the `\\?\` extended-length path prefix on Windows so reserved names
/// like `CON` are removed cleanly.
pub fn delete_run(run_dir: &Path) -> Result<()> {
    // 1. Politely request stop and kill the recorded controller PID if still alive.
    let _ = send_command(run_dir, &ControlCommand::Stop);
    let lock_path = run_dir.join("run.lock");
    if let Ok(raw) = fs::read_to_string(&lock_path)
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(pid) = v.get("pid").and_then(Value::as_u64)
    {
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
    // Brief pause so Windows releases file handles.
    std::thread::sleep(std::time::Duration::from_millis(120));

    // 2. Delete using `\\?\` prefix on Windows to handle reserved names like `CON`.
    let target: PathBuf = {
        #[cfg(windows)]
        {
            let s = run_dir.to_string_lossy();
            if s.starts_with(r"\\?\") {
                run_dir.to_path_buf()
            } else {
                PathBuf::from(format!(r"\\?\{}", s.replace('/', r"\")))
            }
        }
        #[cfg(not(windows))]
        {
            run_dir.to_path_buf()
        }
    };
    if target.exists() {
        fs::remove_dir_all(&target)
            .with_context(|| format!("delete run directory {}", run_dir.display()))?;
    }
    Ok(())
}

/// Phase 1: builds the complete connected capability graph on a background thread
/// (reporting live progress on the `Zword` / `ILSpy` LEDs), writes `init-graph.json`,
/// and spawns `serve-run` with ZERO auto-queued work.
pub fn spawn_new_run_background(
    root: PathBuf,
    run_name: String,
    binary: String,
    title: String,
    targets_csv: String,
    workers: usize,
    opts: crate::binary_router::BuildGraphOptions,
    progress: std::sync::Arc<std::sync::Mutex<crate::binary_router::IndexingStatus>>,
) -> Result<()> {
    let exe = find_engine_binary(&root).ok_or_else(|| {
        anyhow!("sub-nano-rust binary not found under repos/sub-nano-rust/rust/target/release")
    })?;
    let safe_name: String = run_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let safe_name = safe_name.trim_matches('-').to_string();
    if safe_name.is_empty() {
        return Err(anyhow!("Enter a run name"));
    }
    if is_windows_reserved_name(&safe_name) {
        return Err(anyhow!(
            "'{safe_name}' is a reserved Windows name — choose another run name"
        ));
    }
    let bin_input = binary.trim().to_string();
    if bin_input.is_empty() {
        return Err(anyhow!("Enter a binary path or folder"));
    }
    let expanded = crate::binary_router::expand_binary_inputs_with_options(
        &bin_input,
        opts.include_runtime,
    );
    if expanded.is_empty() {
        return Err(anyhow!("No .exe or .dll binaries found"));
    }
    let out_dir = root.join("outputs").join("runs").join(&safe_name);
    fs::create_dir_all(&out_dir)?;
    let display_title = if title.trim().is_empty() {
        safe_name.clone()
    } else {
        title.trim().to_string()
    };

    if let Ok(mut st) = progress.lock() {
        *st = crate::binary_router::IndexingStatus {
            active: true,
            ..Default::default()
        };
    }

    std::thread::spawn(move || {
        let primary_bin = expanded
            .iter()
            .find(|p| !crate::binary_router::classify_file(p).is_dotnet())
            .unwrap_or(&expanded[0])
            .to_string_lossy()
            .to_string();

        let targets = targets_csv.trim();
        let mut cmd = Command::new(&exe);
        cmd.arg("serve-run")
            .arg("--out-dir")
            .arg(&out_dir)
            .arg("--binary")
            .arg(&primary_bin)
            .arg("--title")
            .arg(&display_title)
            .arg("--workers")
            .arg(workers.clamp(1, 64).to_string());

        if targets.is_empty() {
            match crate::binary_router::build_connected_graph_nodes(
                &display_title,
                &expanded,
                &out_dir,
                &opts,
                Some(&progress),
            ) {
                Ok(nodes) => {
                    let init_graph = out_dir.join("init-graph.json");
                    let doc = serde_json::json!({ "nodes": nodes });
                    if let Err(e) = fs::write(&init_graph, serde_json::to_vec_pretty(&doc).unwrap_or_default()) {
                        if let Ok(mut st) = progress.lock() {
                            st.active = false;
                            st.failed_error = Some(format!("write init-graph.json: {e}"));
                        }
                        return;
                    }
                    cmd.arg("--graph").arg(&init_graph);
                }
                Err(e) => {
                    if let Ok(mut st) = progress.lock() {
                        st.active = false;
                        st.zword_busy = false;
                        st.ilspy_busy = false;
                        st.failed_error = Some(e.to_string());
                    }
                    return;
                }
            }
        } else {
            cmd.arg("--targets").arg(targets);
        }

        if let Some(store) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|h| PathBuf::from(h).join(".zword"))
            .filter(|p| p.is_dir())
        {
            cmd.arg("--store").arg(store);
        }
        let agents_path = root.join(AGENTS_FILE);
        if agents_path.is_file() {
            cmd.arg("--agents").arg(agents_path);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        match cmd.spawn() {
            Ok(_) => {
                // Brief wait so run.json exists when UI auto-selects it
                for _ in 0..20 {
                    if out_dir.join(RUN_FILE).is_file() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if let Ok(mut st) = progress.lock() {
                    st.active = false;
                    st.zword_busy = false;
                    st.ilspy_busy = false;
                    st.finished_run_dir = Some(out_dir);
                }
            }
            Err(e) => {
                if let Ok(mut st) = progress.lock() {
                    st.active = false;
                    st.zword_busy = false;
                    st.ilspy_busy = false;
                    st.failed_error = Some(format!("spawn serve-run: {e}"));
                }
            }
        }
    });

    Ok(())
}

/// Creates a brand new run directory and starts `sub-nano-rust serve-run` on any binary/targets.
#[allow(dead_code)]
pub fn start_new_run(
    root: &Path,
    run_name: &str,
    binary: &str,
    title: &str,
    targets_csv: &str,
    workers: usize,
) -> Result<PathBuf> {
    start_new_run_with_options(root, run_name, binary, title, targets_csv, workers, true, true, false)
}

#[allow(clippy::too_many_arguments)]
pub fn start_new_run_with_options(
    root: &Path,
    run_name: &str,
    binary: &str,
    title: &str,
    targets_csv: &str,
    workers: usize,
    sweep_native: bool,
    unpack_dotnet: bool,
    include_runtime: bool,
) -> Result<PathBuf> {
    let exe = find_engine_binary(root).ok_or_else(|| {
        anyhow!("sub-nano-rust binary not found under repos/sub-nano-rust/rust/target/release")
    })?;
    let safe_name: String = run_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let safe_name = safe_name.trim_matches('-').to_string();
    if safe_name.is_empty() {
        return Err(anyhow!("Enter a run name"));
    }
    if is_windows_reserved_name(&safe_name) {
        return Err(anyhow!(
            "'{safe_name}' is a reserved Windows name — choose another run name"
        ));
    }
    let bin_input = binary.trim();
    if bin_input.is_empty() {
        return Err(anyhow!("Enter a binary path or folder"));
    }
    let expanded = crate::binary_router::expand_binary_inputs_with_options(bin_input, include_runtime);
    if expanded.is_empty() {
        return Err(anyhow!("No .exe or .dll binaries found"));
    }
    // Prefer the first Native PE binary for `serve-run --binary` so Zword never
    // sweeps a `.NET` single-file EXE or managed assembly.
    let primary_bin = expanded
        .iter()
        .find(|p| !crate::binary_router::classify_file(p).is_dotnet())
        .unwrap_or(&expanded[0])
        .to_string_lossy()
        .to_string();
    let targets = targets_csv.trim();
    let out_dir = root.join("outputs").join("runs").join(&safe_name);
    fs::create_dir_all(&out_dir)?;

    let display_title = if title.trim().is_empty() {
        safe_name.as_str()
    } else {
        title.trim()
    };

    let mut cmd = Command::new(&exe);
    cmd.arg("serve-run")
        .arg("--out-dir")
        .arg(&out_dir)
        .arg("--binary")
        .arg(&primary_bin)
        .arg("--title")
        .arg(display_title)
        .arg("--workers")
        .arg(workers.clamp(1, 64).to_string());

    if targets.is_empty() {
        // Multi-binary / folder / .NET-aware initialization:
        // Each binary gets its own top-level hub under `root`.
        // `.NET` assemblies/single-file bundles are decompiled via `ilspycmd` and
        // seeded directly as `Decompiled` targets ready for Rewrite -> Verify -> Deliver.
        let mut nodes = vec![serde_json::json!({
            "id": "root",
            "parent": null,
            "label": display_title,
            "data_ref": true
        })];
        let mut _has_native = false;
        let dotnet_out_root = out_dir.join("dotnet_decompiled");

        for (b_idx, bpath) in expanded.iter().enumerate() {
            let bin_name = bpath
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("binary")
                .to_string();
            let safe_bin: String = bin_name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' })
                .collect();
            let hub_id = format!("bin_{b_idx}_{safe_bin}");
            let kind = crate::binary_router::classify_file(bpath);

            nodes.push(serde_json::json!({
                "id": hub_id,
                "parent": "root",
                "label": bin_name,
                "data_ref": true
            }));

            if kind.is_dotnet() && unpack_dotnet {
                let bin_out = dotnet_out_root.join(&hub_id);
                match crate::binary_router::decompile_dotnet_with_ilspy_options(
                    bpath,
                    &bin_out,
                    include_runtime,
                ) {
                    Ok(cs_files) => {
                        for (t_idx, cs_path) in cs_files.into_iter().enumerate() {
                            let rel = cs_path
                                .strip_prefix(&out_dir)
                                .unwrap_or(&cs_path)
                                .to_string_lossy()
                                .replace('\\', "/");
                            let label = cs_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("class")
                                .to_string();
                            nodes.push(serde_json::json!({
                                "id": format!("{hub_id}_cs_{t_idx}"),
                                "parent": hub_id,
                                "label": label,
                                "is_target": true,
                                "stage": "decompiled",
                                "decompiled": true,
                                "artifacts": { "decompile": rel }
                            }));
                        }
                    }
                    Err(err) => {
                        return Err(anyhow!(
                            "Cannot unpack .NET binary '{bin_name}': {err}. Install ilspycmd via `dotnet tool install -g ilspycmd`."
                        ));
                    }
                }
            } else if !kind.is_dotnet() {
                _has_native = true;
            }
        }

        let init_graph = out_dir.join("init-graph.json");
        let doc = serde_json::json!({ "nodes": nodes });
        fs::write(&init_graph, serde_json::to_vec_pretty(&doc)?)?;
        cmd.arg("--graph").arg(&init_graph);
        // Zero auto-queued surprise Sweep — Phase 1 builds the graph cleanly before running anything!
        let _ = sweep_native;
    } else {
        cmd.arg("--targets").arg(targets);
    }

    if let Some(store) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".zword"))
        .filter(|p| p.is_dir())
    {
        cmd.arg("--store").arg(store);
    }
    let agents_path = root.join(AGENTS_FILE);
    if agents_path.is_file() {
        cmd.arg("--agents").arg(agents_path);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .with_context(|| format!("spawn {} serve-run", exe.display()))?;
    Ok(out_dir)
}

pub fn read_artifact_text(run_dir: &Path, rel: &str) -> Option<String> {
    let path = run_dir.join(rel);
    fs::read_to_string(path).ok()
}

#[derive(Debug, Clone, Default)]
pub struct DecompileView {
    pub summary: String,
    pub snippet: String,
    pub xrefs: Vec<String>,
}

pub fn read_decompile_artifact(run_dir: &Path, rel: &str) -> Option<DecompileView> {
    let raw = read_artifact_text(run_dir, rel)?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let summary = v
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let snippet = v
        .get("decompile_snippet")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let xrefs = v
        .get("xrefs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(DecompileView {
        summary,
        snippet,
        xrefs,
    })
}

pub fn cluster_color_hsl(cluster: &str) -> (f32, f32, f32) {
    let mut h: u32 = 2166136261;
    for b in cluster.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    let hue = ((h % 360) as f32) / 360.0;
    (hue, 0.72, 0.64)
}

/// Non-destructive check for Microsoft/System/CLR and third-party runtime/SDK nodes
/// used by the manual `[Hide Runtime / CLR]` UI toggle. Nothing is ever deleted.
pub fn is_runtime_node(node: &SkyNode) -> bool {
    let check = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower.starts_with("system.")
            || lower == "system"
            || lower.starts_with("microsoft.")
            || lower.starts_with("abi.")
            || lower.starts_with("winrt")
            || lower.starts_with("windows.")
            || lower.starts_with("presentation")
            || lower.starts_with("uiautomation")
            || lower.starts_with("vcruntime")
            || lower.starts_with("d3dcompiler")
            || lower.starts_with("wpfgfx")
            || lower.starts_with("penimc")
            || lower.starts_with("steam_api")
            || lower.starts_with("steamworks")
            || lower.starts_with("sentry")
            || lower.starts_with("ben.demystifier")
            || lower.starts_with("skiasharp")
            || lower.starts_with("webview2")
            || lower.starts_with("winui")
            || lower.starts_with("communitytoolkit.")
            || lower.starts_with("newtonsoft.")
            || lower.contains("_cor3")
            || lower == "accessibility.dll"
            || lower == "directwriteforwarder.dll"
            || lower == "reachframework.dll"
            || lower == "windowsformsintegration.dll"
            || lower == "windowsbase.dll"
            || lower == "mscorlib.dll"
            || lower == "netstandard.dll"
            || lower == "ucrtbase.dll"
    };
    check(&node.label) || check(&node.cluster)
}

/// Non-destructive filtering & deduplication for the manual `[Hide Runtime / CLR]`
/// and `[Deduplicate]` UI toggles.
///
/// Crucially, when a parent hub is hidden, ALL of its descendants are cascade-hidden
/// so children never become orphaned fake top-level hubs!
pub fn filter_sky_nodes(
    nodes: &[SkyNode],
    hide_runtime: bool,
    deduplicate: bool,
) -> Vec<SkyNode> {
    let mut hidden_ids: BTreeSet<&str> = BTreeSet::new();
    if hide_runtime {
        for n in nodes {
            if is_runtime_node(n) {
                hidden_ids.insert(n.id.as_str());
            }
        }
        // Cascade-hide any descendants whose ancestor was hidden (fixes orphaned hubs!).
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for n in nodes {
            if let Some(pid) = n.parent.as_deref() {
                children.entry(pid).or_default().push(n.id.as_str());
            }
        }
        let mut stack: Vec<&str> = hidden_ids.iter().copied().collect();
        while let Some(pid) = stack.pop() {
            if let Some(kids) = children.get(pid) {
                for &cid in kids {
                    if hidden_ids.insert(cid) {
                        stack.push(cid);
                    }
                }
            }
        }
    }

    let mut seen_keys: BTreeSet<(bool, String, String)> = BTreeSet::new();
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        if hidden_ids.contains(n.id.as_str()) {
            continue;
        }
        if deduplicate && n.is_leaf {
            let key = (
                n.is_leaf,
                n.label.to_ascii_lowercase(),
                n.addr.as_deref().unwrap_or("").to_ascii_lowercase(),
            );
            if !seen_keys.insert(key) {
                continue;
            }
        }
        out.push(n.clone());
    }
    out
}

/// Persisted global worker setup saved in `<workspace_root>/ui-prefs.json` so
/// every new run and every worker slot inherits it automatically (never `none` / `pick...`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiPrefs {
    pub agent: String,
    pub model: String,
    pub effort: String,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            agent: "agy".into(),
            model: "gemini-helium".into(),
            effort: "low".into(),
        }
    }
}

pub const UI_PREFS_FILE: &str = "ui-prefs.json";

pub fn load_ui_prefs(root: &Path) -> UiPrefs {
    let path = root.join(UI_PREFS_FILE);
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<UiPrefs>(&s).ok())
        .unwrap_or_default()
}

pub fn save_ui_prefs(root: &Path, prefs: &UiPrefs) {
    let path = root.join(UI_PREFS_FILE);
    if let Ok(json) = serde_json::to_vec_pretty(prefs) {
        let _ = fs::write(path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: &str, label: &str, cluster: &str, addr: Option<&str>, is_leaf: bool) -> SkyNode {
        SkyNode {
            id: id.into(),
            parent: None,
            cluster: cluster.into(),
            label: label.into(),
            addr: addr.map(str::to_string),
            is_leaf,
            stage: Stage::Selected,
            status: NodeStatus::Idle,
            state: StarState::Selected,
            ring_state: None,
            attempts: 0,
            last_error: None,
            note: None,
            tests_passed: 0,
            tests_total: 0,
            claimed_by: None,
            verified_result: None,
            callers: Vec::new(),
            callees: Vec::new(),
            artifacts: Artifacts::default(),
            child_count: 0,
        }
    }

    #[test]
    fn filter_sky_nodes_is_non_destructive_and_toggles_runtime_and_dedupe() {
        let raw = vec![
            mk("root", "MyApp", "MyApp", None, false),
            mk("r1", "System.Text.Json.dll", "System.Text.Json.dll", None, true),
            mk("a1", "MainWindow", "IconDeck.exe", None, true),
            mk("a2", "MainWindow", "IconDeck.exe", None, true),
            mk("a3", "TrayIcon", "IconDeck.exe", Some("0x1000"), true),
        ];

        // Both toggles ON: hides runtime + deduplicates MainWindow
        let filtered = filter_sky_nodes(&raw, true, true);
        assert_eq!(filtered.len(), 3);
        assert!(filtered.iter().any(|n| n.id == "root"));
        assert!(filtered.iter().any(|n| n.id == "a1"));
        assert!(filtered.iter().any(|n| n.id == "a3"));

        // Both toggles OFF: EVERY original node comes straight back untouched!
        let all = filter_sky_nodes(&raw, false, false);
        assert_eq!(all.len(), raw.len());
        assert!(all.iter().any(|n| n.id == "r1"));
        assert!(all.iter().any(|n| n.id == "a2"));
    }

    #[test]
    fn filter_sky_nodes_cascade_hides_children_of_runtime_hubs() {
        let mut root = mk("root", "IconDeck", "IconDeck", None, false);
        root.parent = None;
        let mut app = mk("app", "IconDeck.exe", "IconDeck.exe", None, false);
        app.parent = Some("root".into());
        let mut rt_hub = mk("ns_sys", "System.Diagnostics", "IconDeck.exe", None, false);
        rt_hub.parent = Some("app".into());
        // Child whose label itself does NOT say "System." — MUST be cascade-hidden!
        let mut rt_leaf = mk("leaf_sys", "DiagnosticHelper", "IconDeck.exe", None, true);
        rt_leaf.parent = Some("ns_sys".into());
        let mut app_leaf = mk("leaf_app", "TrayManager", "IconDeck.exe", None, true);
        app_leaf.parent = Some("app".into());

        let kept = filter_sky_nodes(&[root, app, rt_hub, rt_leaf, app_leaf], true, true);
        let ids: Vec<&str> = kept.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["root", "app", "leaf_app"]);
    }

    #[test]
    fn target_ids_for_node_scopes_strictly_to_clicked_dotnet_hub_or_leaf() {
        let mut root = mk("root", "desk", "desk", None, false);
        root.parent = None;
        let mut icondeck = mk("bin_0_icondeck_exe", "IconDeck.exe", "IconDeck.exe", None, false);
        icondeck.parent = Some("root".into());
        let mut cs0 = mk("cs_0", "IconDeck.decompiled", "IconDeck.exe", None, true);
        cs0.parent = Some("bin_0_icondeck_exe".into());
        let mut cs1 = mk("cs_1", "GlobalSessionManager", "IconDeck.exe", None, true);
        cs1.parent = Some("bin_0_icondeck_exe".into());
        let mut other_hub = mk("bin_1_other", "Other.dll", "Other.dll", None, false);
        other_hub.parent = Some("root".into());
        let mut other_fn = mk("other_0", "sub_14001000", "Other.dll", Some("0x14001000"), true);
        other_fn.parent = Some("bin_1_other".into());
        let mut empty_hub = mk("empty", "Empty.dll", "Empty.dll", None, false);
        empty_hub.parent = Some("root".into());

        let nodes = vec![root, icondeck, cs0, cs1, other_hub, other_fn, empty_hub];
        assert_eq!(target_ids_for_node(&nodes, "cs_0"), vec!["cs_0"]);
        assert_eq!(
            target_ids_for_node(&nodes, "bin_0_icondeck_exe"),
            vec!["cs_0", "cs_1"]
        );
        // Empty hub NEVER falls back to selecting everything!
        assert!(target_ids_for_node(&nodes, "empty").is_empty());
    }

    #[test]
    fn expand_with_dependencies_and_leaf_caller_counts() {
        let mut leaf = mk("leaf", "LeafFn", "App.dll", Some("0x1000"), true);
        leaf.callers = vec!["mid".into()];
        let mut mid = mk("mid", "MidFn", "App.dll", Some("0x2000"), true);
        mid.callees = vec!["leaf".into()];
        mid.callers = vec!["top".into()];
        let mut top = mk("top", "TopFn", "App.dll", Some("0x3000"), true);
        top.callees = vec!["mid".into()];
        let nodes = vec![leaf, mid, top];

        let expanded = expand_with_dependencies(&nodes, &["top".into()]);
        assert_eq!(expanded, vec!["leaf", "mid", "top"]);

        let sel: BTreeSet<String> = expanded.into_iter().collect();
        assert_eq!(subtree_leaf_caller_counts(&nodes, &sel), (1, 2));
    }

    #[test]
    fn rejects_windows_reserved_run_names() {
        for bad in ["CON", "con", "PRN", "AUX", "NUL", "COM1", "com9", "LPT1", "lpt9", "CON.txt"] {
            assert!(is_windows_reserved_name(bad), "{bad} should be rejected");
        }
        for ok in ["IconDeck", "gta3", "controller", "console-app", "my-com10"] {
            assert!(!is_windows_reserved_name(ok), "{ok} should be allowed");
        }
    }
}
