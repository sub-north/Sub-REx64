//! Controllable Sub-REx64 run (`sub-nano-rust serve-run`).
//!
//! A client (the desktop app, or anyone) appends JSON commands to
//! `commands.jsonl`. This controller schedules per-target tasks onto a worker
//! pool whose size the client picks, and rewrites `run.json` after every change.
//!
//! Every stage a target shows comes from work this process actually finished:
//!
//! `selected -> frozen (Zword decompile + xrefs) -> rewritten (an agent wrote Rust)
//!  -> verified (rustc --test passed) -> delivered`, plus `failed` and
//! `cannot_verify` (the rewrite has no tests).
//!
//! No agent is ever picked implicitly. A rewrite task waits as `blocked` until
//! the command, or the worker it lands on, names an agent from `agents.json`.

use crate::engine_loop::{TargetRunner, ZwordTargetRunner, cli_value_arg, now_iso_utc, write_json_atomic};
use crate::runtime_ext::ProcessLock;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const RUN_FILE: &str = "run.json";
pub const COMMANDS_FILE: &str = "commands.jsonl";
pub const AGENTS_FILE: &str = "agents.json";
pub const RUN_LOCK_FILE: &str = "run.lock";

const MAX_EVENTS: usize = 300;
const MAX_FINISHED_TASKS: usize = 400;
const MAX_WORKERS: usize = 64;
const IDLE_TICK: Duration = Duration::from_millis(150);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------------------
// Data model (everything here is serialized into `run.json`)
// ---------------------------------------------------------------------------

/// Per-target stage, matching the Nanolize brick-wall pipeline:
/// `selected -> decompiled -> (frozen checks || rewritten) -> verified -> delivered`
/// plus side outcomes `failed` and `cannot_verify`.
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

/// What a task does. `All` expands to Decompile, then parallel FreezeChecks + Rewrite,
/// then Verify (gated on both), then Deliver.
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
    fn verb(self) -> &'static str {
        match self {
            Action::Decompile => "decompile",
            Action::FreezeChecks => "freeze checks",
            Action::Rewrite => "rewrite",
            Action::Verify => "verify",
            Action::Deliver => "deliver",
            Action::All => "run all stages",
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
    fn is_active(self) -> bool {
        matches!(self, TaskState::Queued | TaskState::Blocked | TaskState::Running)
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
pub struct Node {
    pub id: String,
    pub parent: Option<String>,
    pub label: String,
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
pub struct Task {
    pub id: String,
    pub target: String,
    pub action: Action,
    /// Agent named by the command that queued this task (never filled in implicitly).
    pub agent: Option<String>,
    /// Optional model explicitly picked by the user.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional reasoning/effort level explicitly picked by the user.
    #[serde(default)]
    pub effort: Option<String>,
    /// Whether finishing this task queues the next stage.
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
pub struct Worker {
    pub slot: usize,
    /// Agent this worker uses for rewrites when the task names none. `None` by default.
    pub agent: Option<String>,
    /// Optional model for this worker (used when the task names none). `None` by default.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional reasoning/effort level for this worker. `None` by default.
    #[serde(default)]
    pub effort: Option<String>,
    pub task: Option<String>,
    pub target: Option<String>,
    pub action: Option<Action>,
    pub agent_in_use: Option<String>,
    pub started_at: Option<String>,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(skip)]
    started: Option<Instant>,
}

impl Worker {
    fn new(slot: usize) -> Self {
        Self {
            slot,
            agent: None,
            model: None,
            effort: None,
            task: None,
            target: None,
            action: None,
            agent_in_use: None,
            started_at: None,
            elapsed_ms: 0,
            started: None,
        }
    }

    fn is_idle(&self) -> bool {
        self.task.is_none()
    }

    fn clear(&mut self) {
        self.task = None;
        self.target = None;
        self.action = None;
        self.agent_in_use = None;
        self.started_at = None;
        self.elapsed_ms = 0;
        self.started = None;
    }
}

/// One entry of `agents.json`. `command` is run as-is; the prompt goes to stdin
/// unless an argument contains `{prompt}` or `{prompt_file}`.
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
pub struct Settings {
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

impl Default for Settings {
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
pub struct Event {
    pub time: String,
    pub message: String,
    pub target: Option<String>,
    pub worker: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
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
    pub settings: Settings,
    pub agents: Vec<AgentSpec>,
    pub workers: Vec<Worker>,
    pub nodes: Vec<Node>,
    pub tasks: Vec<Task>,
    pub counts: Counts,
    pub events: Vec<Event>,
    #[serde(default)]
    pub commands_offset: u64,
    #[serde(default)]
    pub next_task_seq: u64,
}

/// One line of `commands.jsonl`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlCommand {
    /// Queue `action` on each target (node id or `0x` address). `agent` is only used for rewrites.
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
    /// Sweep the current project's binary via Zword and add real discovered targets to the run.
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

/// What one finished task produced.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskOutcome {
    Decompiled { path: String, summary: String },
    ChecksFrozen { path: String },
    Rewritten { path: String },
    Verified { passed: u32, total: u32, log: String },
    VerifyFailed { passed: u32, total: u32, log: String },
    NoTests { log: String },
    Delivered { path: String },
    Error(String),
}

/// Work handed to a worker thread.
#[derive(Debug, Clone)]
pub enum Job {
    Decompile { addr: String },
    FreezeChecks {
        label: String,
        addr: String,
        agent: AgentSpec,
        model: Option<String>,
        effort: Option<String>,
    },
    Rewrite {
        label: String,
        addr: String,
        agent: AgentSpec,
        model: Option<String>,
        effort: Option<String>,
        repair_log: Option<String>,
    },
    Verify,
    Deliver,
}

// ---------------------------------------------------------------------------
// Pure state transitions (unit-tested without processes)
// ---------------------------------------------------------------------------

impl RunState {
    pub fn new(run_id: String, title: String, binary: String, nodes: Vec<Node>, agents: Vec<AgentSpec>) -> Self {
        let now = now_iso_utc();
        let mut st = Self {
            schema_version: 1,
            run_id,
            title,
            binary,
            created_at: now.clone(),
            updated_at: now,
            live: false,
            paused: false,
            stopping: false,
            settings: Settings::default(),
            agents,
            workers: vec![Worker::new(0)],
            nodes,
            tasks: Vec::new(),
            counts: Counts::default(),
            events: Vec::new(),
            commands_offset: 0,
            next_task_seq: 1,
        };
        st.recompute();
        st
    }

    pub fn event(&mut self, message: impl Into<String>, target: Option<&str>, worker: Option<usize>) {
        self.events.insert(
            0,
            Event {
                time: now_iso_utc(),
                message: message.into(),
                target: target.map(str::to_string),
                worker,
            },
        );
        self.events.truncate(MAX_EVENTS);
    }

    fn target_index(&self, key: &str) -> Option<usize> {
        let k = key.trim().to_ascii_lowercase();
        self.nodes.iter().position(|n| {
            n.is_target && (n.id.to_ascii_lowercase() == k || n.addr.as_deref() == Some(k.as_str()))
        })
    }

    fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn has_active_task_for(&self, target: &str, action: Action) -> bool {
        self.tasks.iter().any(|t| {
            t.target == target
                && t.state.is_active()
                && (t.action == action || action == Action::All)
        })
    }

    pub fn agent(&self, id: &str) -> Option<&AgentSpec> {
        self.agents.iter().find(|a| a.id == id)
    }

    fn push_task(
        &mut self,
        target: &str,
        action: Action,
        agent: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        chain: bool,
        attempt: u32,
        repair_log: Option<String>,
    ) -> String {
        let id = format!("t{}", self.next_task_seq);
        self.next_task_seq += 1;
        self.tasks.push(Task {
            id: id.clone(),
            target: target.to_string(),
            action,
            agent,
            model,
            effort,
            chain,
            state: TaskState::Queued,
            attempt,
            note: None,
            worker: None,
            agent_in_use: None,
            queued_at: now_iso_utc(),
            started_at: None,
            finished_at: None,
            repair_log,
        });
        id
    }

    /// Next stage to run for "run all stages", based on where the target is now.
    fn next_action_for(node: &Node) -> Option<Vec<Action>> {
        match node.stage {
            Stage::Delivered => None,
            Stage::Verified => Some(vec![Action::Deliver]),
            Stage::Discovered | Stage::Failed | Stage::Selected if !node.decompiled => {
                Some(vec![Action::Decompile])
            }
            _ if !node.decompiled => Some(vec![Action::Decompile]),
            _ if !node.checks_frozen && !node.rewritten => {
                Some(vec![Action::FreezeChecks, Action::Rewrite])
            }
            _ if !node.checks_frozen => Some(vec![Action::FreezeChecks]),
            _ if !node.rewritten => Some(vec![Action::Rewrite]),
            _ => Some(vec![Action::Verify]),
        }
    }

    pub fn apply(&mut self, cmd: ControlCommand) {
        match cmd {
            ControlCommand::Queue { targets, action, agent, model, effort } => {
                let agent = agent.filter(|a| !a.trim().is_empty());
                let model = model.filter(|m| !m.trim().is_empty());
                let effort = effort.filter(|e| !e.trim().is_empty());
                let mut queued = 0usize;
                for key in targets {
                    let Some(idx) = self.target_index(&key) else {
                        self.event(format!("Skipped '{key}': not a target in this run"), None, None);
                        continue;
                    };
                    let node_snap = self.nodes[idx].clone();
                    let id = node_snap.id.clone();
                    let (actions, chain) = if action == Action::All {
                        match Self::next_action_for(&node_snap) {
                            Some(a) => (a, true),
                            None => {
                                self.event(format!("{id} is already delivered"), Some(&id), None);
                                continue;
                            }
                        }
                    } else {
                        (vec![action], false)
                    };
                    for act in actions {
                        if self.has_active_task_for(&id, act) {
                            self.event(format!("Skipped {} on {id}: already active", act.verb()), Some(&id), None);
                            continue;
                        }
                        if matches!(self.nodes[idx].stage, Stage::Discovered | Stage::Failed) {
                            self.nodes[idx].stage = Stage::Selected;
                            self.nodes[idx].last_error = None;
                        }
                        self.push_task(&id, act, agent.clone(), model.clone(), effort.clone(), chain, 1, None);
                        queued += 1;
                    }
                }
                if queued > 0 {
                    let mut who = String::new();
                    if let Some(a) = agent.as_deref() {
                        who.push_str(&format!(" with {a}"));
                        if let Some(m) = model.as_deref() {
                            who.push_str(&format!("/{m}"));
                        }
                        if let Some(e) = effort.as_deref() {
                            who.push_str(&format!(" ({e})"));
                        }
                    }
                    self.event(format!("Queued {} on {queued} target(s){who}", action.verb()), None, None);
                }
            }
            ControlCommand::Sweep { .. } => {
                // Handled in serve() where zword binary & store paths are known.
            }
            ControlCommand::SetWorkers { count } => {
                let count = count.clamp(1, MAX_WORKERS);
                self.settings.workers = count;
                while self.workers.len() < count {
                    let slot = self.workers.len();
                    self.workers.push(Worker::new(slot));
                }
                self.event(format!("Workers set to {count}"), None, None);
            }
            ControlCommand::SetWorkerAgent { slot, agent, model, effort } => {
                let agent = agent.filter(|a| !a.trim().is_empty());
                let model = model.filter(|m| !m.trim().is_empty());
                let effort = effort.filter(|e| !e.trim().is_empty());
                if let Some(ref a) = agent
                    && self.agent(a).is_none()
                {
                    self.event(format!("Unknown agent '{a}' (not in agents.json)"), None, Some(slot));
                    return;
                }
                if slot >= self.settings.workers.max(self.workers.len()) {
                    self.event(format!("No worker W{slot}"), None, None);
                    return;
                }
                while self.workers.len() <= slot {
                    let s = self.workers.len();
                    self.workers.push(Worker::new(s));
                }
                let changed_agent = self.workers[slot].agent != agent;
                self.workers[slot].agent = agent.clone();
                if agent.is_none() {
                    self.workers[slot].model = None;
                    self.workers[slot].effort = None;
                } else if changed_agent {
                    self.workers[slot].model = model.clone();
                    self.workers[slot].effort = effort.clone();
                } else {
                    if model.is_some() {
                        self.workers[slot].model = model.clone();
                    }
                    if effort.is_some() {
                        self.workers[slot].effort = effort.clone();
                    }
                }
                let label = match &self.workers[slot].agent {
                    Some(a) => {
                        let mut s = a.clone();
                        if let Some(m) = &self.workers[slot].model {
                            s.push_str(&format!("/{m}"));
                        }
                        if let Some(e) = &self.workers[slot].effort {
                            s.push_str(&format!(" ({e})"));
                        }
                        s
                    }
                    None => "no agent".to_string(),
                };
                self.event(format!("W{slot} set to {label}"), None, Some(slot));
            }
            ControlCommand::SetRetryLimit { value } => {
                self.settings.retry_limit = value.min(20);
                self.event(format!("Retry limit set to {}", self.settings.retry_limit), None, None);
            }
            ControlCommand::SetPipelineOptions {
                pipeline_mode,
                leaf_first,
                verify_enabled,
                berry_guard,
            } => {
                if let Some(m) = pipeline_mode {
                    self.settings.pipeline_mode = m;
                }
                if let Some(v) = leaf_first {
                    self.settings.leaf_first = v;
                }
                if let Some(v) = verify_enabled {
                    self.settings.verify_enabled = v;
                }
                if let Some(v) = berry_guard {
                    self.settings.berry_guard = v;
                }
                let mode_lbl = match self.settings.pipeline_mode {
                    PipelineMode::IsolatedWall => "Isolated Test Wall",
                    PipelineMode::SinglePass => "Single-Pass",
                };
                self.event(
                    format!(
                        "Pipeline: {mode_lbl} · Leaf-First={} · Verify={} · Berry Guard={}",
                        if self.settings.leaf_first { "ON" } else { "OFF" },
                        if self.settings.verify_enabled { "ON" } else { "OFF" },
                        if self.settings.berry_guard { "ON" } else { "OFF" },
                    ),
                    None,
                    None,
                );
            }
            ControlCommand::Pause => {
                self.paused = true;
                self.event("Paused: running tasks finish, nothing new starts", None, None);
            }
            ControlCommand::Resume => {
                self.paused = false;
                self.event("Resumed", None, None);
            }
            ControlCommand::Cancel { task } => self.cancel_task(&task),
            ControlCommand::CancelAll => {
                let ids: Vec<String> = self
                    .tasks
                    .iter()
                    .filter(|t| t.state.is_active())
                    .map(|t| t.id.clone())
                    .collect();
                for id in ids {
                    self.cancel_task(&id);
                }
            }
            ControlCommand::Stop => {
                self.stopping = true;
                self.event("Stopping after running tasks finish", None, None);
            }
        }
        self.recompute();
    }

    fn cancel_task(&mut self, task_id: &str) {
        let Some(t) = self.tasks.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        if !t.state.is_active() {
            return;
        }
        let was_running = t.state == TaskState::Running;
        t.state = TaskState::Cancelled;
        t.finished_at = Some(now_iso_utc());
        t.note = Some(if was_running {
            "cancelled; its current step finishes and the result is discarded".into()
        } else {
            "cancelled".into()
        });
        let target = t.target.clone();
        let action = t.action;
        if let Some(w) = t.worker
            && let Some(worker) = self.workers.get_mut(w)
            && worker.task.as_deref() == Some(task_id)
        {
            worker.clear();
        }
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == target) {
            n.claimed_by = None;
        }
        self.event(format!("Cancelled {} on {target}", action.verb()), Some(&target), None);
    }

    /// Pick the next (task, worker, agent) that can start now. Rewrites need an agent;
    /// tasks that cannot get one are marked `blocked` and retried on later ticks.
    pub fn next_assignment(&mut self) -> Option<(usize, usize, Option<String>)> {
        if self.paused || self.stopping {
            return None;
        }
        let idle: Vec<usize> = self
            .workers
            .iter()
            .filter(|w| w.slot < self.settings.workers && w.is_idle())
            .map(|w| w.slot)
            .collect();
        if idle.is_empty() {
            return None;
        }
        let mut order: Vec<usize> = (0..self.tasks.len())
            .filter(|&ti| matches!(self.tasks[ti].state, TaskState::Queued | TaskState::Blocked))
            .collect();
        if self.settings.leaf_first && order.len() > 1 {
            order.sort_by_key(|&ti| {
                let tid = &self.tasks[ti].target;
                let has_pending_child = self.nodes.iter().any(|n| {
                    n.parent.as_deref() == Some(tid.as_str())
                        && n.is_target
                        && !matches!(n.stage, Stage::Verified | Stage::Delivered)
                });
                (u8::from(has_pending_child), ti)
            });
        }
        for ti in order {
            if !matches!(self.tasks[ti].action, Action::Rewrite | Action::FreezeChecks) {
                return Some((ti, idle[0], None));
            }
            let explicit = self.tasks[ti].agent.clone();
            let pick = idle
                .iter()
                .find_map(|&s| explicit.clone().or_else(|| self.workers[s].agent.clone()).map(|a| (s, a)));
            match pick {
                Some((slot, agent_id)) => match self.agent(&agent_id) {
                    Some(spec) if spec.available => return Some((ti, slot, Some(agent_id))),
                    Some(_) => {
                        let target = self.tasks[ti].target.clone();
                        self.fail_task(ti, format!("agent '{agent_id}' is not installed on this PC"));
                        self.event(format!("{target}: agent '{agent_id}' is not installed"), Some(&target), None);
                    }
                    None => {
                        let target = self.tasks[ti].target.clone();
                        self.fail_task(ti, format!("agent '{agent_id}' is not in agents.json"));
                        self.event(format!("{target}: agent '{agent_id}' is not in agents.json"), Some(&target), None);
                    }
                },
                None => {
                    if self.tasks[ti].state != TaskState::Blocked {
                        self.tasks[ti].state = TaskState::Blocked;
                        self.tasks[ti].note =
                            Some("needs an agent: pick one when queuing, or give a worker an agent".into());
                        let target = self.tasks[ti].target.clone();
                        self.event(format!("{target}: rewrite is waiting for you to pick an agent"), Some(&target), None);
                    }
                }
            }
        }
        None
    }

    fn fail_task(&mut self, ti: usize, note: String) {
        let t = &mut self.tasks[ti];
        t.state = TaskState::Failed;
        t.note = Some(note.clone());
        t.finished_at = Some(now_iso_utc());
        let target = t.target.clone();
        if let Some(n) = self.node_mut(&target) {
            n.last_error = Some(note);
        }
    }

    /// Mark a task running on `slot` and return the job the worker thread should do.
    pub fn start(&mut self, ti: usize, slot: usize, agent: Option<String>) -> Option<Job> {
        let task_id = self.tasks[ti].id.clone();
        let target = self.tasks[ti].target.clone();
        let action = self.tasks[ti].action;
        let Some(node) = self.node(&target).cloned() else {
            self.fail_task(ti, "target no longer exists in this run".into());
            return None;
        };
        let job = match action {
            Action::Decompile => match node.addr.clone() {
                Some(addr) => Job::Decompile { addr },
                None => {
                    self.fail_task(ti, "target has no address to decompile".into());
                    return None;
                }
            },
            Action::FreezeChecks => {
                let Some(spec) = agent.as_deref().and_then(|a| self.agent(a)).cloned() else {
                    self.fail_task(ti, "no usable agent for freezing checks".into());
                    return None;
                };
                let model = self.tasks[ti].model.clone().or_else(|| self.workers[slot].model.clone());
                let effort = self.tasks[ti].effort.clone().or_else(|| self.workers[slot].effort.clone());
                Job::FreezeChecks {
                    label: node.label.clone(),
                    addr: node.addr.clone().unwrap_or_default(),
                    agent: spec,
                    model,
                    effort,
                }
            }
            Action::Rewrite => {
                let Some(spec) = agent.as_deref().and_then(|a| self.agent(a)).cloned() else {
                    self.fail_task(ti, "no usable agent for this rewrite".into());
                    return None;
                };
                let model = self.tasks[ti].model.clone().or_else(|| self.workers[slot].model.clone());
                let effort = self.tasks[ti].effort.clone().or_else(|| self.workers[slot].effort.clone());
                Job::Rewrite {
                    label: node.label.clone(),
                    addr: node.addr.clone().unwrap_or_default(),
                    agent: spec,
                    model,
                    effort,
                    repair_log: self.tasks[ti].repair_log.clone(),
                }
            }
            Action::Verify => Job::Verify,
            Action::Deliver => Job::Deliver,
            Action::All => unreachable!("All is expanded when queued"),
        };
        let now = now_iso_utc();
        {
            let t = &mut self.tasks[ti];
            t.state = TaskState::Running;
            t.worker = Some(slot);
            t.agent_in_use = agent.clone();
            t.started_at = Some(now.clone());
            t.note = None;
        }
        let w = &mut self.workers[slot];
        w.task = Some(task_id);
        w.target = Some(target.clone());
        w.action = Some(action);
        w.agent_in_use = agent.clone();
        w.started_at = Some(now);
        w.started = Some(Instant::now());
        w.elapsed_ms = 0;
        if let Some(n) = self.node_mut(&target) {
            n.claimed_by = Some(format!("W{slot}"));
            n.attempts = n.attempts.saturating_add(u32::from(action == Action::Rewrite));
        }
        let who = agent.map(|a| format!(" [{a}]")).unwrap_or_default();
        self.event(format!("W{slot}{who} started {} on {target}", action.verb()), Some(&target), Some(slot));
        self.recompute();
        Some(job)
    }

    /// Apply a finished task's outcome: move the target's stage and queue the next stage if chained.
    pub fn finish(&mut self, task_id: &str, outcome: TaskOutcome) {
        let Some(ti) = self.tasks.iter().position(|t| t.id == task_id) else {
            return;
        };
        let slot = self.tasks[ti].worker;
        if let Some(s) = slot
            && let Some(w) = self.workers.get_mut(s)
            && w.task.as_deref() == Some(task_id)
        {
            w.clear();
        }
        let target = self.tasks[ti].target.clone();
        if self.tasks[ti].state == TaskState::Cancelled {
            self.event(format!("{target}: discarded result of a cancelled task"), Some(&target), slot);
            self.recompute();
            return;
        }
        let chain = self.tasks[ti].chain;
        let pipeline_mode = self.settings.pipeline_mode;
        let verify_enabled = self.settings.verify_enabled;
        let agent = self.tasks[ti].agent.clone().or_else(|| self.tasks[ti].agent_in_use.clone());
        let task_model = self.tasks[ti].model.clone();
        let task_effort = self.tasks[ti].effort.clone();
        let attempt = self.tasks[ti].attempt;
        let retry_limit = self.settings.retry_limit;
        self.tasks[ti].finished_at = Some(now_iso_utc());
        let w = slot.map(|s| format!("W{s} ")).unwrap_or_default();

        let mut next_tasks: Vec<(Action, Option<String>, u32, Option<String>)> = Vec::new();
        let mut task_ok = true;
        let mut task_note: Option<String> = None;
        let msg;
        {
            let Some(n) = self.nodes.iter_mut().find(|n| n.id == target) else {
                return;
            };
            n.claimed_by = None;
            match outcome {
                TaskOutcome::Decompiled { path, summary } => {
                    n.decompiled = true;
                    if !n.checks_frozen && !n.rewritten {
                        n.stage = Stage::Decompiled;
                    }
                    n.artifacts.decompile = Some(path);
                    n.last_error = None;
                    n.note = Some(summary.clone());
                    msg = format!("{w}decompiled {target}: {summary}");
                    if chain {
                        match pipeline_mode {
                            PipelineMode::SinglePass => {
                                if !n.rewritten {
                                    next_tasks.push((Action::Rewrite, agent.clone(), 1, None));
                                } else if verify_enabled {
                                    next_tasks.push((Action::Verify, agent.clone(), 1, None));
                                } else {
                                    next_tasks.push((Action::Deliver, agent.clone(), 1, None));
                                }
                            }
                            PipelineMode::IsolatedWall => {
                                // Launch FreezeChecks (Test Designer) and Rewrite (Author) in parallel behind the brick wall.
                                if !n.checks_frozen {
                                    next_tasks.push((Action::FreezeChecks, agent.clone(), 1, None));
                                }
                                if !n.rewritten {
                                    next_tasks.push((Action::Rewrite, agent.clone(), 1, None));
                                }
                                if n.checks_frozen && n.rewritten {
                                    next_tasks.push((
                                        if verify_enabled { Action::Verify } else { Action::Deliver },
                                        agent.clone(),
                                        1,
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                }
                TaskOutcome::ChecksFrozen { path } => {
                    n.checks_frozen = true;
                    n.artifacts.frozen_checks = Some(path);
                    n.last_error = None;
                    if n.stage == Stage::Failed {
                        n.stage = if n.rewritten { Stage::Rewritten } else { Stage::Frozen };
                    } else if !n.rewritten && !matches!(n.stage, Stage::Verified | Stage::Delivered) {
                        n.stage = Stage::Frozen;
                    }
                    msg = format!("{w}froze checks for {target}");
                    // Gate Verify until BOTH FreezeChecks AND Rewrite have finished!
                    if chain && n.rewritten {
                        next_tasks.push((
                            if verify_enabled { Action::Verify } else { Action::Deliver },
                            agent.clone(),
                            attempt,
                            None,
                        ));
                    }
                }
                TaskOutcome::Rewritten { path } => {
                    n.rewritten = true;
                    n.stage = Stage::Rewritten;
                    n.artifacts.rewrite = Some(path);
                    n.last_error = None;
                    n.tests_passed = 0;
                    n.tests_total = 0;
                    n.verified_result = None;
                    msg = format!("{w}rewrote {target} (attempt {attempt})");
                    if chain {
                        match pipeline_mode {
                            PipelineMode::SinglePass => {
                                next_tasks.push((
                                    if verify_enabled { Action::Verify } else { Action::Deliver },
                                    agent.clone(),
                                    attempt,
                                    None,
                                ));
                            }
                            PipelineMode::IsolatedWall => {
                                // Gate Verify until BOTH FreezeChecks AND Rewrite have finished!
                                if n.checks_frozen {
                                    next_tasks.push((
                                        if verify_enabled { Action::Verify } else { Action::Deliver },
                                        agent.clone(),
                                        attempt,
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                }
                TaskOutcome::Verified { passed, total, log } => {
                    n.stage = Stage::Verified;
                    n.tests_passed = passed;
                    n.tests_total = total;
                    n.verified_result = Some(format!("{passed}/{total} PASS"));
                    n.artifacts.verify_log = Some(log);
                    n.last_error = None;
                    msg = format!("{w}verified {target}: {passed}/{total} frozen tests pass");
                    if chain {
                        next_tasks.push((Action::Deliver, agent.clone(), attempt, None));
                    }
                }
                TaskOutcome::VerifyFailed { passed, total, log } => {
                    n.tests_passed = passed;
                    n.tests_total = total;
                    n.verified_result = Some(format!("{passed}/{total} FAIL"));
                    let first = first_error_line(&log);
                    n.last_error = Some(first.clone());
                    task_ok = false;
                    task_note = Some(first.clone());
                    let raw_log = fs::read_to_string(&log).unwrap_or_default();
                    let sanitized = sanitize_verify_log(&raw_log);
                    n.artifacts.verify_log = Some(log);
                    if chain && attempt < retry_limit && agent.is_some() {
                        msg = format!(
                            "{w}verify failed on {target} ({first}); sending sanitized feedback to author (attempt {} of {retry_limit})",
                            attempt + 1
                        );
                        next_tasks.push((Action::Rewrite, agent.clone(), attempt + 1, Some(sanitized)));
                    } else {
                        n.stage = Stage::Failed;
                        msg = format!("{w}verify failed on {target}: {first}");
                    }
                }
                TaskOutcome::NoTests { log } => {
                    n.stage = Stage::CannotVerify;
                    n.verified_result = Some("cannot verify".into());
                    n.artifacts.verify_log = Some(log);
                    n.last_error = Some("frozen checks could not run standalone tests (cannot verify)".into());
                    msg = format!("{w}{target}: cannot verify standalone");
                }
                TaskOutcome::Delivered { path } => {
                    n.stage = Stage::Delivered;
                    if n.verified_result.is_none() && !verify_enabled {
                        n.verified_result = Some("skipped (verify off)".into());
                    }
                    n.artifacts.delivered = Some(path);
                    msg = format!("{w}delivered {target}");
                }
                TaskOutcome::Error(err) => {
                    let action = self.tasks[ti].action;
                    if action == Action::Decompile {
                        n.stage = Stage::Failed;
                    }
                    let short = first_error_line(&err);
                    n.last_error = Some(short.clone());
                    task_ok = false;
                    task_note = Some(short.clone());
                    msg = format!("{w}{} failed on {target}: {short}", action.verb());
                }
            }
        }
        self.tasks[ti].state = if task_ok { TaskState::Done } else { TaskState::Failed };
        self.tasks[ti].note = task_note;
        self.event(msg, Some(&target), slot);
        for (action, agent, attempt, repair) in next_tasks {
            if !self.has_active_task_for(&target, action) {
                self.push_task(&target, action, agent, task_model.clone(), task_effort.clone(), true, attempt, repair);
            }
        }
        self.trim_tasks();
        self.recompute();
    }

    fn trim_tasks(&mut self) {
        let finished = self.tasks.iter().filter(|t| !t.state.is_active()).count();
        if finished <= MAX_FINISHED_TASKS {
            return;
        }
        let mut to_drop = finished - MAX_FINISHED_TASKS;
        self.tasks.retain(|t| {
            if to_drop > 0 && !t.state.is_active() {
                to_drop -= 1;
                false
            } else {
                true
            }
        });
    }

    /// Re-derive node statuses, retire surplus idle workers, and recount. Counts come only from stages.
    pub fn recompute(&mut self) {
        for n in &mut self.nodes {
            n.status = NodeStatus::Idle;
        }
        let mut statuses: Vec<(String, NodeStatus)> = Vec::new();
        for t in &self.tasks {
            let s = match t.state {
                TaskState::Running => NodeStatus::Working,
                TaskState::Blocked => NodeStatus::Blocked,
                TaskState::Queued => NodeStatus::Queued,
                _ => continue,
            };
            statuses.push((t.target.clone(), s));
        }
        for (target, s) in statuses {
            if let Some(n) = self.nodes.iter_mut().find(|n| n.id == target) {
                let rank = |x: NodeStatus| match x {
                    NodeStatus::Working => 3,
                    NodeStatus::Blocked => 2,
                    NodeStatus::Queued => 1,
                    NodeStatus::Idle => 0,
                };
                if rank(s) > rank(n.status) {
                    n.status = s;
                }
            }
        }
        while self.workers.len() > self.settings.workers
            && self.workers.last().is_some_and(Worker::is_idle)
        {
            self.workers.pop();
        }
        for w in &mut self.workers {
            if let Some(st) = w.started {
                w.elapsed_ms = st.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            }
        }
        let mut c = Counts::default();
        for n in self.nodes.iter().filter(|n| n.is_target) {
            c.total_targets += 1;
            match n.stage {
                Stage::Discovered => c.discovered += 1,
                Stage::Selected => c.selected += 1,
                Stage::Decompiled => c.decompiled += 1,
                Stage::Frozen => c.frozen += 1,
                Stage::Rewritten => c.rewritten += 1,
                Stage::Verified => c.verified += 1,
                Stage::Delivered => c.delivered += 1,
                Stage::Failed => c.failed += 1,
                Stage::CannotVerify => c.cannot_verify += 1,
            }
            match n.status {
                NodeStatus::Working => c.working += 1,
                NodeStatus::Queued => c.queued += 1,
                NodeStatus::Blocked => c.blocked += 1,
                NodeStatus::Idle => {}
            }
        }
        c.workers_busy = self.workers.iter().filter(|w| !w.is_idle()).count();
        self.counts = c;
        self.updated_at = now_iso_utc();
    }

    fn running_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.state == TaskState::Running).count()
    }

    fn queued_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.state == TaskState::Queued).count()
    }
}

fn first_error_line(text_or_path: &str) -> String {
    let text = if Path::new(text_or_path).is_file() {
        fs::read_to_string(text_or_path).unwrap_or_default()
    } else {
        text_or_path.to_string()
    };
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("error") || l.contains("panicked") || l.contains("FAILED"))
        .or_else(|| text.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("unknown error");
    // Zword errors repeat the whole command line before " — <reason>"; keep only the reason.
    let line = line.rsplit(" \u{2014} ").next().unwrap_or(line);
    line.chars().take(200).collect()
}

// ---------------------------------------------------------------------------
// Building the target list
// ---------------------------------------------------------------------------

fn first_hex_addr(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut i = 0usize;
    while i + 2 < b.len() {
        let is_0x = b[i] == b'0' && b[i + 1] == b'x';
        let is_sub = i + 4 < b.len() && &b[i..i + 4] == b"sub_";
        if is_0x || is_sub {
            let start = if is_0x { i + 2 } else { i + 4 };
            let mut end = start;
            while end < b.len() && b[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end - start >= 6 {
                return Some(format!("0x{}", &lower[start..end]));
            }
        }
        i += 1;
    }
    None
}

/// Drop hand-written status text such as " (29/29 PASS)" or " — 3 decompiled" from imported labels.
fn clean_label(label: &str) -> String {
    let mut s = label.trim().to_string();
    for marker in [" (", " \u{2014} ", " - "] {
        if let Some(pos) = s.rfind(marker) {
            let tail = s[pos..].to_ascii_lowercase();
            if tail.contains("pass") || tail.contains("decompiled") || tail.contains("verified") {
                s.truncate(pos);
            }
        }
    }
    s.trim().to_string()
}

fn fresh_node(id: String, parent: Option<String>, label: String, addr: Option<String>, is_target: bool) -> Node {
    Node {
        id,
        parent,
        label,
        addr,
        is_target,
        stage: Stage::Discovered,
        status: NodeStatus::Idle,
        decompiled: false,
        checks_frozen: false,
        rewritten: false,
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
        binary_path: None,
    }
}

/// Import the tree from a graph JSON (`{"nodes":[{id,parent,label,description,data_ref}]}`).
/// A node is a target when it carries a code address that no earlier node claimed.
/// Leaves that only repeat an address already claimed are dropped.
pub fn nodes_from_graph(graph: &Value) -> Vec<Node> {
    let raw = graph.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let parents: BTreeSet<String> = raw
        .iter()
        .filter_map(|n| n.get("parent").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut claimed = BTreeSet::new();
    let mut out = Vec::new();
    for item in &raw {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let label_raw = item.get("label").and_then(Value::as_str).unwrap_or(id);
        let desc = item.get("description").and_then(Value::as_str).unwrap_or("");
        let data_ref = item.get("data_ref").and_then(Value::as_bool).unwrap_or(false);
        let kept = item.get("kept").is_some();
        let explicit_target = item.get("is_target").and_then(Value::as_bool).unwrap_or(false);
        let item_decompiled = item.get("decompiled").and_then(Value::as_bool).unwrap_or(false);
        let item_decompile_artifact = item
            .get("artifacts")
            .and_then(|a| a.get("decompile"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let addr = if data_ref || kept {
            None
        } else {
            first_hex_addr(id).or_else(|| first_hex_addr(label_raw)).or_else(|| first_hex_addr(desc))
        };
        let is_leaf = !parents.contains(id);
        let (addr, is_target) = match addr {
            Some(a) if claimed.insert(a.clone()) => (Some(a), true),
            Some(_) if is_leaf => continue,
            _ if !data_ref && (explicit_target || item_decompiled || item_decompile_artifact.is_some()) => (None, true),
            _ => (None, false),
        };
        let parent = item
            .get("parent")
            .and_then(Value::as_str)
            .filter(|p| *p != id)
            .map(str::to_string);
        let mut node = fresh_node(id.to_string(), parent, clean_label(label_raw), addr, is_target);
        node.binary_path = item
            .get("binary_path")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        if let Some(arr) = item.get("callers").and_then(Value::as_array) {
            node.callers = arr.iter().filter_map(Value::as_str).map(str::to_string).collect();
        }
        if let Some(arr) = item.get("callees").and_then(Value::as_array) {
            node.callees = arr.iter().filter_map(Value::as_str).map(str::to_string).collect();
        }
        if item_decompiled || item_decompile_artifact.is_some() {
            node.decompiled = true;
            node.stage = Stage::Decompiled;
            node.artifacts.decompile = item_decompile_artifact;
        }
        if let Some(st_str) = item.get("stage").and_then(Value::as_str) {
            match st_str {
                "discovered" => node.stage = Stage::Discovered,
                "decompiled" => node.stage = Stage::Decompiled,
                "selected" => node.stage = Stage::Selected,
                _ => {}
            }
        }
        out.push(node);
    }
    out
}

/// Build flat targets from `0x...` addresses or names.
pub fn nodes_from_targets(targets: &[String]) -> Vec<Node> {
    let mut seen = BTreeSet::new();
    targets
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .filter(|t| seen.insert(t.to_ascii_lowercase()))
        .map(|t| {
            let addr = first_hex_addr(t).or_else(|| Some(t.to_string()));
            fresh_node(t.to_ascii_lowercase(), None, t.to_string(), addr, true)
        })
        .collect()
}

/// Load `agents.json` and mark which commands exist on this PC.
pub fn load_agents(path: &Path) -> Vec<AgentSpec> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let list = v.get("agents").cloned().unwrap_or(v);
    let mut agents: Vec<AgentSpec> = serde_json::from_value(list).unwrap_or_default();
    for a in &mut agents {
        a.available = a.command.first().is_some_and(|p| program_exists(p));
        if a.label.is_empty() {
            a.label = a.id.clone();
        }
    }
    agents
}

fn program_exists(program: &str) -> bool {
    let p = Path::new(program);
    if p.is_absolute() || program.contains('/') || program.contains('\\') {
        return p.is_file();
    }
    let exts: Vec<String> = if cfg!(windows) {
        let mut e = vec![String::new()];
        e.extend(
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
                .split(';')
                .map(|s| s.to_ascii_lowercase()),
        );
        e
    } else {
        vec![String::new()]
    };
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .any(|dir| exts.iter().any(|ext| dir.join(format!("{program}{ext}")).is_file()))
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Executors (real processes)
// ---------------------------------------------------------------------------

struct ProcOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_with_timeout(mut cmd: Command, stdin_data: Option<String>, timeout: Duration) -> Result<ProcOutput> {
    cmd.stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().context("failed to start process")?;
    if let Some(data) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        thread::spawn(move || {
            let _ = stdin.write_all(data.as_bytes());
        });
    }
    let mut out = child.stdout.take().context("no stdout")?;
    let mut err = child.stderr.take().context("no stderr")?;
    let out_h = thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let err_h = thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {}s", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(50));
    };
    Ok(ProcOutput {
        success: status.success(),
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
    })
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect()
}

pub fn rewrite_path(out_dir: &Path, target: &str) -> PathBuf {
    out_dir.join("rewrites").join(format!("{}.rs", safe_name(target)))
}

pub fn checks_path(out_dir: &Path, target: &str) -> PathBuf {
    out_dir.join("checks").join(format!("{}.rs", safe_name(target)))
}

fn evidence_path(out_dir: &Path, target: &str) -> PathBuf {
    out_dir.join("targets").join(format!("{}.json", safe_name(target)))
}

/// Extract unique hex virtual addresses (`0x...` with >= 6 hex digits) from text.
fn extract_vas(text: &str) -> Vec<u64> {
    let bytes = text.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let start = i + 2;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end - start >= 6
                && let Ok(va) = u64::from_str_radix(&text[start..end], 16)
            {
                out.insert(va);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out.into_iter().collect()
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn decode_c_string_at(file: &mut fs::File, file_off: u64) -> Option<String> {
    if file.seek(SeekFrom::Start(file_off)).is_err() {
        return None;
    }
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    let slice = &buf[..n];
    // Try ASCII C-string first (at least 2 printable chars + NUL).
    if let Some(nul) = slice.iter().position(|&c| c == 0)
        && (2..=120).contains(&nul)
        && slice[..nul].iter().all(|&c| (0x20..=0x7e).contains(&c))
        && let Ok(s) = std::str::from_utf8(&slice[..nul])
    {
        return Some(format!("\"{s}\""));
    }
    // Try UTF-16LE C-string (common in Unreal Engine FName / L"..." literals).
    if slice.len() >= 6 {
        let mut chars = Vec::new();
        let mut ok = false;
        let mut j = 0usize;
        while j + 1 < slice.len() && chars.len() <= 120 {
            let code = u16::from_le_bytes([slice[j], slice[j + 1]]);
            if code == 0 {
                ok = chars.len() >= 2;
                break;
            }
            if (0x20..=0x7e).contains(&code) {
                chars.push(code as u8 as char);
            } else {
                break;
            }
            j += 2;
        }
        if ok {
            let s: String = chars.into_iter().collect();
            return Some(format!("L\"{s}\""));
        }
    }
    None
}

/// Resolve `.rdata`/`.data` ASCII & UTF-16LE string literals referenced by VA in `snippet`.
/// Pure Rust, read-only, zero `unsafe`.
pub fn resolve_pe_strings(binary: &Path, snippet: &str) -> std::collections::BTreeMap<String, String> {
    let mut resolved = std::collections::BTreeMap::new();
    let vas = extract_vas(snippet);
    if vas.is_empty() || !binary.is_file() {
        return resolved;
    }
    let Ok(mut file) = fs::File::open(binary) else {
        return resolved;
    };
    let mut hdr = vec![0u8; 4096];
    let Ok(n) = file.read(&mut hdr) else {
        return resolved;
    };
    hdr.truncate(n);
    if hdr.len() < 0x40 || &hdr[0..2] != b"MZ" {
        return resolved;
    }
    let Some(pe_off) = read_u32_le(&hdr, 0x3c).map(|v| v as usize) else {
        return resolved;
    };
    if hdr.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return resolved;
    }
    let Some(num_sections) = read_u16_le(&hdr, pe_off + 6).map(|v| v as usize) else {
        return resolved;
    };
    let Some(opt_size) = read_u16_le(&hdr, pe_off + 20).map(|v| v as usize) else {
        return resolved;
    };
    let opt_off = pe_off + 24;
    let Some(magic) = read_u16_le(&hdr, opt_off) else {
        return resolved;
    };
    let image_base = match magic {
        0x20b => read_u64_le(&hdr, opt_off + 24), // PE32+
        0x10b => read_u32_le(&hdr, opt_off + 28).map(u64::from), // PE32
        _ => None,
    };
    let Some(image_base) = image_base else {
        return resolved;
    };
    let sec_off = opt_off + opt_size;
    let mut sections: Vec<(u64, u64, u64)> = Vec::new(); // (rva_start, size, raw_ptr)
    for i in 0..num_sections {
        let s = sec_off + i * 40;
        let Some(vsize) = read_u32_le(&hdr, s + 8).map(u64::from) else { break };
        let Some(rva) = read_u32_le(&hdr, s + 12).map(u64::from) else { break };
        let Some(raw_size) = read_u32_le(&hdr, s + 16).map(u64::from) else { break };
        let Some(raw_ptr) = read_u32_le(&hdr, s + 20).map(u64::from) else { break };
        let span = raw_size.min(vsize.max(raw_size));
        if raw_ptr > 0 && span > 0 {
            sections.push((rva, span, raw_ptr));
        }
    }
    for va in vas.into_iter().take(64) {
        let Some(rva) = va.checked_sub(image_base) else { continue };
        for &(sec_rva, span, raw_ptr) in &sections {
            if rva >= sec_rva && rva < sec_rva + span {
                let foff = raw_ptr + (rva - sec_rva);
                if let Some(lit) = decode_c_string_at(&mut file, foff) {
                    resolved.insert(format!("0x{va:x}"), lit);
                }
                break;
            }
        }
    }
    resolved
}

fn format_resolved_strings(evidence: &Value) -> String {
    let Some(map) = evidence.get("resolved_strings").and_then(Value::as_object) else {
        return String::new();
    };
    if map.is_empty() {
        return String::new();
    }
    let mut out = String::from("\nResolved string literals from the original PE binary:\n");
    for (addr, val) in map.iter().take(48) {
        if let Some(s) = val.as_str() {
            out.push_str(&format!("- {addr} = {s}\n"));
        }
    }
    out
}

fn run_decompile(runner: &dyn TargetRunner, binary: &Path, out_dir: &Path, target: &str, addr: &str) -> TaskOutcome {
    match runner.run_target(binary, addr) {
        Ok(out) => {
            let path = evidence_path(out_dir, target);
            let resolved_strings = resolve_pe_strings(binary, &out.decompile_snippet);
            let str_count = resolved_strings.len();
            let doc = json!({
                "target": target,
                "address": out.address.clone().unwrap_or_else(|| addr.to_string()),
                "function_name": out.function_name,
                "summary": out.summary,
                "decompile_snippet": out.decompile_snippet,
                "xrefs": out.xrefs,
                "resolved_strings": resolved_strings,
            });
            if let Err(e) = write_json_atomic(&path, &doc) {
                return TaskOutcome::Error(format!("could not save decompile: {e}"));
            }
            let lines = out.decompile_snippet.lines().count();
            let summary = if str_count > 0 {
                format!("{lines} lines, {} xrefs, {str_count} strings", out.xrefs.len())
            } else {
                format!("{lines} lines, {} xrefs", out.xrefs.len())
            };
            TaskOutcome::Decompiled {
                path: path.to_string_lossy().into_owned(),
                summary,
            }
        }
        Err(e) => TaskOutcome::Error(e),
    }
}

/// Strip frozen-check source paths/snippets from compiler or test logs before sending
/// repair feedback to the Author (keeps only error summaries and assertion failures).
pub fn sanitize_verify_log(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        let low = t.to_ascii_lowercase();
        if low.contains("checks\\")
            || low.contains("checks/")
            || low.contains("_harness.rs")
            || t.starts_with("-->")
            || t.starts_with('$')
        {
            continue;
        }
        if t.starts_with("error")
            || t.starts_with("test ")
            || t.starts_with("assertion ")
            || t.starts_with("left:")
            || t.starts_with("right:")
            || t.contains("panicked")
            || t.contains("FAILED")
            || t.contains("expected")
        {
            kept.push(line);
        }
    }
    let out = kept.join("\n");
    if out.trim().is_empty() {
        raw.lines().take(20).collect::<Vec<_>>().join("\n")
    } else {
        out.chars().take(4000).collect()
    }
}

fn canonical_fn_name(target: &str, addr: &str) -> String {
    let hex = addr.trim().trim_start_matches("0x").trim_start_matches("0X");
    if hex.len() >= 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("sub_{}", hex.to_ascii_lowercase())
    } else {
        let mut s = String::new();
        for c in target.chars() {
            if c.is_ascii_alphanumeric() || c == '_' {
                s.push(c.to_ascii_lowercase());
            } else {
                s.push('_');
            }
        }
        if s.is_empty() || s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            format!("fn_{s}")
        } else {
            s
        }
    }
}

/// Prompt for the Test Designer role (`Freeze checks`).
/// BRICK WALL: sees ONLY original decompiled pseudocode + xrefs — NEVER sees the rewrite.
pub fn build_freeze_checks_prompt(binary: &str, label: &str, addr: &str, evidence: &Value) -> String {
    let snippet = evidence.get("decompile_snippet").and_then(Value::as_str).unwrap_or("");
    let fn_name = canonical_fn_name(label, addr);
    let xrefs: Vec<&str> = evidence
        .get("xrefs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut p = format!(
        "You are the TEST DESIGNER. You only see the original binary's decompilation — never any rewrite.\n\
         Write standalone Rust tests for this function from `{binary}`.\n\n\
         Function: {addr} ({label})\n\
         Contract function name: `{fn_name}`\n\nDecompiled pseudocode (Zword):\n```c\n{snippet}\n```\n"
    );
    if !xrefs.is_empty() {
        p.push_str("\nReferences to this function:\n");
        for x in xrefs.iter().take(16) {
            p.push_str(&format!("- {x}\n"));
        }
    }
    p.push_str(&format_resolved_strings(evidence));
    p.push_str(&format!(
        "\nRequirements:\n\
         - Write ONLY `#[cfg(test)] mod frozen_tests {{ use super::*; ... }}` tests — do NOT implement the function itself.\n\
         - Call the target function using the exact public name `{fn_name}`.\n\
         - Pin observable behaviour from the original pseudocode with concrete edge-case assertions.\n\
         - Whenever structs or memory offsets appear, explicitly assert exact sizes (`std::mem::size_of`) and field offsets (`std::mem::offset_of!`).\n\
         - If the function depends on global game memory or external engine calls that cannot be stubbed cleanly in standalone tests, reply with exactly `CANNOT_VERIFY` and a one-line reason.\n\
         - Reply with exactly one ```rust code block containing the tests and nothing else.\n"
    ));
    p
}

/// Prompt for the Author role (`Rewrite`).
/// BRICK WALL: sees ONLY original decompiled pseudocode + xrefs — NEVER sees frozen tests.
pub fn build_rewrite_prompt(binary: &str, label: &str, addr: &str, evidence: &Value, repair: Option<(&str, &str)>) -> String {
    let snippet = evidence.get("decompile_snippet").and_then(Value::as_str).unwrap_or("");
    let fn_name = canonical_fn_name(label, addr);
    let xrefs: Vec<&str> = evidence
        .get("xrefs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut p = format!(
        "You are the AUTHOR. Rewrite one function from the Windows x86-64 binary `{binary}` into pure safe Rust.\n\n\
         Function: {addr} ({label})\n\
         Contract function name: `{fn_name}`\n\nDecompiled pseudocode (Zword):\n```c\n{snippet}\n```\n"
    );
    if !xrefs.is_empty() {
        p.push_str("\nReferences to this function:\n");
        for x in xrefs.iter().take(16) {
            p.push_str(&format!("- {x}\n"));
        }
    }
    p.push_str(&format_resolved_strings(evidence));
    p.push_str(&format!(
        "\nRequirements:\n\
         - One self-contained Rust module, edition 2024, no `unsafe`, no external crates.\n\
         - Name the main public entry-point function `{fn_name}`.\n\
         - Reproduce the function's observable behaviour and exact struct layouts from the pseudocode.\n\
         - Do NOT write any `#[cfg(test)]` module or unit tests — independent frozen checks verify your code.\n\
         - It must compile cleanly with `rustc --edition 2024 -D warnings`.\n\
         - Reply with exactly one ```rust code block and nothing else.\n"
    ));
    if let Some((log, previous)) = repair {
        let log: String = log.chars().take(4000).collect();
        p.push_str(&format!(
            "\nYour previous attempt failed independent verification. Fix it using this error summary:\n```\n{log}\n```\n\nPrevious code:\n```rust\n{previous}\n```\n"
        ));
    }
    p
}

/// Pull the first ```rust (or ```rs) block out of an agent reply.
pub fn extract_rust_block(reply: &str) -> Option<String> {
    for fence in ["```rust", "```rs\n", "```rs\r\n"] {
        if let Some(start) = reply.find(fence) {
            let body_start = reply[start + fence.len()..]
                .find('\n')
                .map(|i| start + fence.len() + i + 1)
                .unwrap_or(start + fence.len());
            let body_start = if fence.ends_with('\n') { start + fence.len() } else { body_start };
            if let Some(end) = reply[body_start..].find("```") {
                let code = reply[body_start..body_start + end].trim_end().to_string();
                if !code.trim().is_empty() {
                    return Some(code + "\n");
                }
            }
        }
    }
    None
}

fn invoke_agent_prompt(
    out_dir: &Path,
    prompt_file: &Path,
    prompt: String,
    agent: &AgentSpec,
    model: Option<String>,
    effort: Option<String>,
    timeout: Duration,
) -> std::result::Result<ProcOutput, String> {
    let _ = fs::create_dir_all(prompt_file.parent().unwrap_or(out_dir));
    let _ = fs::write(prompt_file, &prompt);
    let Some((program, rest)) = agent.command.split_first() else {
        return Err(format!("agent '{}' has an empty command", agent.id));
    };
    let mut uses_arg = false;
    let mut args: Vec<String> = rest
        .iter()
        .map(|a| {
            if a.contains("{prompt_file}") || a.contains("{prompt}") {
                uses_arg = true;
            }
            a.replace("{prompt_file}", &prompt_file.to_string_lossy())
                .replace("{prompt}", &prompt)
        })
        .collect();
    let mut extra = Vec::new();
    if let Some(m) = model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        for a in &agent.model_args {
            extra.push(a.replace("{model}", m));
        }
    }
    if let Some(e) = effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        for a in &agent.effort_args {
            extra.push(a.replace("{effort}", e));
        }
    }
    if !extra.is_empty() {
        let insert_at = args
            .iter()
            .position(|a| a == "-" || a == "--print")
            .unwrap_or(args.len());
        args.splice(insert_at..insert_at, extra);
    }
    let mut cmd = Command::new(program);
    cmd.args(&args).current_dir(out_dir);
    let stdin = if uses_arg { None } else { Some(prompt) };
    run_with_timeout(cmd, stdin, timeout).map_err(|e| format!("agent '{}': {e}", agent.id))
}

fn run_freeze_checks(
    out_dir: &Path,
    binary: &str,
    target: &str,
    label: &str,
    addr: &str,
    agent: &AgentSpec,
    model: Option<String>,
    effort: Option<String>,
    timeout: Duration,
) -> TaskOutcome {
    let evidence = match fs::read_to_string(evidence_path(out_dir, target))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(v) => v,
        None => return TaskOutcome::Error("decompile this target first (no evidence file yet)".into()),
    };
    let prompt = build_freeze_checks_prompt(binary, label, addr, &evidence);
    let prompt_file = out_dir.join("prompts").join(format!("{}_checks.txt", safe_name(target)));
    let out = match invoke_agent_prompt(out_dir, &prompt_file, prompt, agent, model, effort, timeout) {
        Ok(o) => o,
        Err(e) => return TaskOutcome::Error(e),
    };
    let reply_file = out_dir.join("prompts").join(format!("{}_checks.reply.txt", safe_name(target)));
    let _ = fs::write(&reply_file, format!("{}\n--- stderr ---\n{}", out.stdout, out.stderr));
    if !out.success && extract_rust_block(&out.stdout).is_none() && !out.stdout.contains("CANNOT_VERIFY") {
        return TaskOutcome::Error(format!(
            "test designer '{}' exited with an error: {}",
            agent.id,
            first_error_line(if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr })
        ));
    }
    if out.stdout.contains("CANNOT_VERIFY") && extract_rust_block(&out.stdout).is_none() {
        let chk = checks_path(out_dir, target);
        if let Some(parent) = chk.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&chk, "// CANNOT_VERIFY\n");
        return TaskOutcome::NoTests { log: reply_file.to_string_lossy().into_owned() };
    }
    let Some(code) = extract_rust_block(&out.stdout) else {
        return TaskOutcome::Error(format!(
            "test designer '{}' replied without a ```rust block",
            agent.id
        ));
    };
    let chk = checks_path(out_dir, target);
    if let Some(parent) = chk.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::write(&chk, code) {
        Ok(()) => TaskOutcome::ChecksFrozen { path: chk.to_string_lossy().into_owned() },
        Err(e) => TaskOutcome::Error(format!("could not save frozen checks: {e}")),
    }
}

fn run_rewrite(
    out_dir: &Path,
    binary: &str,
    target: &str,
    label: &str,
    addr: &str,
    agent: &AgentSpec,
    model: Option<String>,
    effort: Option<String>,
    repair_log: Option<String>,
    timeout: Duration,
) -> TaskOutcome {
    let evidence = match fs::read_to_string(evidence_path(out_dir, target))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(v) => v,
        None => return TaskOutcome::Error("decompile this target first (no evidence file yet)".into()),
    };
    let rs_path = rewrite_path(out_dir, target);
    let previous = fs::read_to_string(&rs_path).unwrap_or_default();
    let repair = repair_log.as_deref().map(|log| (log, previous.as_str()));
    let prompt = build_rewrite_prompt(binary, label, addr, &evidence, repair);

    let prompt_file = out_dir.join("prompts").join(format!("{}.txt", safe_name(target)));
    let out = match invoke_agent_prompt(out_dir, &prompt_file, prompt, agent, model, effort, timeout) {
        Ok(o) => o,
        Err(e) => return TaskOutcome::Error(e),
    };
    let reply_file = out_dir.join("prompts").join(format!("{}.reply.txt", safe_name(target)));
    let _ = fs::write(&reply_file, format!("{}\n--- stderr ---\n{}", out.stdout, out.stderr));
    if !out.success && extract_rust_block(&out.stdout).is_none() {
        return TaskOutcome::Error(format!(
            "agent '{}' exited with an error: {}",
            agent.id,
            first_error_line(if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr })
        ));
    }
    let Some(code) = extract_rust_block(&out.stdout) else {
        return TaskOutcome::Error(format!("agent '{}' replied without a ```rust block", agent.id));
    };
    if let Some(parent) = rs_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::write(&rs_path, code) {
        Ok(()) => TaskOutcome::Rewritten { path: rs_path.to_string_lossy().into_owned() },
        Err(e) => TaskOutcome::Error(format!("could not save rewrite: {e}")),
    }
}

/// Parse `test result: ok. 3 passed; 1 failed;` lines from a Rust test binary.
pub fn parse_test_counts(output: &str) -> Option<(u32, u32)> {
    let line = output.lines().rev().find(|l| l.trim_start().starts_with("test result:"))?;
    let num_before = |word: &str| -> Option<u32> {
        let idx = line.find(word)?;
        line[..idx].trim_end().rsplit(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    };
    let passed = num_before(" passed")?;
    let failed = num_before(" failed").unwrap_or(0);
    Some((passed, failed))
}

fn run_verify(out_dir: &Path, target: &str, timeout: Duration) -> TaskOutcome {
    let rs = rewrite_path(out_dir, target);
    if !rs.is_file() {
        return TaskOutcome::Error("nothing to verify yet: rewrite this target first".into());
    }
    let chk = checks_path(out_dir, target);
    let build_dir = out_dir.join("verify");
    let _ = fs::create_dir_all(&build_dir);
    let exe = build_dir.join(format!("{}_test{}", safe_name(target), std::env::consts::EXE_SUFFIX));
    let log_path = build_dir.join(format!("{}.log", safe_name(target)));
    let harness_src = if chk.is_file() {
        let author_code = fs::read_to_string(&rs).unwrap_or_default();
        let frozen_code = fs::read_to_string(&chk).unwrap_or_default();
        if frozen_code.trim_start().starts_with("// CANNOT_VERIFY") {
            let _ = fs::write(&log_path, "cannot verify standalone (marked CANNOT_VERIFY by test designer)\n");
            return TaskOutcome::NoTests { log: log_path.to_string_lossy().into_owned() };
        }
        let harness_path = build_dir.join(format!("{}_harness.rs", safe_name(target)));
        let combined = format!("{author_code}\n\n// --- independent frozen checks ---\n{frozen_code}\n");
        let _ = fs::write(&harness_path, combined);
        harness_path
    } else {
        return TaskOutcome::Error("freeze checks first before verifying (brick wall requires independent tests)".into());
    };
    let mut build = Command::new("rustc");
    build
        .args([
            "--edition",
            "2024",
            "--test",
            "-A",
            "unused_imports",
            "-A",
            "dead_code",
            "--crate-name",
            "rewrite",
        ])
        .arg(&harness_src)
        .arg("-o")
        .arg(&exe)
        .current_dir(&build_dir);
    let built = match run_with_timeout(build, None, timeout) {
        Ok(o) => o,
        Err(e) => return TaskOutcome::Error(format!("rustc: {e}")),
    };
    if !built.success {
        let log = format!("$ rustc --edition 2024 --test -D warnings\n{}{}", built.stdout, built.stderr);
        let _ = fs::write(&log_path, &log);
        return TaskOutcome::VerifyFailed { passed: 0, total: 0, log: log_path.to_string_lossy().into_owned() };
    }
    let ran = match run_with_timeout(Command::new(&exe), None, timeout) {
        Ok(o) => o,
        Err(e) => return TaskOutcome::Error(format!("running tests: {e}")),
    };
    let log = format!("$ {}\n{}{}", exe.display(), ran.stdout, ran.stderr);
    let _ = fs::write(&log_path, &log);
    let log_str = log_path.to_string_lossy().into_owned();
    match parse_test_counts(&ran.stdout) {
        Some((0, 0)) => TaskOutcome::NoTests { log: log_str },
        Some((passed, failed)) if ran.success && failed == 0 => {
            TaskOutcome::Verified { passed, total: passed + failed, log: log_str }
        }
        Some((passed, failed)) => TaskOutcome::VerifyFailed { passed, total: passed + failed, log: log_str },
        None => TaskOutcome::VerifyFailed { passed: 0, total: 0, log: log_str },
    }
}

fn run_deliver(out_dir: &Path, target: &str, stage: Stage) -> TaskOutcome {
    if stage != Stage::Verified {
        return TaskOutcome::Error("only verified rewrites can be delivered".into());
    }
    let rs = rewrite_path(out_dir, target);
    let dst = out_dir.join("delivered").join(format!("{}.rs", safe_name(target)));
    if let Some(p) = dst.parent() {
        let _ = fs::create_dir_all(p);
    }
    match fs::copy(&rs, &dst) {
        Ok(_) => TaskOutcome::Delivered { path: dst.to_string_lossy().into_owned() },
        Err(e) => TaskOutcome::Error(format!("could not deliver: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Controller loop
// ---------------------------------------------------------------------------

pub struct ServeOptions {
    pub out_dir: PathBuf,
    pub binary: PathBuf,
    pub title: String,
    pub nodes: Vec<Node>,
    pub agents_file: Option<PathBuf>,
    pub workers: usize,
    pub retry_limit: u32,
    pub exit_when_idle: bool,
    pub initial: Vec<ControlCommand>,
}

fn read_new_commands(path: &Path, offset: &mut u64) -> Vec<std::result::Result<ControlCommand, String>> {
    let Ok(mut f) = fs::File::open(path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < *offset {
        *offset = 0; // file was replaced
    }
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return Vec::new();
    }
    let Some(last_nl) = buf.rfind('\n') else {
        return Vec::new();
    };
    let complete = &buf[..=last_nl];
    *offset += complete.len() as u64;
    complete
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str::<ControlCommand>(l).map_err(|e| format!("bad command `{l}`: {e}")))
        .collect()
}

/// Append one command to a run's inbox (used by the app and by tests).
pub fn send_command(out_dir: &Path, cmd: &ControlCommand) -> Result<()> {
    let line = serde_json::to_string(cmd)?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out_dir.join(COMMANDS_FILE))?;
    writeln!(f, "{line}")?;
    Ok(())
}

fn default_zword_store() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".zword"))
        .filter(|p| p.is_dir())
}

fn find_zword_exe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ZWORD_BIN").map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    if program_exists("zword") {
        return Some(PathBuf::from("zword"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let desk = PathBuf::from(home).join("Desktop").join("RE").join("zword").join("bin").join("zword.exe");
        if desk.is_file() {
            return Some(desk);
        }
    }
    None
}

fn run_zword_whole_sweep(
    binary: &Path,
    zword: Option<&Path>,
    store: Option<&Path>,
    limit: Option<usize>,
    existing: &BTreeSet<String>,
) -> Result<(u64, Vec<(String, String, String)>)> {
    let exe = zword.ok_or_else(|| anyhow!("zword.exe not found (set ZWORD_BIN or put zword on PATH)"))?;
    let mut prep = Command::new(exe);
    prep.arg("sweep-prepare").arg(binary);
    if let Some(s) = store {
        prep.arg("--store").arg(s);
    }
    let prep_out = run_with_timeout(prep, None, Duration::from_secs(120))?;
    if !prep_out.success && prep_out.stdout.trim().is_empty() {
        bail!("{}", first_error_line(&prep_out.stderr));
    }
    let pv: Value = serde_json::from_str(&prep_out.stdout)
        .with_context(|| format!("parse zword sweep-prepare JSON: {}", first_error_line(&prep_out.stdout)))?;
    let binary_id = pv
        .get("binary_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("sweep-prepare missing binary_id"))?
        .to_string();
    let sweep_id = pv
        .get("sweep_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("sweep-prepare missing sweep_id"))?
        .to_string();
    let total_candidates = pv.get("candidate_count").and_then(Value::as_u64).unwrap_or(0);

    let mut found: Vec<(String, String, String)> = Vec::new(); // (region_label, addr_hex, label)
    let mut seen = BTreeSet::new();
    let mut offset = 0u64;
    let page_limit = 32usize;
    loop {
        if let Some(cap) = limit
            && found.len() >= cap
        {
            break;
        }
        let mut pg = Command::new(exe);
        pg.arg("sweep-page")
            .arg(&binary_id)
            .arg(&sweep_id)
            .arg("--offset")
            .arg(offset.to_string())
            .arg("--limit")
            .arg(page_limit.to_string());
        if let Some(s) = store {
            pg.arg("--store").arg(s);
        }
        let out = run_with_timeout(pg, None, Duration::from_secs(60))?;
        if !out.success && out.stdout.trim().is_empty() {
            bail!("{}", first_error_line(&out.stderr));
        }
        let v: Value = serde_json::from_str(&out.stdout)
            .with_context(|| format!("parse zword sweep-page JSON: {}", first_error_line(&out.stdout)))?;
        let Some(entries) = v.get("entries").and_then(Value::as_array) else {
            break;
        };
        if entries.is_empty() {
            break;
        }
        for e in entries {
            let Some(cand) = e.get("candidate") else { continue };
            let Some(addr) = cand.get("address").and_then(Value::as_u64) else { continue };
            let addr_hex = format!("0x{addr:x}");
            let key = addr_hex.to_ascii_lowercase();
            if existing.contains(&key) || !seen.insert(key) {
                continue;
            }
            let region = format!("0x{:x}", addr & !0x000f_ffff);
            let label = match cand.get("extent").and_then(|x| x.get("end")).and_then(Value::as_u64) {
                Some(end) if end > addr => format!("sub_{addr:x} ({}B)", end - addr),
                _ => format!("sub_{addr:x}"),
            };
            found.push((region, addr_hex, label));
            if let Some(cap) = limit
                && found.len() >= cap
            {
                break;
            }
        }
        match v.get("next_offset").and_then(Value::as_u64) {
            Some(next) if next > offset => offset = next,
            _ => break,
        }
    }
    Ok((total_candidates, found))
}

fn run_zword_sweep_classes(
    binary: &Path,
    zword: Option<&Path>,
    store: Option<&Path>,
    query: &str,
    limit: usize,
    existing: &BTreeSet<String>,
) -> Result<Vec<(String, String, String)>> {
    let exe = zword.ok_or_else(|| anyhow!("zword.exe not found (set ZWORD_BIN or put zword on PATH)"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("classes").arg(binary).arg("--limit").arg("40");
    if !query.is_empty() && query != "discovered" {
        cmd.arg("--query").arg(query);
    }
    if let Some(s) = store {
        cmd.arg("--store").arg(s);
    }
    let out = run_with_timeout(cmd, None, Duration::from_secs(60))?;
    if !out.success && out.stdout.trim().is_empty() {
        bail!("{}", first_error_line(&out.stderr));
    }
    let v: Value = serde_json::from_str(&out.stdout)
        .with_context(|| format!("parse zword classes JSON: {}", first_error_line(&out.stdout)))?;
    let mut found: Vec<(String, String, String)> = Vec::new(); // (cluster_name, addr, label)
    let mut seen = BTreeSet::new();
    let Some(classes) = v.get("classes").and_then(Value::as_array) else {
        return Ok(found);
    };
    for c in classes {
        let slots = c.get("slots").and_then(Value::as_u64).unwrap_or(0);
        if slots == 0 {
            continue;
        }
        let Some(cname) = c.get("name").and_then(Value::as_str) else {
            continue;
        };
        if cname.starts_with(".?AV") || cname.len() > 64 {
            continue;
        }
        let mut ccmd = Command::new(exe);
        ccmd.arg("class").arg(binary).arg(cname);
        if let Some(s) = store {
            ccmd.arg("--store").arg(s);
        }
        let Ok(cout) = run_with_timeout(ccmd, None, Duration::from_secs(30)) else {
            continue;
        };
        let Ok(cv) = serde_json::from_str::<Value>(&cout.stdout) else {
            continue;
        };
        if let Some(vtables) = cv.get("vtables").and_then(Value::as_array) {
            for vt in vtables {
                if let Some(ms) = vt.get("methods").or_else(|| vt.get("slots")).and_then(Value::as_array) {
                    for m in ms {
                        let Some(addr) = m.get("address").and_then(Value::as_str) else { continue };
                        let mname = m.get("name").and_then(Value::as_str).unwrap_or("slot");
                        let key = addr.to_ascii_lowercase();
                        if !existing.contains(&key) && seen.insert(key) {
                            found.push((cname.to_string(), addr.to_string(), format!("{mname} ({addr})")));
                            if found.len() >= limit {
                                return Ok(found);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(found)
}

fn run_zword_sweep(
    binary: &Path,
    zword: Option<&Path>,
    store: Option<&Path>,
    query: &str,
    limit: usize,
    existing: &BTreeSet<String>,
) -> Result<Vec<(String, String)>> {
    let exe = zword.ok_or_else(|| anyhow!("zword.exe not found (set ZWORD_BIN or put zword on PATH)"))?;
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    let page_size = 32usize;
    for page in 0..20usize {
        let offset = page * page_size;
        let mut cmd = Command::new(exe);
        cmd.arg("find-string")
            .arg(binary)
            .arg(query)
            .arg("--offset")
            .arg(offset.to_string())
            .arg("--limit")
            .arg(page_size.to_string());
        if let Some(s) = store {
            cmd.arg("--store").arg(s);
        }
        let out = run_with_timeout(cmd, None, Duration::from_secs(60))?;
        if !out.success && out.stdout.trim().is_empty() {
            if page == 0 {
                bail!("{}", first_error_line(&out.stderr));
            }
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(&out.stdout) else {
            if page == 0 {
                bail!("parse zword find-string JSON: {}", first_error_line(&out.stdout));
            }
            break;
        };
        if let Some(strings) = v.get("strings").and_then(Value::as_array) {
            if strings.is_empty() {
                break;
            }
            for item in strings {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("").trim();
                let Some(funcs) = item.get("functions").and_then(Value::as_array) else {
                    continue;
                };
                for f in funcs {
                    let Some(addr) = f.get("address").and_then(Value::as_str) else {
                        continue;
                    };
                    let key = addr.to_ascii_lowercase();
                    if existing.contains(&key) || !seen.insert(key) {
                        continue;
                    }
                    let short_text: String = text.chars().take(28).collect();
                    let label = if short_text.is_empty() {
                        addr.to_string()
                    } else {
                        format!("{short_text} ({addr})")
                    };
                    found.push((addr.to_string(), label));
                    if found.len() >= limit {
                        return Ok(found);
                    }
                }
            }
        } else {
            break;
        }
        if v.get("next_offset").is_none_or(Value::is_null) {
            break;
        }
    }
    Ok(found)
}

pub fn serve(opts: ServeOptions, runner: Arc<dyn TargetRunner + Send + Sync>) -> Result<RunState> {
    fs::create_dir_all(&opts.out_dir).with_context(|| format!("create {}", opts.out_dir.display()))?;
    let lock_path = opts.out_dir.join(RUN_LOCK_FILE);
    let _lock = ProcessLock::try_acquire(&lock_path, "sub-rex64-run", format!("pid-{}", std::process::id()))?
        .ok_or_else(|| anyhow!("another controller is already running in {}", opts.out_dir.display()))?;

    let agents_path = opts.agents_file.clone().unwrap_or_else(|| opts.out_dir.join(AGENTS_FILE));
    let agents = load_agents(&agents_path);
    let run_path = opts.out_dir.join(RUN_FILE);
    let mut state = match fs::read_to_string(&run_path).ok().and_then(|s| serde_json::from_str::<RunState>(&s).ok()) {
        Some(mut prev) => {
            // Resume: keep stages and artifacts, requeue tasks that were running when the last controller died.
            for t in &mut prev.tasks {
                if t.state == TaskState::Running {
                    t.state = TaskState::Queued;
                    t.worker = None;
                    t.note = Some("requeued after restart".into());
                }
            }
            for w in &mut prev.workers {
                w.clear();
            }
            prev.agents = agents;
            prev.stopping = false;
            prev.event("Controller restarted; progress kept", None, None);
            prev
        }
        None => {
            let run_id = format!("run-{}", now_iso_utc().replace([':', '-'], ""));
            let mut st = RunState::new(
                run_id,
                opts.title.clone(),
                opts.binary.to_string_lossy().into_owned(),
                opts.nodes.clone(),
                agents,
            );
            st.settings.retry_limit = opts.retry_limit;
            st.apply(ControlCommand::SetWorkers { count: opts.workers });
            st.event(format!("Run created with {} targets", st.counts.total_targets), None, None);
            st
        }
    };
    state.live = true;
    for cmd in opts.initial.clone() {
        state.apply(cmd);
    }
    state.recompute();
    write_json_atomic(&run_path, &serde_json::to_value(&state)?)?;

    let commands_path = opts.out_dir.join(COMMANDS_FILE);
    let (tx, rx) = mpsc::channel::<(String, TaskOutcome)>();
    let mut last_write = Instant::now();

    loop {
        let mut dirty = false;
        let mut offset = state.commands_offset;
        for cmd in read_new_commands(&commands_path, &mut offset) {
            match cmd {
                Ok(ControlCommand::Sweep { query, limit, mode, parent, binary }) => {
                    let zword_bin = find_zword_exe();
                    let store_dir = default_zword_store();
                    let sweep_bin = binary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .unwrap_or_else(|| opts.binary.clone());
                    let existing: BTreeSet<String> = state
                        .nodes
                        .iter()
                        .filter_map(|n| n.addr.as_deref().map(|a| a.to_ascii_lowercase()))
                        .collect();
                    let user_q = query
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let root_id = parent
                        .filter(|p| state.nodes.iter().any(|n| n.id == *p))
                        .or_else(|| state.nodes.iter().find(|n| n.parent.is_none()).map(|n| n.id.clone()));
                    let opt_limit = if limit == 0 { None } else { Some(limit) };

                    match mode.as_deref().unwrap_or("whole") {
                        "classes" => {
                            let q = user_q.unwrap_or("");
                            let cap = opt_limit.unwrap_or(usize::MAX);
                            match run_zword_sweep_classes(
                                &sweep_bin,
                                zword_bin.as_deref(),
                                store_dir.as_deref(),
                                q,
                                cap,
                                &existing,
                            ) {
                                Ok(items) => {
                                    let mut added = 0usize;
                                    let mut hubs = BTreeSet::new();
                                    for (cname, addr, label) in items {
                                        let hub_id = format!("cls_{}", safe_name(&cname));
                                        if !state.nodes.iter().any(|n| n.id == hub_id) {
                                            state.nodes.push(fresh_node(
                                                hub_id.clone(),
                                                root_id.clone(),
                                                cname,
                                                None,
                                                false,
                                            ));
                                        }
                                        hubs.insert(hub_id.clone());
                                        let nid = format!("sw_{}", addr.trim_start_matches("0x").to_ascii_lowercase());
                                        if state.nodes.iter().any(|n| n.id == nid) {
                                            continue;
                                        }
                                        state.nodes.push(fresh_node(nid, Some(hub_id), label, Some(addr), true));
                                        added += 1;
                                    }
                                    state.event(
                                        format!("Class sweep: added {added} target(s) across {} class(es)", hubs.len()),
                                        None,
                                        None,
                                    );
                                    state.recompute();
                                }
                                Err(e) => {
                                    state.event(format!("Class sweep failed: {e}"), None, None);
                                }
                            }
                        }
                        "strings" => {
                            let Some(q) = user_q else {
                                state.event("Keyword sweep needs a search term (or use Whole Binary mode)".to_string(), None, None);
                                continue;
                            };
                            let cap = opt_limit.unwrap_or(10_000);
                            match run_zword_sweep(
                                &sweep_bin,
                                zword_bin.as_deref(),
                                store_dir.as_deref(),
                                q,
                                cap,
                                &existing,
                            ) {
                                Ok(items) => {
                                    let hub_id = format!("sweep_{}", safe_name(q));
                                    if !items.is_empty() && !state.nodes.iter().any(|n| n.id == hub_id) {
                                        state.nodes.push(fresh_node(
                                            hub_id.clone(),
                                            root_id,
                                            format!("Sweep: {q}"),
                                            None,
                                            false,
                                        ));
                                    }
                                    let mut added = 0usize;
                                    for (addr, label) in items {
                                        let nid = format!("sw_{}", addr.trim_start_matches("0x").to_ascii_lowercase());
                                        if state.nodes.iter().any(|n| n.id == nid) {
                                            continue;
                                        }
                                        state.nodes.push(fresh_node(nid, Some(hub_id.clone()), label, Some(addr), true));
                                        added += 1;
                                    }
                                    state.event(
                                        format!("Keyword sweep '{q}': added {added} new target(s)"),
                                        None,
                                        None,
                                    );
                                    state.recompute();
                                }
                                Err(e) => {
                                    state.event(format!("Sweep failed: {e}"), None, None);
                                }
                            }
                        }
                        _ => {
                            // Whole Binary: real zword sweep-prepare -> sweep-page (zero hardcoded keywords, zero caps)
                            match run_zword_whole_sweep(
                                &sweep_bin,
                                zword_bin.as_deref(),
                                store_dir.as_deref(),
                                opt_limit,
                                &existing,
                            ) {
                                Ok((total_candidates, items)) => {
                                    let mut added = 0usize;
                                    let mut regions = BTreeSet::new();
                                    for (region, addr, label) in items {
                                        let hub_id = format!("reg_{}", safe_name(&region));
                                        if !state.nodes.iter().any(|n| n.id == hub_id) {
                                            state.nodes.push(fresh_node(
                                                hub_id.clone(),
                                                root_id.clone(),
                                                region,
                                                None,
                                                false,
                                            ));
                                        }
                                        regions.insert(hub_id.clone());
                                        let nid = format!("sw_{}", addr.trim_start_matches("0x").to_ascii_lowercase());
                                        if state.nodes.iter().any(|n| n.id == nid) {
                                            continue;
                                        }
                                        state.nodes.push(fresh_node(nid, Some(hub_id), label, Some(addr), true));
                                        added += 1;
                                    }
                                    state.event(
                                        format!(
                                            "Whole-binary sweep ({total_candidates} discovered in binary): added {added} new target(s) across {} region(s)",
                                            regions.len()
                                        ),
                                        None,
                                        None,
                                    );
                                    state.recompute();
                                }
                                Err(e) => {
                                    state.event(format!("Whole-binary sweep failed: {e}"), None, None);
                                }
                            }
                        }
                    }
                }
                Ok(c) => state.apply(c),
                Err(e) => state.event(e, None, None),
            }
            dirty = true;
        }
        state.commands_offset = offset;

        while let Some((ti, slot, agent)) = state.next_assignment() {
            let task_id = state.tasks[ti].id.clone();
            let target = state.tasks[ti].target.clone();
            let stage = state.node(&target).map(|n| n.stage).unwrap_or(Stage::Selected);
            let Some(job) = state.start(ti, slot, agent) else {
                dirty = true;
                continue;
            };
            dirty = true;
            let tx = tx.clone();
            let runner = Arc::clone(&runner);
            let out_dir = opts.out_dir.clone();
            let binary = state
                .node(&target)
                .and_then(|n| n.binary_path.as_deref())
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| opts.binary.clone());
            let binary_name = binary
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| state.binary.clone());
            let agent_timeout = Duration::from_secs(state.settings.agent_timeout_s);
            let verify_timeout = Duration::from_secs(state.settings.verify_timeout_s);
            thread::spawn(move || {
                let outcome = match job {
                    Job::Decompile { addr } => run_decompile(runner.as_ref(), &binary, &out_dir, &target, &addr),
                    Job::FreezeChecks { label, addr, agent, model, effort } => run_freeze_checks(
                        &out_dir,
                        &binary_name,
                        &target,
                        &label,
                        &addr,
                        &agent,
                        model,
                        effort,
                        agent_timeout,
                    ),
                    Job::Rewrite { label, addr, agent, model, effort, repair_log } => run_rewrite(
                        &out_dir,
                        &binary_name,
                        &target,
                        &label,
                        &addr,
                        &agent,
                        model,
                        effort,
                        repair_log,
                        agent_timeout,
                    ),
                    Job::Verify => run_verify(&out_dir, &target, verify_timeout),
                    Job::Deliver => run_deliver(&out_dir, &target, stage),
                };
                let _ = tx.send((task_id, outcome));
            });
        }

        match rx.recv_timeout(IDLE_TICK) {
            Ok((task_id, outcome)) => {
                state.finish(&task_id, outcome);
                dirty = true;
                while let Ok((tid, out)) = rx.try_recv() {
                    state.finish(&tid, out);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }

        let running = state.running_count();
        let done = (state.stopping && running == 0)
            || (opts.exit_when_idle && running == 0 && (state.queued_count() == 0 || state.paused));
        if dirty || running > 0 || last_write.elapsed() > Duration::from_secs(1) || done {
            if done {
                state.live = false;
                state.event("Controller stopped", None, None);
            }
            state.recompute();
            if let Ok(val) = serde_json::to_value(&state)
                && write_json_atomic(&run_path, &val).is_ok()
            {
                last_write = Instant::now();
            } else if done {
                let _ = write_json_atomic(&run_path, &serde_json::to_value(&state)?);
                last_write = Instant::now();
            }
        }
        if done {
            break;
        }
    }
    Ok(state)
}

/// CLI: `sub-nano-rust serve-run --out-dir <dir> --binary <exe> (--graph <graph.json> | --targets a,b)
/// [--agents agents.json] [--workers N] [--retry-limit N] [--queue decompile|rewrite|verify|deliver|all]
/// [--agent <id>] [--store <zword store>] [--zword <zword.exe>] [--title T] [--exit-when-idle]`
pub fn serve_cli(args: &[String]) -> Result<String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok("usage: sub-nano-rust serve-run --out-dir <dir> --binary <exe> (--graph <graph.json> | --targets a,b) \
[--agents agents.json] [--workers N] [--retry-limit N] [--queue <action>] [--agent <id>] [--store <dir>] [--zword <exe>] \
[--title T] [--exit-when-idle]"
            .into());
    }
    let out_dir = PathBuf::from(cli_value_arg(args, "--out-dir").context("--out-dir is required")?);
    let binary = PathBuf::from(cli_value_arg(args, "--binary").context("--binary is required")?);
    let nodes = if let Some(g) = cli_value_arg(args, "--graph") {
        let raw = fs::read_to_string(&g).with_context(|| format!("read {g}"))?;
        nodes_from_graph(&serde_json::from_str(&raw).with_context(|| format!("parse {g}"))?)
    } else if let Some(t) = cli_value_arg(args, "--targets") {
        nodes_from_targets(&t.split(',').map(str::to_string).collect::<Vec<_>>())
    } else if out_dir.join(RUN_FILE).is_file() {
        Vec::new() // resuming an existing run
    } else {
        bail!("give --graph <graph.json> or --targets <a,b,...>");
    };
    let workers = cli_value_arg(args, "--workers").and_then(|v| v.parse().ok()).unwrap_or(1);
    let retry_limit = cli_value_arg(args, "--retry-limit").and_then(|v| v.parse().ok()).unwrap_or(3);
    let mut initial = Vec::new();
    if let Some(q) = cli_value_arg(args, "--queue") {
        let action: Action = serde_json::from_value(Value::String(q.clone()))
            .map_err(|_| anyhow!("--queue must be decompile, rewrite, verify, deliver or all"))?;
        let targets: Vec<String> = nodes.iter().filter(|n| n.is_target).map(|n| n.id.clone()).collect();
        initial.push(ControlCommand::Queue {
            targets,
            action,
            agent: cli_value_arg(args, "--agent"),
            model: cli_value_arg(args, "--model"),
            effort: cli_value_arg(args, "--effort"),
        });
    }
    let default_store = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".zword"))
        .filter(|p| p.is_dir());
    let store_opt = cli_value_arg(args, "--store")
        .map(PathBuf::from)
        .or(default_store);
    let runner = ZwordTargetRunner::from_options(
        cli_value_arg(args, "--zword").map(PathBuf::from).as_deref(),
        store_opt.as_deref(),
        true,
    );
    let title = cli_value_arg(args, "--title").unwrap_or_else(|| {
        binary.file_name().and_then(|n| n.to_str()).unwrap_or("Sub-REx64").to_string()
    });
    let state = serve(
        ServeOptions {
            out_dir: out_dir.clone(),
            binary,
            title,
            nodes,
            agents_file: cli_value_arg(args, "--agents").map(PathBuf::from),
            workers,
            retry_limit,
            exit_when_idle: args.iter().any(|a| a == "--exit-when-idle"),
            initial,
        },
        Arc::new(runner),
    )?;
    Ok(serde_json::to_string_pretty(&json!({
        "run_id": state.run_id,
        "out_dir": out_dir.to_string_lossy(),
        "counts": state.counts,
    }))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_loop::TargetOutput;

    struct FakeRunner;
    impl TargetRunner for FakeRunner {
        fn run_target(&self, _binary: &Path, target: &str) -> std::result::Result<TargetOutput, String> {
            if target == "0xbad000" {
                return Err("stored graph exceeds load limits".into());
            }
            Ok(TargetOutput {
                target: target.to_string(),
                binary_name: "fake.exe".into(),
                function_name: None,
                address: Some(target.to_string()),
                summary: format!("{target}: 3 line(s)"),
                exports: vec![],
                decompile_snippet: "uint64_t f(uint64_t a) {\n    return a + 1;\n}".into(),
                xrefs: vec!["call 0x1 -> f".into()],
            })
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sub-rex64-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn opts(dir: &Path, targets: &[&str], initial: Vec<ControlCommand>, agents: Option<PathBuf>) -> ServeOptions {
        ServeOptions {
            out_dir: dir.to_path_buf(),
            binary: dir.join("fake.exe"),
            title: "test".into(),
            nodes: nodes_from_targets(&targets.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
            agents_file: agents,
            workers: 2,
            retry_limit: 2,
            exit_when_idle: true,
            initial,
        }
    }

    #[test]
    fn graph_import_dedupes_addresses_and_cleans_labels() {
        let g = json!({"nodes": [
            {"id": "root", "parent": null, "label": "Game.exe"},
            {"id": "police", "parent": "root", "label": "Police (Slice 3)"},
            {"id": "cop", "parent": "police", "label": "Cop car refs", "description": "sub_141105ca0 decompiled"},
            {"id": "rust_cop", "parent": "cop", "label": "Rust: f (29/29 PASS)", "description": "rewrite of sub_141105ca0"},
            {"id": "jump", "parent": "root", "label": "Jump (data ref)", "description": "0x144d665d0", "data_ref": true},
            {"id": "wl", "parent": "police", "label": "WantedLevel refs (2/2 PASS)", "description": "sub_140625160"}
        ]});
        let nodes = nodes_from_graph(&g);
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["root", "police", "cop", "jump", "wl"]);
        let targets: Vec<&str> = nodes.iter().filter(|n| n.is_target).map(|n| n.id.as_str()).collect();
        assert_eq!(targets, vec!["cop", "wl"]);
        assert_eq!(nodes[4].label, "WantedLevel refs");
        assert!(nodes.iter().all(|n| n.stage == Stage::Discovered));
    }

    #[test]
    fn rewrite_never_picks_an_agent_by_itself() {
        let dir = temp_dir("no-default-agent");
        let st = serve(
            opts(&dir, &["0xaaa111"], vec![ControlCommand::Queue {
                targets: vec!["0xaaa111".into()],
                action: Action::All,
                agent: None,
                model: None,
                effort: None,
            }], None),
            Arc::new(FakeRunner),
        )
        .unwrap();
        assert_eq!(st.counts.decompiled, 1);
        assert_eq!(st.counts.blocked, 1);
        assert!(st.tasks.iter().any(|t| t.action == Action::FreezeChecks && t.state == TaskState::Blocked));
        assert!(st.tasks.iter().any(|t| t.action == Action::Rewrite && t.state == TaskState::Blocked));
        let rewrite = st.tasks.iter().find(|t| t.action == Action::Rewrite).unwrap();
        assert_eq!(rewrite.state, TaskState::Blocked);
        assert!(rewrite.note.as_deref().unwrap().contains("pick"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decompile_failure_marks_target_failed_and_workers_follow_commands() {
        let dir = temp_dir("fail-and-workers");
        let st = serve(
            opts(&dir, &["0xbad000", "0xaaa222"], vec![
                ControlCommand::SetWorkers { count: 3 },
                ControlCommand::Queue {
                    targets: vec!["0xbad000".into(), "0xaaa222".into()],
                    action: Action::Decompile,
                    agent: None,
                    model: None,
                    effort: None,
                },
            ], None),
            Arc::new(FakeRunner),
        )
        .unwrap();
        assert_eq!(st.settings.workers, 3);
        assert_eq!(st.counts.failed, 1);
        assert_eq!(st.counts.decompiled, 1);
        assert_eq!(st.counts.total_targets, 2);
        let bad = st.nodes.iter().find(|n| n.id == "0xbad000").unwrap();
        assert!(bad.last_error.as_deref().unwrap().contains("load limits"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_and_pause_are_respected() {
        let mut st = RunState::new("r".into(), "t".into(), "b".into(), nodes_from_targets(&["0xaaa333".into()]), vec![]);
        st.apply(ControlCommand::Pause);
        st.apply(ControlCommand::Queue { targets: vec!["0xaaa333".into()], action: Action::Decompile, agent: None, model: None, effort: None });
        assert!(st.next_assignment().is_none());
        assert_eq!(st.counts.queued, 1);
        let tid = st.tasks[0].id.clone();
        st.apply(ControlCommand::Cancel { task: tid });
        assert_eq!(st.tasks[0].state, TaskState::Cancelled);
        assert_eq!(st.counts.queued, 0);
        st.apply(ControlCommand::Resume);
        assert!(st.next_assignment().is_none());
    }

    #[test]
    fn parses_rust_test_counts_and_rust_blocks() {
        assert_eq!(parse_test_counts("running 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored"), Some((3, 0)));
        assert_eq!(parse_test_counts("test result: FAILED. 1 passed; 2 failed; 0 ignored"), Some((1, 2)));
        let reply = "Sure:\n```rust\npub fn f() -> u8 { 1 }\n```\nDone";
        assert_eq!(extract_rust_block(reply).as_deref(), Some("pub fn f() -> u8 { 1 }\n"));
        assert!(extract_rust_block("no code here").is_none());
    }

    #[test]
    fn resolves_ascii_and_utf16_strings_from_pe64() {
        let dir = temp_dir("pe-strings");
        let bin = dir.join("fake.exe");
        let mut buf = vec![0u8; 0x600];
        // DOS header
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        // PE header (PE32+)
        let pe = 0x80usize;
        buf[pe..pe + 4].copy_from_slice(b"PE\0\0");
        buf[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        buf[pe + 20..pe + 22].copy_from_slice(&0xf0u16.to_le_bytes()); // optional header size
        let opt = pe + 24;
        buf[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes()); // PE32+
        buf[opt + 24..opt + 32].copy_from_slice(&0x14000_0000u64.to_le_bytes()); // ImageBase
        // Section header: .rdata at RVA 0x1000, raw 0x200, size 0x400
        let sec = opt + 0xf0;
        buf[sec..sec + 6].copy_from_slice(b".rdata");
        buf[sec + 8..sec + 12].copy_from_slice(&0x400u32.to_le_bytes());
        buf[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[sec + 16..sec + 20].copy_from_slice(&0x400u32.to_le_bytes());
        buf[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        // ASCII at raw 0x200 -> VA 0x140001000
        buf[0x200..0x207].copy_from_slice(b"POLICE\0");
        // UTF-16LE at raw 0x220 -> VA 0x140001020
        for (i, ch) in "SetWanted".encode_utf16().enumerate() {
            buf[0x220 + i * 2..0x220 + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
        }
        fs::write(&bin, &buf).unwrap();
        let map = resolve_pe_strings(&bin, "cmp(a, 0x140001000); fn(0x140001020);");
        assert_eq!(map.get("0x140001000").map(String::as_str), Some("\"POLICE\""));
        assert_eq!(map.get("0x140001020").map(String::as_str), Some("L\"SetWanted\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_verify_log_strips_test_paths_and_source() {
        let raw = "$ rustc --test\n\
                   error[E0308]: mismatched types\n\
                     --> verify/0x1_harness.rs:42:5\n\
                     --> checks/0x1.rs:10:5\n\
                   test frozen_tests::adds ... FAILED\n\
                   assertion `left == right` failed\n\
                     left: 0\n\
                    right: 4\n";
        let s = sanitize_verify_log(raw);
        assert!(s.contains("mismatched types"));
        assert!(s.contains("left: 0"));
        assert!(s.contains("right: 4"));
        assert!(!s.contains("checks/0x1.rs"));
        assert!(!s.contains("_harness.rs"));
        assert!(!s.contains("-->"));
    }

    /// Full brick-wall pipeline: Test Designer and Author see separate prompts and output separate files;
    /// Verify gates on both and compiles them together with real rustc.
    #[cfg(windows)]
    #[test]
    fn full_pipeline_with_user_chosen_agent_reaches_delivered() {
        let dir = temp_dir("pipeline");
        let ps_script = dir.join("stand_in.ps1");
        fs::write(
            &ps_script,
            "$p = [IO.File]::ReadAllText($args[0])\n\
             $fence = [string]::new([char]96, 3)\n\
             if ($p -match 'TEST DESIGNER') {\n\
               Write-Output \"${fence}rust`n#[cfg(test)]`nmod frozen_tests {`n    use super::*;`n    #[test]`n    fn adds() { assert_eq!(add_one(1), 2); }`n}`n$fence\"\n\
             } else {\n\
               Write-Output \"${fence}rust`npub fn add_one(a: u64) -> u64 { a + 1 }`n$fence\"\n\
             }\n",
        )
        .unwrap();
        let agents = dir.join("agents.json");
        fs::write(
            &agents,
            serde_json::to_string(&json!({"agents": [
                {"id": "stand-in", "label": "Stand-in", "command": ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ps_script.to_string_lossy(), "{prompt_file}"]}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let st = serve(
            opts(&dir, &["0xaaa444"], vec![ControlCommand::Queue {
                targets: vec!["0xaaa444".into()],
                action: Action::All,
                agent: Some("stand-in".into()),
                model: None,
                effort: None,
            }], Some(agents)),
            Arc::new(FakeRunner),
        )
        .unwrap();
        let n = st.nodes.iter().find(|n| n.id == "0xaaa444").unwrap();
        assert_eq!(n.stage, Stage::Delivered, "events: {:?}", st.events);
        assert!(n.decompiled && n.checks_frozen && n.rewritten);
        assert_eq!((n.tests_passed, n.tests_total), (1, 1));
        assert_eq!(st.counts.delivered, 1);
        assert!(dir.join("checks").join("0xaaa444.rs").is_file());
        assert!(dir.join("rewrites").join("0xaaa444.rs").is_file());
        assert!(dir.join("delivered").join("0xaaa444.rs").is_file());
        let delivered = fs::read_to_string(dir.join("delivered").join("0xaaa444.rs")).unwrap();
        assert!(!delivered.contains("#[cfg(test)]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_pipeline_options_and_durable_claims() {
        let mut st = RunState::new(
            "r1".into(),
            "Test".into(),
            "bin.exe".into(),
            nodes_from_targets(&["0x1000".into()]),
            vec![],
        );
        st.apply(ControlCommand::SetWorkers { count: 16 });
        assert_eq!(st.settings.workers, 16);
        assert_eq!(st.workers.len(), 16);

        st.apply(ControlCommand::SetPipelineOptions {
            pipeline_mode: Some(PipelineMode::SinglePass),
            leaf_first: Some(false),
            verify_enabled: Some(false),
            berry_guard: Some(false),
        });
        assert_eq!(st.settings.pipeline_mode, PipelineMode::SinglePass);
        assert!(!st.settings.leaf_first);
        assert!(!st.settings.verify_enabled);
        assert!(!st.settings.berry_guard);

        // Claim tracking on Decompile -> SinglePass -> Rewrite -> Deliver (no verify/freeze)
        let tid_target = st.nodes[0].id.clone();
        st.apply(ControlCommand::Queue {
            targets: vec![tid_target.clone()],
            action: Action::Decompile,
            agent: None,
            model: None,
            effort: None,
        });
        let (ti, slot, agent) = st.next_assignment().unwrap();
        let tid = st.tasks[ti].id.clone();
        let _ = st.start(ti, slot, agent).unwrap();
        assert_eq!(st.nodes[0].claimed_by.as_deref(), Some("W0"));

        // Make a chained SinglePass decompile complete -> should queue Rewrite (NOT FreezeChecks)
        st.tasks[ti].chain = true;
        st.finish(&tid, TaskOutcome::Decompiled { path: "d.json".into(), summary: "ok".into() });
        assert!(st.nodes[0].claimed_by.is_none());
        assert!(st.tasks.iter().any(|t| t.action == Action::Rewrite && t.state.is_active()));
        assert!(!st.tasks.iter().any(|t| t.action == Action::FreezeChecks && t.state.is_active()));

        // Completing Rewrite with verify_enabled=false should queue Deliver directly
        let r_idx = st.tasks.iter().position(|t| t.action == Action::Rewrite && t.state.is_active()).unwrap();
        let r_id = st.tasks[r_idx].id.clone();
        st.finish(&r_id, TaskOutcome::Rewritten { path: "r.rs".into() });
        assert!(st.tasks.iter().any(|t| t.action == Action::Deliver && t.state.is_active()));
        assert!(!st.tasks.iter().any(|t| t.action == Action::Verify && t.state.is_active()));

        let d_idx = st.tasks.iter().position(|t| t.action == Action::Deliver && t.state.is_active()).unwrap();
        let d_id = st.tasks[d_idx].id.clone();
        st.finish(&d_id, TaskOutcome::Delivered { path: "del.rs".into() });
        assert_eq!(st.nodes[0].stage, Stage::Delivered);
        assert_eq!(st.nodes[0].verified_result.as_deref(), Some("skipped (verify off)"));
    }

    #[test]
    fn graph_import_preserves_dotnet_decompiled_targets() {
        let g = json!({
            "nodes": [
                {"id": "root", "parent": null, "label": "desk", "data_ref": true},
                {"id": "bin_0_icondeck_exe", "parent": "root", "label": "IconDeck.exe", "data_ref": true},
                {
                    "id": "bin_0_icondeck_exe_cs_0",
                    "parent": "bin_0_icondeck_exe",
                    "label": "IconDeck.decompiled",
                    "is_target": true,
                    "stage": "decompiled",
                    "decompiled": true,
                    "artifacts": {"decompile": "dotnet_decompiled/bin_0_icondeck_exe/IconDeck.decompiled.cs"}
                },
                {
                    "id": "bin_0_icondeck_exe_cs_1",
                    "parent": "bin_0_icondeck_exe",
                    "label": "GlobalSessionManager",
                    "decompiled": true,
                    "artifacts": {"decompile": "dotnet_decompiled/bin_0_icondeck_exe/GlobalSessionManager.cs"}
                }
            ]
        });
        let nodes = nodes_from_graph(&g);
        assert_eq!(nodes.len(), 4);
        assert!(!nodes[0].is_target);
        assert!(!nodes[1].is_target);
        assert!(nodes[2].is_target);
        assert!(nodes[2].decompiled);
        assert_eq!(nodes[2].stage, Stage::Decompiled);
        assert_eq!(
            nodes[2].artifacts.decompile.as_deref(),
            Some("dotnet_decompiled/bin_0_icondeck_exe/IconDeck.decompiled.cs")
        );
        assert!(nodes[3].is_target);
        assert_eq!(nodes[3].stage, Stage::Decompiled);
    }

    #[test]
    fn discovered_promotes_to_selected_only_when_queued_and_preserves_edges() {
        let g = json!({
            "nodes": [
                {"id": "root", "parent": null, "label": "desk", "data_ref": true},
                {"id": "bin_0", "parent": "root", "label": "TaskbarTap.dll", "data_ref": true},
                {
                    "id": "fn_leaf",
                    "parent": "bin_0",
                    "label": "sub_14001000",
                    "is_target": true,
                    "stage": "discovered",
                    "callers": ["fn_caller"],
                    "callees": []
                },
                {
                    "id": "fn_caller",
                    "parent": "bin_0",
                    "label": "sub_14002000",
                    "is_target": true,
                    "stage": "discovered",
                    "callers": [],
                    "callees": ["fn_leaf"]
                }
            ]
        });
        let nodes = nodes_from_graph(&g);
        let mut st = RunState::new("r".into(), "desk".into(), "TaskbarTap.dll".into(), nodes, vec![]);
        st.recompute();
        assert_eq!(st.counts.discovered, 2);
        assert_eq!(st.counts.selected, 0);
        assert_eq!(st.node("fn_caller").unwrap().callees, vec!["fn_leaf"]);
        assert_eq!(st.node("fn_leaf").unwrap().callers, vec!["fn_caller"]);

        // Queuing ONLY fn_leaf promotes ONLY fn_leaf from Discovered -> Selected!
        st.apply(ControlCommand::Queue {
            targets: vec!["fn_leaf".into()],
            action: Action::Decompile,
            agent: None,
            model: None,
            effort: None,
        });
        st.recompute();
        assert_eq!(st.counts.discovered, 1);
        assert_eq!(st.counts.selected, 1);
        assert_eq!(st.node("fn_leaf").unwrap().stage, Stage::Selected);
        assert_eq!(st.node("fn_caller").unwrap().stage, Stage::Discovered);
    }

    #[test]
    fn per_node_binary_path_and_failed_requeue_reset() {
        let g = json!({
            "nodes": [
                {"id": "root", "parent": null, "label": "IconDeck", "data_ref": true},
                {"id": "bin_5", "parent": "root", "label": "TaskbarTap.dll", "binary_path": "C:/App/TaskbarTap.dll", "data_ref": true},
                {
                    "id": "fn_tap",
                    "parent": "bin_5",
                    "label": "sub_180001010",
                    "description": "0x180001010",
                    "binary_path": "C:/App/TaskbarTap.dll",
                    "is_target": true,
                    "stage": "discovered"
                }
            ]
        });
        let nodes = nodes_from_graph(&g);
        let mut st = RunState::new("r".into(), "IconDeck".into(), "IconDeckHost.exe".into(), nodes, vec![]);
        assert_eq!(
            st.node("fn_tap").unwrap().binary_path.as_deref(),
            Some("C:/App/TaskbarTap.dll")
        );

        // Simulate failed target -> re-queue must reset stage to Selected and clear last_error
        st.node_mut("fn_tap").unwrap().stage = Stage::Failed;
        st.node_mut("fn_tap").unwrap().last_error = Some("wrong binary".into());
        st.apply(ControlCommand::Queue {
            targets: vec!["fn_tap".into()],
            action: Action::Decompile,
            agent: None,
            model: None,
            effort: None,
        });
        assert_eq!(st.node("fn_tap").unwrap().stage, Stage::Selected);
        assert!(st.node("fn_tap").unwrap().last_error.is_none());
    }
}
