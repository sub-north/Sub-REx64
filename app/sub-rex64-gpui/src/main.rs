#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Native Desktop App — pure Rust + `gpui-kit` (zero browser/WebView/HTML/JS).
//! Direct controller & truthful live viewer for `sub-nano-rust serve-run` (`run.json` + `commands.jsonl`).

extern crate gpui_kit as gpui;

mod binary_router;
mod progressive_graph;
mod sky;
mod state;
mod telemetry;

/// Single branding constant for window title and top-left header badge.
const APP_BRAND: &str = "Sub-REx64";

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use progressive_graph::{
    DEFAULT_PAGE_SIZE, DepthIntent, FrameRequest, GraphFrame, GraphIndex, GraphItem,
    NavigationState, depth_intent,
};
use sky::{BgStar, LaidOutNode, Vec3};
use binary_router::{BuildGraphOptions, IndexingStatus};
use state::{
    Action, AgentSpec, ControlCommand, DecompileView, NodeStatus, PcTelemetry, PipelineMode,
    RunCounts, RunState, RunSummary, SkyNode, Stage, TaskState, UiPrefs, build_sky_nodes,
    cluster_color_hsl, delete_run, discover_workspace_root, expand_with_dependencies, filter_sky_nodes,
    list_runs, load_run, load_ui_prefs, read_artifact_text, read_decompile_artifact,
    save_ui_prefs, send_command, spawn_new_run_background, start_controller_resume,
    subtree_leaf_caller_counts, target_ids_for_node, verified_pct,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct SubRex64App {
    root: PathBuf,
    runs: Vec<RunSummary>,
    active_run_dir: Option<PathBuf>,
    run: Option<RunState>,
    sky_nodes: Vec<SkyNode>,
    graph_index: GraphIndex,
    nav: NavigationState,
    frame_nodes: Vec<SkyNode>,
    current_frame: GraphFrame,
    layout: Vec<LaidOutNode>,
    bg_stars: Vec<BgStar>,

    // Telemetry (refreshed in background every 5s)
    telemetry: Arc<Mutex<PcTelemetry>>,

    // Selection (multi-select target IDs)
    selected_targets: BTreeSet<String>,
    focused_node_id: Option<String>,
    hovered_idx: Option<usize>,

    // Explicit user-chosen rewrite agent, model & reasoning effort (ALWAYS start None — never defaulted!)
    selected_agent: Option<String>,
    selected_model: Option<String>,
    selected_effort: Option<String>,
    show_agent_menu: bool,
    show_model_menu: bool,
    show_effort_menu: bool,
    open_worker_menu: Option<usize>,
    show_run_menu: bool,

    // UI panels (compact corner pills by default so the sky owns the screen)
    show_workers_drawer: bool,
    show_telemetry_drawer: bool,
    show_inspector: bool,
    show_new_run: bool,
    show_sweep_modal: bool,
    sweep_input: Entity<InputState>,
    sweep_limit: usize, // 0 = All (uncapped)
    sweep_mode: u8,     // 0 = whole, 1 = keyword (strings), 2 = classes (RTTI)

    // Manual discovery & non-destructive view toggles (100% user-controlled)
    sweep_native_enabled: bool,
    unpack_dotnet_enabled: bool,
    skip_native_host_on_dotnet: bool,
    group_by_classes: bool,
    include_dependencies: bool,
    hide_runtime: bool,
    deduplicate: bool,

    // Live subsystem LED health cache + Phase-1 background graph indexer status
    zword_path: Option<PathBuf>,
    ilspy_path: Option<PathBuf>,
    selected_led: Option<u8>, // 0=Zword, 1=ILSpy, 2=Controller, 3=Workers
    indexing: Arc<Mutex<IndexingStatus>>,

    // Camera & motion
    mode_2d: bool,
    morph_2d: f32,
    auto_orbit: bool,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    focus3: Vec3,
    focus3_target: Vec3,
    focus2: Point<f32>,
    focus2_target: Point<f32>,
    dragging: bool,
    drag_moved: bool,
    last_mouse: Point<Pixels>,
    canvas_bounds: Bounds<Pixels>,
    started_at: Instant,
    last_tick: Instant,

    // Search
    search_input: Entity<InputState>,
    search_query: String,

    // New run modal inputs
    new_run_name: Entity<InputState>,
    new_run_title: Entity<InputState>,
    new_run_binary: Entity<InputState>,
    new_run_targets: Entity<InputState>,
    new_run_workers: usize,

    // Cached artifact preview for focused node
    cached_artifact_for: Option<(String, String)>,
    cached_decompile: Option<DecompileView>,
    cached_frozen_checks: Option<String>,
    cached_rewrite: Option<String>,
    cached_verify_log: Option<String>,

    // Live polling state
    last_poll: Instant,
    last_runs_refresh: Instant,
    toast: Option<(String, Instant)>,
    _subscriptions: Vec<Subscription>,
}

impl SubRex64App {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = discover_workspace_root();
        let prefs = load_ui_prefs(&root);
        let runs = list_runs(&root);
        let active_run_dir = runs.first().map(|r| r.dir.clone());
        let run = active_run_dir.as_deref().and_then(|d| load_run(d).ok());
        let raw_sky_nodes = run.as_ref().map(build_sky_nodes).unwrap_or_default();
        let sky_nodes = filter_sky_nodes(&raw_sky_nodes, true, true);
        let graph_index = build_graph_index(&sky_nodes);
        let nav = NavigationState::new(DEFAULT_PAGE_SIZE);
        let (current_frame, frame_nodes) = compute_frame(&sky_nodes, &graph_index, &nav, "");
        let layout = sky::layout_nodes(&frame_nodes);

        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find target or address..."));
        let sweep_input = cx.new(|cx| InputState::new(window, cx).placeholder("Optional search term (blank = whole binary)"));
        let new_run_name = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. my-app"));
        let new_run_title = cx.new(|cx| InputState::new(window, cx).placeholder("Display title (optional)"));
        let new_run_binary = cx.new(|cx| InputState::new(window, cx).placeholder("Full path to .exe / binary"));
        let new_run_targets = cx.new(|cx| InputState::new(window, cx).placeholder("0x140625160, 0x141105ca0"));

        let sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().trim().to_ascii_lowercase();
                this.nav.page = 0;
                this.rebuild_frame();
                cx.notify();
            }
        });

        let telemetry = Arc::new(Mutex::new(PcTelemetry::default()));
        {
            let t_arc = Arc::clone(&telemetry);
            std::thread::spawn(move || {
                let mut sampler = telemetry::NativeSampler::new();
                loop {
                    let sample = sampler.sample();
                    if let Ok(mut guard) = t_arc.lock() {
                        *guard = sample;
                    }
                    std::thread::sleep(Duration::from_millis(400));
                }
            });
        }

        // Smooth 60 FPS animation tick + live run.json poll
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let ok = this.update(cx, |app, cx| {
                    app.tick();
                    cx.notify();
                    cx.refresh_windows();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        let now = Instant::now();
        Self {
            root,
            runs,
            active_run_dir,
            run,
            sky_nodes,
            graph_index,
            nav,
            frame_nodes,
            current_frame,
            layout,
            bg_stars: sky::make_starfield(190),
            telemetry,
            selected_targets: BTreeSet::new(),
            focused_node_id: None,
            hovered_idx: None,
            selected_agent: Some(prefs.agent),
            selected_model: Some(prefs.model),
            selected_effort: Some(prefs.effort),
            show_agent_menu: false,
            show_model_menu: false,
            show_effort_menu: false,
            open_worker_menu: None,
            show_run_menu: false,
            show_workers_drawer: false,
            show_telemetry_drawer: false,
            show_inspector: false,
            show_new_run: false,
            show_sweep_modal: false,
            sweep_input,
            sweep_limit: 0, // Uncapped ALL by default — no hidden caps
            sweep_mode: 0,
            sweep_native_enabled: true,
            unpack_dotnet_enabled: true,
            skip_native_host_on_dotnet: true,
            group_by_classes: true,
            include_dependencies: true,
            hide_runtime: true,
            deduplicate: true,
            zword_path: binary_router::find_zword_exe(),
            ilspy_path: binary_router::find_ilspycmd(),
            selected_led: None,
            indexing: Arc::new(Mutex::new(IndexingStatus::default())),
            mode_2d: false,
            morph_2d: 0.0,
            auto_orbit: true,
            yaw: 0.35,
            pitch: 0.22,
            zoom: 1.0,
            focus3: Vec3::default(),
            focus3_target: Vec3::default(),
            focus2: point(0.0, 0.0),
            focus2_target: point(0.0, 0.0),
            dragging: false,
            drag_moved: false,
            last_mouse: point(px(0.0), px(0.0)),
            canvas_bounds: Bounds::default(),
            started_at: now,
            last_tick: now,
            search_input,
            search_query: String::new(),
            new_run_name,
            new_run_title,
            new_run_binary,
            new_run_targets,
            new_run_workers: 16,
            cached_artifact_for: None,
            cached_decompile: None,
            cached_frozen_checks: None,
            cached_rewrite: None,
            cached_verify_log: None,
            last_poll: now,
            last_runs_refresh: now,
            toast: None,
            _subscriptions: vec![sub],
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;

        // Smoothly morph 3D ↔ 2D
        let target_morph = if self.mode_2d { 1.0 } else { 0.0 };
        self.morph_2d += (target_morph - self.morph_2d) * (dt * 7.5).min(1.0);

        // Gentle orbit when idle (pauses automatically when hovering a star or dragging!)
        if self.auto_orbit && !self.mode_2d && !self.dragging && self.hovered_idx.is_none() {
            self.yaw += dt * 0.075;
        }

        // Smooth camera focus easing
        let ease = (dt * 7.0).min(1.0);
        self.focus3.x += (self.focus3_target.x - self.focus3.x) * ease;
        self.focus3.y += (self.focus3_target.y - self.focus3.y) * ease;
        self.focus3.z += (self.focus3_target.z - self.focus3.z) * ease;
        self.focus2.x += (self.focus2_target.x - self.focus2.x) * ease;
        self.focus2.y += (self.focus2_target.y - self.focus2.y) * ease;

        // Expire toast
        if let Some((_, until)) = &self.toast
            && now >= *until
        {
            self.toast = None;
        }

        // Poll Phase-1 background capability graph builder
        let mut finished_dir: Option<PathBuf> = None;
        let mut failed_err: Option<String> = None;
        if let Ok(mut idx_st) = self.indexing.lock() {
            if let Some(d) = idx_st.finished_run_dir.take() {
                finished_dir = Some(d);
            }
            if let Some(e) = idx_st.failed_error.take() {
                failed_err = Some(e);
            }
        }
        if let Some(dir) = finished_dir {
            self.runs = list_runs(&self.root);
            self.select_run(dir);
            self.set_toast("Connected capability graph ready (0 queued)");
        } else if let Some(err) = failed_err {
            self.set_toast(format!("Graph indexing failed: {err}"));
        }

        // Poll run.json every 250ms
        if now.duration_since(self.last_poll) >= Duration::from_millis(250) {
            self.last_poll = now;
            self.reload_active_run();
        }
        if now.duration_since(self.last_runs_refresh) >= Duration::from_secs(3) {
            self.last_runs_refresh = now;
            self.runs = list_runs(&self.root);
        }
    }

    fn rebuild_frame(&mut self) {
        let (frame, nodes) = compute_frame(&self.sky_nodes, &self.graph_index, &self.nav, &self.search_query);
        let size_changed = nodes.len() != self.frame_nodes.len()
            || nodes.iter().zip(self.frame_nodes.iter()).any(|(a, b)| a.id != b.id);
        self.current_frame = frame;
        self.frame_nodes = nodes;
        if size_changed || self.layout.len() != self.frame_nodes.len() {
            self.layout = sky::layout_nodes(&self.frame_nodes);
            self.hovered_idx = None;
            self.focus3_target = Vec3::default();
            self.focus2_target = point(0.0, 0.0);
        }
    }

    fn rebuild_sky_from_run(&mut self) {
        if let Some(r) = &self.run {
            let raw = build_sky_nodes(r);
            self.sky_nodes = filter_sky_nodes(&raw, self.hide_runtime, self.deduplicate);
            self.graph_index = build_graph_index(&self.sky_nodes);
        } else {
            self.sky_nodes.clear();
            self.graph_index = GraphIndex::default();
        }
        self.rebuild_frame();
    }

    fn reload_active_run(&mut self) {
        let Some(dir) = self.active_run_dir.clone() else {
            return;
        };
        if let Ok(fresh) = load_run(&dir) {
            let changed_nodes = self
                .run
                .as_ref()
                .map(|old| old.nodes.len() != fresh.nodes.len() || old.run_id != fresh.run_id)
                .unwrap_or(true);
            let updated_changed = self
                .run
                .as_ref()
                .map(|old| old.updated_at != fresh.updated_at || old.live != fresh.live)
                .unwrap_or(true);
            self.run = Some(fresh);
            if updated_changed {
                if let Some(r) = &self.run {
                    let raw = build_sky_nodes(r);
                    self.sky_nodes = filter_sky_nodes(&raw, self.hide_runtime, self.deduplicate);
                    if changed_nodes {
                        self.graph_index = build_graph_index(&self.sky_nodes);
                    }
                    self.rebuild_frame();
                    self.refresh_focused_artifacts();
                }
            }
        }
    }

    fn select_run(&mut self, dir: PathBuf) {
        self.active_run_dir = Some(dir.clone());
        self.show_run_menu = false;
        self.selected_targets.clear();
        self.focused_node_id = None;
        self.cached_artifact_for = None;
        self.cached_decompile = None;
        self.cached_frozen_checks = None;
        self.cached_rewrite = None;
        self.cached_verify_log = None;
        self.focus3_target = Vec3::default();
        self.focus2_target = point(0.0, 0.0);
        self.zoom = 1.0;
        if let Ok(fresh) = load_run(&dir) {
            let raw = build_sky_nodes(&fresh);
            self.sky_nodes = filter_sky_nodes(&raw, self.hide_runtime, self.deduplicate);
            self.graph_index = build_graph_index(&self.sky_nodes);
            self.nav = NavigationState::new(DEFAULT_PAGE_SIZE);
            self.rebuild_frame();
            let unassigned: Vec<usize> = fresh
                .workers
                .iter()
                .filter(|w| w.agent.is_none())
                .map(|w| w.slot)
                .collect();
            self.run = Some(fresh);
            if !unassigned.is_empty()
                && let Some(a) = self.selected_agent.clone()
            {
                let m = self.selected_model.clone();
                let e = self.selected_effort.clone();
                for slot in unassigned {
                    self.send(
                        ControlCommand::SetWorkerAgent {
                            slot,
                            agent: Some(a.clone()),
                            model: m.clone(),
                            effort: e.clone(),
                        },
                        None,
                    );
                }
            }
        } else {
            self.run = None;
            self.sky_nodes.clear();
            self.graph_index = GraphIndex::default();
            self.nav = NavigationState::new(DEFAULT_PAGE_SIZE);
            self.frame_nodes.clear();
            self.layout.clear();
        }
    }

    fn send(&mut self, cmd: ControlCommand, ok_msg: Option<&str>) {
        let Some(dir) = self.active_run_dir.clone() else {
            self.set_toast("No run loaded");
            return;
        };
        let is_live = self.run.as_ref().is_some_and(|r| r.live);
        match send_command(&dir, &cmd) {
            Ok(()) => {
                // If the controller is stopped and the user queues work / resumes, automatically offer resume
                if !is_live
                    && matches!(cmd, ControlCommand::Queue { .. } | ControlCommand::Resume)
                    && let Some(r) = self.run.clone()
                {
                    if let Err(e) = start_controller_resume(&self.root, &dir, &r) {
                        self.set_toast(format!("Queued (controller offline: {e})"));
                    } else if let Some(m) = ok_msg {
                        self.set_toast(format!("{m} (starting controller)"));
                    }
                    return;
                }
                if let Some(m) = ok_msg {
                    if !is_live {
                        self.set_toast(format!("{m} (controller offline — press Start to apply)"));
                    } else {
                        self.set_toast(m.to_string());
                    }
                }
                self.reload_active_run();
            }
            Err(e) => self.set_toast(format!("Command failed: {e}")),
        }
    }

    fn ensure_controller_live(&mut self) {
        let (Some(dir), Some(run)) = (self.active_run_dir.clone(), self.run.clone()) else {
            self.set_toast("No run loaded");
            return;
        };
        match start_controller_resume(&self.root, &dir, &run) {
            Ok(()) => self.set_toast("Starting controller..."),
            Err(e) => self.set_toast(format!("Failed to start: {e}")),
        }
    }

    fn queue_action(&mut self, action: Action) {
        let targets: Vec<String> = self.selected_targets.iter().cloned().collect();
        if targets.is_empty() {
            self.set_toast("Click a star or cluster first");
            return;
        }
        if matches!(action, Action::Rewrite | Action::FreezeChecks) && self.selected_agent.is_none() {
            self.show_agent_menu = true;
            self.set_toast("Pick an agent first (no default agent)");
            return;
        }
        let agent = if matches!(action, Action::Rewrite | Action::FreezeChecks | Action::All) {
            self.selected_agent.clone()
        } else {
            None
        };
        let model = if agent.is_some() { self.selected_model.clone() } else { None };
        let effort = if agent.is_some() { self.selected_effort.clone() } else { None };
        let label = format!("Queued {} on {} target(s)", action.label(), targets.len());
        self.send(
            ControlCommand::Queue {
                targets,
                action,
                agent,
                model,
                effort,
            },
            Some(&label),
        );
    }

    fn focus_node(&mut self, idx: usize, shift: bool) {
        let Some(node) = self.frame_nodes.get(idx).cloned() else {
            return;
        };
        let raw_ids = target_ids_for_node(&self.sky_nodes, &node.id);
        let ids = if self.include_dependencies && !raw_ids.is_empty() {
            expand_with_dependencies(&self.sky_nodes, &raw_ids)
        } else {
            raw_ids
        };
        if shift {
            let all_selected = !ids.is_empty() && ids.iter().all(|id| self.selected_targets.contains(id));
            if all_selected {
                for id in ids {
                    self.selected_targets.remove(&id);
                }
            } else {
                for id in ids {
                    self.selected_targets.insert(id);
                }
            }
        } else {
            self.selected_targets.clear();
            for id in ids {
                self.selected_targets.insert(id);
            }
        }
        self.focused_node_id = Some(node.id.clone());
        if let Some(laid) = self.layout.get(idx) {
            self.focus3_target = laid.p3;
            self.focus2_target = laid.p2;
        }
        self.refresh_focused_artifacts();
    }

    fn refresh_focused_artifacts(&mut self) {
        let (Some(dir), Some(id), Some(run)) =
            (self.active_run_dir.clone(), self.focused_node_id.clone(), self.run.as_ref())
        else {
            return;
        };
        let key = (id.clone(), run.updated_at.clone());
        if self.cached_artifact_for.as_ref() == Some(&key) {
            return;
        }
        self.cached_artifact_for = Some(key);
        let Some(node) = self.sky_nodes.iter().find(|n| n.id == id) else {
            return;
        };
        self.cached_decompile = node
            .artifacts
            .decompile
            .as_deref()
            .and_then(|rel| read_decompile_artifact(&dir, rel));
        self.cached_frozen_checks = node
            .artifacts
            .frozen_checks
            .as_deref()
            .and_then(|rel| read_artifact_text(&dir, rel));
        self.cached_rewrite = node
            .artifacts
            .rewrite
            .as_deref()
            .and_then(|rel| read_artifact_text(&dir, rel));
        self.cached_verify_log = node
            .artifacts
            .verify_log
            .as_deref()
            .and_then(|rel| read_artifact_text(&dir, rel));
    }

    fn matches_search(&self, node: &SkyNode) -> bool {
        if self.search_query.is_empty() {
            return true;
        }
        let q = &self.search_query;
        node.label.to_ascii_lowercase().contains(q)
            || node.id.to_ascii_lowercase().contains(q)
            || node.cluster.to_ascii_lowercase().contains(q)
            || node.addr.as_deref().is_some_and(|a| a.to_ascii_lowercase().contains(q))
    }

    fn agents(&self) -> Vec<AgentSpec> {
        self.run.as_ref().map(|r| r.agents.clone()).unwrap_or_default()
    }

    fn submit_new_run(&mut self, cx: &mut Context<Self>) {
        let name = self.new_run_name.read(cx).value().to_string();
        let title = self.new_run_title.read(cx).value().to_string();
        let binary = self.new_run_binary.read(cx).value().to_string();
        let targets = self.new_run_targets.read(cx).value().to_string();
        let opts = BuildGraphOptions {
            sweep_native: self.sweep_native_enabled,
            unpack_dotnet: self.unpack_dotnet_enabled,
            skip_native_host_on_dotnet: self.skip_native_host_on_dotnet,
            include_runtime: !self.hide_runtime,
            group_by_classes: self.group_by_classes,
        };
        match spawn_new_run_background(
            self.root.clone(),
            name,
            binary,
            title,
            targets,
            self.new_run_workers,
            opts,
            Arc::clone(&self.indexing),
        ) {
            Ok(()) => {
                self.show_new_run = false;
                self.set_toast("Building connected capability graph (watch Zword / ILSpy LEDs)...");
            }
            Err(e) => self.set_toast(format!("{e}")),
        }
    }

    fn apply_global_worker_setup(&mut self, agent: &str, model: &str, effort: &str, toast: &str) {
        self.selected_agent = Some(agent.to_string());
        self.selected_model = Some(model.to_string());
        self.selected_effort = Some(effort.to_string());
        save_ui_prefs(
            &self.root,
            &UiPrefs {
                agent: agent.to_string(),
                model: model.to_string(),
                effort: effort.to_string(),
            },
        );
        let count = self.run.as_ref().map(|r| r.settings.workers).unwrap_or(0);
        for slot in 0..count {
            self.send(
                ControlCommand::SetWorkerAgent {
                    slot,
                    agent: Some(agent.to_string()),
                    model: Some(model.to_string()),
                    effort: Some(effort.to_string()),
                },
                None,
            );
        }
        self.set_toast(toast.to_string());
    }

    fn apply_global_effort(&mut self, effort: &str) {
        let agent = self.selected_agent.clone().unwrap_or_else(|| "agy".into());
        let model = self.selected_model.clone().unwrap_or_else(|| "gemini-helium".into());
        self.apply_global_worker_setup(
            &agent,
            &model,
            effort,
            &format!("All workers → {model} · {effort}"),
        );
    }

    fn toggle_pipeline_option(
        &mut self,
        pipeline_mode: Option<PipelineMode>,
        leaf_first: Option<bool>,
        verify_enabled: Option<bool>,
        berry_guard: Option<bool>,
        label: &str,
    ) {
        self.send(
            ControlCommand::SetPipelineOptions {
                pipeline_mode,
                leaf_first,
                verify_enabled,
                berry_guard,
            },
            Some(label),
        );
    }
}

// ---------------------------------------------------------------------------
// Palette helpers
// ---------------------------------------------------------------------------

fn bg_panel() -> Hsla {
    hsla(222.0 / 360.0, 0.30, 0.075, 0.88)
}

fn border_dim() -> Hsla {
    hsla(220.0 / 360.0, 0.22, 0.32, 0.38)
}

fn text_hi() -> Hsla {
    hsla(220.0 / 360.0, 0.25, 0.94, 1.0)
}

fn text_mid() -> Hsla {
    hsla(220.0 / 360.0, 0.16, 0.68, 1.0)
}

fn text_dim() -> Hsla {
    hsla(220.0 / 360.0, 0.14, 0.48, 1.0)
}

fn col_orange() -> Hsla {
    hsla(28.0 / 360.0, 0.96, 0.56, 1.0)
}

fn col_green() -> Hsla {
    hsla(112.0 / 360.0, 0.88, 0.48, 1.0)
}

fn col_delivered() -> Hsla {
    hsla(176.0 / 360.0, 0.86, 0.48, 1.0)
}

fn col_moss() -> Hsla {
    hsla(268.0 / 360.0, 0.85, 0.66, 1.0)
}

fn col_frozen() -> Hsla {
    hsla(210.0 / 360.0, 0.96, 0.64, 1.0)
}

fn col_white() -> Hsla {
    hsla(224.0 / 360.0, 1.0, 0.95, 1.0)
}

fn col_slate() -> Hsla {
    hsla(218.0 / 360.0, 0.16, 0.42, 1.0)
}

fn col_red() -> Hsla {
    hsla(352.0 / 360.0, 0.78, 0.56, 1.0)
}

fn col_amber() -> Hsla {
    hsla(44.0 / 360.0, 0.92, 0.54, 1.0)
}

fn dot_legend(color: Hsla, label: &str, count: usize, dim_when_zero: bool) -> impl IntoElement {
    let muted = dim_when_zero && count == 0;
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .bg(if muted { color.alpha(0.32) } else { color }),
        )
        .child(
            div()
                .text_xs()
                .text_color(if muted { text_dim() } else { text_hi() })
                .child(format!("{label} {count}")),
        )
}

fn meter_row(label: &str, detail: String, pct: Option<f64>, bar_color: Hsla) -> impl IntoElement {
    let frac = pct.unwrap_or(0.0).clamp(0.0, 100.0) as f32 / 100.0;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .justify_between()
                .text_xs()
                .child(div().text_color(text_mid()).child(label.to_string()))
                .child(div().text_color(text_hi()).child(detail)),
        )
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .rounded_full()
                .bg(hsla(220.0 / 360.0, 0.2, 0.22, 0.55))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(frac))
                        .rounded_full()
                        .bg(bar_color),
                ),
        )
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

impl SubRex64App {
    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .run
            .as_ref()
            .map(|r| r.title.clone())
            .unwrap_or_else(|| "No run selected".into());
        let (status_label, status_color) = match self.run.as_ref() {
            Some(r) if r.live && r.counts.workers_busy > 0 => ("WORKING", col_orange()),
            Some(r) if r.live && r.paused => ("PAUSED", col_amber()),
            Some(r) if r.live => ("LIVE", col_green()),
            Some(_) => ("OFFLINE", col_slate()),
            None => ("IDLE", col_slate()),
        };

        div()
            .w_full()
            .h(px(46.0))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .bg(hsla(222.0 / 360.0, 0.34, 0.06, 0.90))
            .border_b_1()
            .border_color(border_dim())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(col_green()))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child(APP_BRAND),
                            ),
                    )
                    // Run picker dropdown
                    .child(
                        div()
                            .relative()
                            .child(
                                Button::new("run-picker-btn")
                                    .xsmall()
                                    .ghost()
                                    .label(format!("{title} ▾"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_run_menu = !this.show_run_menu;
                                        this.show_agent_menu = false;
                                        this.open_worker_menu = None;
                                        cx.notify();
                                    })),
                            )
                            .when(self.show_run_menu, |d| {
                                let runs = self.runs.clone();
                                d.child(
                                    deferred(
                                        div()
                                            .occlude()
                                            .absolute()
                                            .top(px(30.0))
                                            .left_0()
                                            .min_w(px(230.0))
                                            .p_1()
                                            .rounded_md()
                                            .bg(bg_panel())
                                            .border_1()
                                            .border_color(border_dim())
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .children(runs.into_iter().map(|rs| {
                                                let dir = rs.dir.clone();
                                                let del_dir = rs.dir.clone();
                                                let del_name = rs.title.clone();
                                                let active = self.active_run_dir.as_ref() == Some(&dir);
                                                div()
                                                    .id(SharedString::from(format!("run-opt-{}", rs.name)))
                                                    .px_2()
                                                    .py_1p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .bg(if active {
                                                        hsla(82.0 / 360.0, 0.5, 0.2, 0.5)
                                                    } else {
                                                        transparent_black()
                                                    })
                                                    .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.select_run(dir.clone());
                                                        cx.notify();
                                                    }))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .text_xs()
                                                    .child(div().flex_1().truncate().text_color(text_hi()).child(rs.title))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .text_color(if rs.live { col_green() } else { text_dim() })
                                                                    .child(format!(
                                                                        "{}/{} {}",
                                                                        rs.verified + rs.delivered,
                                                                        rs.total_targets,
                                                                        if rs.live { "LIVE" } else { "" }
                                                                    )),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(format!("run-del-{}", rs.name)))
                                                                    .xsmall()
                                                                    .ghost()
                                                                    .label("×")
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        match delete_run(&del_dir) {
                                                                            Ok(()) => {
                                                                                this.runs = list_runs(&this.root);
                                                                                if this.active_run_dir.as_ref() == Some(&del_dir) {
                                                                                    if let Some(next) = this.runs.first().map(|r| r.dir.clone()) {
                                                                                        this.select_run(next);
                                                                                    } else {
                                                                                        this.active_run_dir = None;
                                                                                        this.run = None;
                                                                                        this.sky_nodes.clear();
                                                                                        this.graph_index = GraphIndex::default();
                                                                                        this.frame_nodes.clear();
                                                                                        this.layout.clear();
                                                                                        this.selected_targets.clear();
                                                                                        this.focused_node_id = None;
                                                                                    }
                                                                                }
                                                                                this.set_toast(format!("Deleted run '{del_name}'"));
                                                                            }
                                                                            Err(e) => {
                                                                                this.set_toast(format!("Delete failed: {e}"));
                                                                            }
                                                                        }
                                                                        cx.notify();
                                                                    })),
                                                            ),
                                                    )
                                            })),
                                    )
                                    .with_priority(10),
                                )
                            }),
                    )
                    // Status pill
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .border_1()
                            .border_color(status_color.alpha(0.55))
                            .bg(status_color.alpha(0.14))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(status_color)
                            .child(status_label),
                    )
                    // 3D / 2D + Orbit
                    .child(
                        Button::new("mode-toggle")
                            .xsmall()
                            .outline()
                            .label(if self.mode_2d { "2D" } else { "3D" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode_2d = !this.mode_2d;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("orbit-toggle")
                            .xsmall()
                            .ghost()
                            .label(if self.auto_orbit { "Orbit ✓" } else { "Orbit" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auto_orbit = !this.auto_orbit;
                                cx.notify();
                            })),
                    )
                    // Live clickable subsystem LEDs: Zword, ILSpy, Controller, Workers
                    .child(self.render_subsystem_leds(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(195.0)).child(Input::new(&self.search_input).xsmall()))
                    .child(
                        Button::new("inspector-toggle")
                            .xsmall()
                            .outline()
                            .label(if self.show_inspector { "Inspector ✓" } else { "Inspector" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sweep-btn")
                            .xsmall()
                            .outline()
                            .label("Sweep")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_sweep_modal = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("new-run-btn")
                            .xsmall()
                            .primary()
                            .label("+ New Run")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_new_run = true;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_subsystem_leds(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let zword_ok = self.zword_path.is_some();
        let ilspy_ok = self.ilspy_path.is_some();
        let ctrl_live = self.run.as_ref().is_some_and(|r| r.live);
        let ctrl_paused = self.run.as_ref().is_some_and(|r| r.paused);
        let busy_w = self.run.as_ref().map(|r| r.counts.workers_busy).unwrap_or(0);
        let total_w = self.run.as_ref().map(|r| r.settings.workers).unwrap_or(0);
        let assigned_w = self
            .run
            .as_ref()
            .map(|r| r.workers.iter().filter(|w| w.agent.is_some()).count())
            .unwrap_or(0);

        let idx_snap = self.indexing.lock().map(|g| g.clone()).unwrap_or_default();
        let led_specs: [(u8, &str, Hsla, String, bool); 4] = [
            (
                0,
                "Zword",
                if idx_snap.zword_busy {
                    col_amber()
                } else if idx_snap.zword_error.is_some() || !zword_ok {
                    col_red()
                } else {
                    col_green()
                },
                if let Some(m) = idx_snap.zword_msg.as_ref().filter(|_| idx_snap.zword_busy) {
                    m.clone()
                } else if let Some(e) = &idx_snap.zword_error {
                    e.clone()
                } else if let Some(p) = &self.zword_path {
                    idx_snap.zword_msg.clone().unwrap_or_else(|| format!("Ready: {}", p.display()))
                } else {
                    "zword.exe not found (set ZWORD_BIN or add to PATH)".into()
                },
                true,
            ),
            (
                1,
                "ILSpy",
                if idx_snap.ilspy_busy {
                    col_amber()
                } else if idx_snap.ilspy_error.is_some() || !ilspy_ok {
                    col_red()
                } else {
                    col_green()
                },
                if let Some(m) = idx_snap.ilspy_msg.as_ref().filter(|_| idx_snap.ilspy_busy) {
                    m.clone()
                } else if let Some(e) = &idx_snap.ilspy_error {
                    e.clone()
                } else if let Some(p) = &self.ilspy_path {
                    idx_snap.ilspy_msg.clone().unwrap_or_else(|| format!("Ready: {}", p.display()))
                } else {
                    "ilspycmd not found (dotnet tool install -g ilspycmd)".into()
                },
                true,
            ),
            (
                2,
                "Controller",
                if ctrl_live && !ctrl_paused {
                    col_green()
                } else if ctrl_live && ctrl_paused {
                    col_amber()
                } else if self.run.is_some() {
                    col_red()
                } else {
                    col_slate()
                },
                if ctrl_live && ctrl_paused {
                    "Paused — running tasks finish, nothing new starts".into()
                } else if ctrl_live {
                    "Online — live heartbeat active".into()
                } else if self.run.is_some() {
                    "Offline — controller process not running".into()
                } else {
                    "Idle — no run loaded".into()
                },
                self.run.is_some(),
            ),
            (
                3,
                "Workers",
                if busy_w > 0 {
                    col_amber()
                } else if assigned_w > 0 {
                    col_green()
                } else if total_w > 0 {
                    col_red()
                } else {
                    col_slate()
                },
                format!("{busy_w} busy · {assigned_w}/{total_w} assigned"),
                self.run.is_some(),
            ),
        ];

        div()
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .children(led_specs.into_iter().map(|(id, name, color, detail, can_restart)| {
                let open = self.selected_led == Some(id);
                div()
                    .relative()
                    .child(
                        div()
                            .id(SharedString::from(format!("led-{name}")))
                            .cursor_pointer()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(color.alpha(if open { 0.26 } else { 0.10 }))
                            .border_1()
                            .border_color(color.alpha(if open { 0.85 } else { 0.40 }))
                            .flex()
                            .items_center()
                            .gap_1()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_led = if this.selected_led == Some(id) { None } else { Some(id) };
                                cx.notify();
                            }))
                            .child(div().flex_shrink_0().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                            .child(div().text_xs().text_color(text_hi()).child(name)),
                    )
                    .when(open, |d| {
                        let detail_c = detail.clone();
                        d.child(
                            deferred(
                                div()
                                    .occlude()
                                    .absolute()
                                    .top(px(26.0))
                                    .left_0()
                                    .min_w(px(300.0))
                                    .max_w(px(460.0))
                                    .p_2()
                                    .rounded_md()
                                    .bg(bg_panel())
                                    .border_1()
                                    .border_color(color.alpha(0.55))
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(div().flex_shrink_0().w(px(7.0)).h(px(7.0)).rounded_full().bg(color))
                                            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(text_hi()).child(name)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(text_mid())
                                            .child(detail_c),
                                    )
                                    .when(can_restart, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!("led-restart-{id}")))
                                                .xsmall()
                                                .outline()
                                                .label(match id {
                                                    0 | 1 => "Reconnect / Re-check",
                                                    2 => "Reconnect / Restart",
                                                    _ => "Open Workers",
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    match id {
                                                        0 => {
                                                            this.zword_path = binary_router::find_zword_exe();
                                                            this.set_toast(if this.zword_path.is_some() {
                                                                "Zword online"
                                                            } else {
                                                                "Zword still missing"
                                                            });
                                                        }
                                                        1 => {
                                                            this.ilspy_path = binary_router::find_ilspycmd();
                                                            this.set_toast(if this.ilspy_path.is_some() {
                                                                "ILSpy online"
                                                            } else {
                                                                "ILSpy still missing"
                                                            });
                                                        }
                                                        2 => this.ensure_controller_live(),
                                                        _ => this.show_workers_drawer = true,
                                                    }
                                                    this.selected_led = None;
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            )
                            .with_priority(40),
                        )
                    })
            }))
    }

    fn render_manual_chip_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .px_3()
            .py_1()
            .bg(hsla(222.0 / 360.0, 0.30, 0.055, 0.85))
            .border_b_1()
            .border_color(border_dim())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Button::new("chip-sweep-native")
                            .xsmall()
                            .outline()
                            .label(if self.sweep_native_enabled {
                                "Sweep Native PE ✓"
                            } else {
                                "Sweep Native PE"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sweep_native_enabled = !this.sweep_native_enabled;
                                if this.sweep_native_enabled && this.active_run_dir.is_some() {
                                    let parent_hub = this.focused_node_id.clone().filter(|id| {
                                        this.sky_nodes.iter().any(|n| n.id == *id && !n.is_leaf)
                                    });
                                    this.send(
                                        ControlCommand::Sweep {
                                            query: None,
                                            limit: 0,
                                            mode: Some("whole".into()),
                                            parent: parent_hub,
                                            binary: None,
                                        },
                                        Some("Sweeping Native PE (uncapped)..."),
                                    );
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("chip-unpack-dotnet")
                            .xsmall()
                            .outline()
                            .label(if self.unpack_dotnet_enabled {
                                "Unpack .NET ✓"
                            } else {
                                "Unpack .NET"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.unpack_dotnet_enabled = !this.unpack_dotnet_enabled;
                                this.set_toast(if this.unpack_dotnet_enabled {
                                    "Unpack .NET ON (ilspycmd)"
                                } else {
                                    "Unpack .NET OFF"
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("chip-skip-dotnet-host")
                            .xsmall()
                            .ghost()
                            .label(if self.skip_native_host_on_dotnet {
                                "Skip Native Host on .NET ✓"
                            } else {
                                "Skip Native Host on .NET"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.skip_native_host_on_dotnet = !this.skip_native_host_on_dotnet;
                                this.set_toast(if this.skip_native_host_on_dotnet {
                                    "Skip Native Host on .NET ON (default)"
                                } else {
                                    "Mixed-mode ON: will sweep .NET EXE native hosts too"
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("chip-group-mode")
                            .xsmall()
                            .ghost()
                            .label(if self.group_by_classes {
                                "Group: Classes / Namespaces"
                            } else {
                                "Group: Address Pages"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.group_by_classes = !this.group_by_classes;
                                this.set_toast(if this.group_by_classes {
                                    "Grouping: Classes / Namespaces (applies on next open)"
                                } else {
                                    "Grouping: Memory Address Pages (applies on next open)"
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("chip-hide-runtime")
                            .xsmall()
                            .ghost()
                            .label(if self.hide_runtime {
                                "Hide Runtime / CLR ✓"
                            } else {
                                "Hide Runtime / CLR"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hide_runtime = !this.hide_runtime;
                                this.rebuild_sky_from_run();
                                this.set_toast(if this.hide_runtime {
                                    "Hiding Runtime / CLR nodes (non-destructive)"
                                } else {
                                    "Showing ALL Runtime / CLR nodes"
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("chip-dedupe")
                            .xsmall()
                            .ghost()
                            .label(if self.deduplicate {
                                "Deduplicate ✓"
                            } else {
                                "Deduplicate"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.deduplicate = !this.deduplicate;
                                this.rebuild_sky_from_run();
                                this.set_toast(if this.deduplicate {
                                    "Deduplicate ON"
                                } else {
                                    "Deduplicate OFF (showing all entries)"
                                });
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(text_dim())
                    .child(format!(
                        "{} visible node(s)",
                        self.sky_nodes.len()
                    )),
            )
    }

    fn render_corner_pills(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (busy, total_w, live, paused, queued, blocked) = match self.run.as_ref() {
            Some(r) => (
                r.counts.workers_busy,
                r.settings.workers,
                r.live,
                r.paused,
                r.counts.queued,
                r.counts.blocked,
            ),
            None => (0, 0, false, false, 0, 0),
        };
        let w_dot = if busy > 0 {
            col_orange()
        } else if live && paused {
            col_amber()
        } else if live {
            col_green()
        } else {
            col_slate()
        };
        let mut w_text = format!("Workers {busy}/{total_w}");
        if queued > 0 {
            w_text.push_str(&format!(" · {queued} queued"));
        }
        if blocked > 0 {
            w_text.push_str(&format!(" · {blocked} blocked"));
        }

        let t = self.telemetry.lock().map(|g| g.clone()).unwrap_or_default();
        let cpu_s = t.cpu_percent.map(|v| format!("CPU {:.0}%", v)).unwrap_or_else(|| "CPU —".into());
        let ram_s = t.ram_pct().map(|v| format!("RAM {:.0}%", v)).unwrap_or_else(|| "RAM —".into());
        let gpu_s = t.gpu_percent.map(|v| format!("GPU {:.0}%", v)).unwrap_or_else(|| "GPU —".into());

        div()
            .w_full()
            .absolute()
            .top(px(12.0))
            .left_0()
            .px_3()
            .flex()
            .justify_between()
            .items_start()
            .child(
                div()
                    .id("workers-pill")
                    .cursor_pointer()
                    .px_3()
                    .py_1p5()
                    .rounded_full()
                    .bg(bg_panel())
                    .border_1()
                    .border_color(if self.show_workers_drawer { col_orange().alpha(0.7) } else { border_dim() })
                    .hover(|s| s.border_color(text_mid()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_workers_drawer = !this.show_workers_drawer;
                        this.open_worker_menu = None;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(w_dot))
                    .child(Icon::new(IconName::Bot).xsmall().text_color(text_mid()))
                    .child(div().text_color(text_hi()).font_weight(FontWeight::MEDIUM).child(w_text)),
            )
            .child(
                div()
                    .id("telemetry-pill")
                    .cursor_pointer()
                    .px_3()
                    .py_1p5()
                    .rounded_full()
                    .bg(bg_panel())
                    .border_1()
                    .border_color(if self.show_telemetry_drawer { col_green().alpha(0.6) } else { border_dim() })
                    .hover(|s| s.border_color(text_mid()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_telemetry_drawer = !this.show_telemetry_drawer;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(Icon::new(gpui_kit::assets::IconName::Gauge).xsmall().text_color(text_mid()))
                    .child(div().text_color(text_hi()).child(format!("{cpu_s} · {ram_s} · {gpu_s}"))),
            )
    }

    fn render_workers_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(run) = self.run.clone() else {
            return div()
                .occlude()
                .absolute()
                .top(px(50.0))
                .left(px(12.0))
                .w(px(300.0))
                .p_3()
                .rounded_lg()
                .bg(bg_panel())
                .border_1()
                .border_color(border_dim())
                .text_xs()
                .text_color(text_mid())
                .child("No run loaded — click + New Run to start.");
        };
        let agents = run.agents.clone();
        let active_tasks: Vec<_> = run
            .tasks
            .iter()
            .filter(|t| t.state.is_active())
            .cloned()
            .collect();
        let node_labels: BTreeMap<String, String> = self
            .sky_nodes
            .iter()
            .map(|n| (n.id.clone(), n.label.clone()))
            .collect();

        div()
            .occlude()
            .absolute()
            .top(px(50.0))
            .bottom(px(96.0))
            .left(px(12.0))
            .w(px(336.0))
            .p_3()
            .rounded_lg()
            .bg(bg_panel())
            .border_1()
            .border_color(border_dim())
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_3()
            // Header + Live/Start/Pause/Stop
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child("CONTROL"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if run.live { col_green() } else { text_dim() })
                                    .child(if run.live { "controller live" } else { "controller offline" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .when(!run.live, |d| {
                                d.child(
                                    Button::new("ctrl-start")
                                        .xsmall()
                                        .primary()
                                        .label("Start")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.ensure_controller_live();
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(run.live, |d| {
                                d.child(
                                    Button::new("ctrl-pause-resume")
                                        .xsmall()
                                        .outline()
                                        .label(if run.paused { "Resume" } else { "Pause" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if run.paused {
                                                this.send(ControlCommand::Resume, Some("Resumed"));
                                            } else {
                                                this.send(ControlCommand::Pause, Some("Paused"));
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("ctrl-stop")
                                        .xsmall()
                                        .ghost()
                                        .label("Stop")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send(ControlCommand::Stop, Some("Stopping controller"));
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            // Workers count & retry limit
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .p_2()
                    .rounded_md()
                    .bg(hsla(220.0 / 360.0, 0.25, 0.11, 0.7))
                    .border_1()
                    .border_color(border_dim())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().text_xs().text_color(text_mid()).child("Workers"))
                            .child(
                                Button::new("workers-minus")
                                    .xsmall()
                                    .outline()
                                    .label("−")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cur = this.run.as_ref().map(|r| r.settings.workers).unwrap_or(1);
                                        let next = cur.saturating_sub(1).max(1);
                                        this.send(ControlCommand::SetWorkers { count: next }, Some(&format!("Workers → {next}")));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .min_w(px(22.0))
                                    .text_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child(format!("{}", run.settings.workers)),
                            )
                            .child(
                                Button::new("workers-plus")
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cur = this.run.as_ref().map(|r| r.settings.workers).unwrap_or(1);
                                        let next = (cur + 1).min(64);
                                        this.send(ControlCommand::SetWorkers { count: next }, Some(&format!("Workers → {next}")));
                                        if let Some(a) = this.selected_agent.clone() {
                                            this.send(
                                                ControlCommand::SetWorkerAgent {
                                                    slot: next - 1,
                                                    agent: Some(a),
                                                    model: this.selected_model.clone(),
                                                    effort: this.selected_effort.clone(),
                                                },
                                                None,
                                            );
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().text_xs().text_color(text_mid()).child("Retries"))
                            .child(
                                Button::new("retry-minus")
                                    .xsmall()
                                    .outline()
                                    .label("−")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cur = this.run.as_ref().map(|r| r.settings.retry_limit).unwrap_or(3);
                                        let next = cur.saturating_sub(1).max(1);
                                        this.send(ControlCommand::SetRetryLimit { value: next }, Some(&format!("Retries → {next}")));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .min_w(px(18.0))
                                    .text_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child(format!("{}", run.settings.retry_limit)),
                            )
                            .child(
                                Button::new("retry-plus")
                                    .xsmall()
                                    .outline()
                                    .label("+")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cur = this.run.as_ref().map(|r| r.settings.retry_limit).unwrap_or(3);
                                        let next = (cur + 1).min(12);
                                        this.send(ControlCommand::SetRetryLimit { value: next }, Some(&format!("Retries → {next}")));
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Per-worker slots (scrollable so W14..W63 and QUEUE never overlap the bottom dock)
            .child(
                div()
                    .id("workers-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .pr_1()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_mid())
                                    .child(format!("WORKERS ({}/{})", run.counts.workers_busy, run.workers.len())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("w-preset-helium-low")
                                            .xsmall()
                                            .outline()
                                            .label("All: Helium · Low")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_global_worker_setup(
                                                    "agy",
                                                    "gemini-helium",
                                                    "low",
                                                    "All workers → Helium · Low (saved)",
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("w-preset-carbon-high")
                                            .xsmall()
                                            .outline()
                                            .label("All: Carbon · High")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_global_worker_setup(
                                                    "agy",
                                                    "gemini-4-carbon",
                                                    "high",
                                                    "All workers → Carbon · High (saved)",
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("w-effort-low")
                                            .xsmall()
                                            .ghost()
                                            .label(if self.selected_effort.as_deref() == Some("low") { "low ✓" } else { "low" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_global_effort("low");
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("w-effort-med")
                                            .xsmall()
                                            .ghost()
                                            .label(if self.selected_effort.as_deref() == Some("medium") { "med ✓" } else { "med" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_global_effort("medium");
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("w-effort-high")
                                            .xsmall()
                                            .ghost()
                                            .label(if self.selected_effort.as_deref() == Some("high") { "high ✓" } else { "high" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_global_effort("high");
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("w-clear-all")
                                            .xsmall()
                                            .ghost()
                                            .label("Clear")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let count = this.run.as_ref().map(|r| r.settings.workers).unwrap_or(1);
                                                for slot in 0..count {
                                                    this.send(
                                                        ControlCommand::SetWorkerAgent {
                                                            slot,
                                                            agent: None,
                                                            model: None,
                                                            effort: None,
                                                        },
                                                        None,
                                                    );
                                                }
                                                this.set_toast(format!("Cleared all {count} workers"));
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .children(run.workers.into_iter().map(|w| {
                        let slot = w.slot;
                        let busy = w.task.is_some();
                        let menu_open = self.open_worker_menu == Some(slot);
                        let agent_label = match (&w.agent, &w.model, &w.effort) {
                            (Some(a), Some(m), Some(e)) => format!("{a} · {m} · {e}"),
                            (Some(a), Some(m), None) => format!("{a} · {m}"),
                            (Some(a), None, Some(e)) => format!("{a} · {e}"),
                            (Some(a), None, None) => a.clone(),
                            (None, _, _) => "none".into(),
                        };
                        let job_label = match (&w.action, &w.target) {
                            (Some(act), Some(tgt)) => {
                                let name = node_labels.get(tgt).cloned().unwrap_or_else(|| tgt.clone());
                                format!("{} · {} ({:.1}s)", act.label(), name, w.elapsed_ms as f64 / 1000.0)
                            }
                            _ => "idle".into(),
                        };
                        let agents_for_slot = agents.clone();

                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(if busy {
                                col_orange().alpha(0.12)
                            } else {
                                hsla(220.0 / 360.0, 0.2, 0.12, 0.45)
                            })
                            .border_1()
                            .border_color(if busy { col_orange().alpha(0.45) } else { border_dim() })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(if busy { col_orange() } else { col_slate() }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(text_hi())
                                            .child(format!("W{slot}")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if busy { col_orange() } else { text_dim() })
                                            .truncate()
                                            .child(job_label),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("w-agent-btn-{slot}")))
                                    .xsmall()
                                    .ghost()
                                    .label(format!("{agent_label} ▾"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_worker_menu = if this.open_worker_menu == Some(slot) {
                                            None
                                        } else {
                                            Some(slot)
                                        };
                                        this.show_agent_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .when(menu_open, |d| {
                                d.child(
                                    deferred(
                                        div()
                                            .occlude()
                                            .absolute()
                                            .top(px(28.0))
                                            .right_0()
                                            .min_w(px(170.0))
                                            .p_1()
                                            .rounded_md()
                                            .bg(bg_panel())
                                            .border_1()
                                            .border_color(border_dim())
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("w-{slot}-none")))
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(text_mid())
                                                    .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.open_worker_menu = None;
                                                        this.send(
                                                            ControlCommand::SetWorkerAgent {
                                                                slot,
                                                                agent: None,
                                                                model: None,
                                                                effort: None,
                                                            },
                                                            Some(&format!("W{slot} agent cleared")),
                                                        );
                                                        cx.notify();
                                                    }))
                                                    .child("none (unassigned)"),
                                            )
                                            .children(agents_for_slot.into_iter().flat_map(|a| {
                                                let aid = a.id.clone();
                                                let aid_click = aid.clone();
                                                let mut rows = vec![
                                                    div()
                                                        .id(SharedString::from(format!("w-{slot}-{}", aid)))
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_sm()
                                                        .cursor_pointer()
                                                        .text_xs()
                                                        .text_color(if a.available { text_hi() } else { text_dim() })
                                                        .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.open_worker_menu = None;
                                                            this.send(
                                                                ControlCommand::SetWorkerAgent {
                                                                    slot,
                                                                    agent: Some(aid_click.clone()),
                                                                    model: None,
                                                                    effort: None,
                                                                },
                                                                Some(&format!("W{slot} → {aid_click}")),
                                                            );
                                                            cx.notify();
                                                        }))
                                                        .child(format!(
                                                            "{}{}",
                                                            aid,
                                                            if a.available { "" } else { " (missing)" }
                                                        )),
                                                ];
                                                if w.agent.as_deref() == Some(a.id.as_str()) {
                                                    for m in a.models {
                                                        let aid_m = a.id.clone();
                                                        let m_click = m.clone();
                                                        rows.push(
                                                            div()
                                                                .id(SharedString::from(format!("w-{slot}-m-{m}")))
                                                                .pl_4()
                                                                .pr_2()
                                                                .py_0p5()
                                                                .rounded_sm()
                                                                .cursor_pointer()
                                                                .text_xs()
                                                                .text_color(if w.model.as_deref() == Some(m.as_str()) {
                                                                    col_frozen()
                                                                } else {
                                                                    text_mid()
                                                                })
                                                                .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    this.open_worker_menu = None;
                                                                    this.send(
                                                                        ControlCommand::SetWorkerAgent {
                                                                            slot,
                                                                            agent: Some(aid_m.clone()),
                                                                            model: Some(m_click.clone()),
                                                                            effort: None,
                                                                        },
                                                                        Some(&format!("W{slot} model → {m_click}")),
                                                                    );
                                                                    cx.notify();
                                                                }))
                                                                .child(format!("model: {m}")),
                                                        );
                                                    }
                                                    for ef in a.effort_levels {
                                                        let aid_e = a.id.clone();
                                                        let e_click = ef.clone();
                                                        rows.push(
                                                            div()
                                                                .id(SharedString::from(format!("w-{slot}-e-{ef}")))
                                                                .pl_4()
                                                                .pr_2()
                                                                .py_0p5()
                                                                .rounded_sm()
                                                                .cursor_pointer()
                                                                .text_xs()
                                                                .text_color(if w.effort.as_deref() == Some(ef.as_str()) {
                                                                    col_orange()
                                                                } else {
                                                                    text_mid()
                                                                })
                                                                .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    this.open_worker_menu = None;
                                                                    this.send(
                                                                        ControlCommand::SetWorkerAgent {
                                                                            slot,
                                                                            agent: Some(aid_e.clone()),
                                                                            model: None,
                                                                            effort: Some(e_click.clone()),
                                                                        },
                                                                        Some(&format!("W{slot} reasoning → {e_click}")),
                                                                    );
                                                                    cx.notify();
                                                                }))
                                                                .child(format!("reasoning: {ef}")),
                                                        );
                                                    }
                                                }
                                                rows
                                            })),
                                    )
                                    .with_priority(20),
                                )
                            })
                    })),
            )
            // Active task queue
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(text_mid())
                                    .child(format!("QUEUE ({})", active_tasks.len())),
                            )
                            .when(!active_tasks.is_empty(), |d| {
                                d.child(
                                    Button::new("cancel-all-tasks")
                                        .xsmall()
                                        .ghost()
                                        .label("Cancel all")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send(ControlCommand::CancelAll, Some("Cancelled queued tasks"));
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when(active_tasks.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(text_dim())
                                .child("No active tasks — click a star or cluster to queue work."),
                        )
                    })
                    .children(active_tasks.iter().take(4).cloned().map(|t| {
                        let tid = t.id.clone();
                        let label = node_labels.get(&t.target).cloned().unwrap_or_else(|| t.target.clone());
                        let state_col = match t.state {
                            TaskState::Running => col_orange(),
                            TaskState::Blocked => col_amber(),
                            _ => text_mid(),
                        };
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(hsla(220.0 / 360.0, 0.22, 0.10, 0.55))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(text_hi())
                                            .truncate()
                                            .child(format!("{} · {}", t.action.label(), label)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(state_col)
                                            .truncate()
                                            .child(match &t.note {
                                                Some(n) => format!("{} — {n}", t.state.label()),
                                                None => t.state.label().to_string(),
                                            }),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("cancel-{tid}")))
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send(ControlCommand::Cancel { task: tid.clone() }, Some("Task cancelled"));
                                        cx.notify();
                                    })),
                            )
                    })),
            )
    }

    fn render_telemetry_drawer(&self) -> impl IntoElement {
        let t = self.telemetry.lock().map(|g| g.clone()).unwrap_or_default();
        let gpu_title = t.gpu_name.clone().unwrap_or_else(|| "GPU".into());
        let cpu_detail = format!(
            "{} · {}T",
            t.cpu_percent.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "—".into()),
            t.logical_threads
        );
        let ram_detail = match (t.ram_used_gb, t.ram_total_gb) {
            (Some(u), Some(tot)) => format!("{u:.1} / {tot:.1} GB"),
            _ => "—".into(),
        };
        let disk_label = format!("Disk {}", t.disk_drive.as_deref().unwrap_or("C:"));
        let disk_detail = match (t.disk_free_gb, t.disk_total_gb) {
            (Some(f), Some(tot)) => format!("{f:.0} / {tot:.0} GB free"),
            _ => "—".into(),
        };
        let gpu_detail = match (t.gpu_percent, t.gpu_temp_c) {
            (Some(g), Some(c)) => format!("{g:.0}% · {c:.0}°C"),
            (Some(g), None) => format!("{g:.0}%"),
            _ => "—".into(),
        };
        let vram_detail = match (t.vram_used_gb, t.vram_total_gb) {
            (Some(u), Some(tot)) => format!("{u:.1} / {tot:.1} GB"),
            _ => "—".into(),
        };

        div()
            .occlude()
            .absolute()
            .top(px(50.0))
            .right(px(12.0))
            .w(px(270.0))
            .p_3()
            .rounded_lg()
            .bg(bg_panel())
            .border_1()
            .border_color(border_dim())
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_hi())
                            .child("PC TELEMETRY"),
                    )
                    .child(div().text_xs().text_color(text_dim()).truncate().child(gpu_title)),
            )
            .child(meter_row("CPU", cpu_detail, t.cpu_percent, col_white()))
            .child(meter_row("RAM", ram_detail, t.ram_pct(), col_green()))
            .child(meter_row(&disk_label, disk_detail, t.disk_used_pct(), col_amber()))
            .child(meter_row("GPU", gpu_detail, t.gpu_percent, col_orange()))
            .child(meter_row("VRAM", vram_detail, t.vram_pct(), col_white()))
    }

    fn render_selection_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // Clicking ANY node (1 function, a group/DLL, or the root project) ALWAYS shows
        // the bottom action dock — never empty or locked out.
        if self.selected_targets.is_empty() && self.focused_node_id.is_none() {
            return None;
        }
        let n = self.selected_targets.len();
        let (pipeline_mode, leaf_first, verify_enabled, berry_guard) = self
            .run
            .as_ref()
            .map(|r| {
                (
                    r.settings.pipeline_mode,
                    r.settings.leaf_first,
                    r.settings.verify_enabled,
                    r.settings.berry_guard,
                )
            })
            .unwrap_or((PipelineMode::IsolatedWall, true, true, true));
        let agent_label = self
            .selected_agent
            .as_deref()
            .map(|a| format!("Agent: {a} ▾"))
            .unwrap_or_else(|| "Agent: pick… ▾".into());
        let agents = self.agents();
        let active_spec = self
            .selected_agent
            .as_deref()
            .and_then(|id| agents.iter().find(|a| a.id == id))
            .cloned();
        let model_label = self
            .selected_model
            .as_deref()
            .map(|m| format!("Model: {m} ▾"))
            .unwrap_or_else(|| "Model: pick… ▾".into());
        let effort_label = self
            .selected_effort
            .as_deref()
            .map(|e| format!("Reasoning: {e} ▾"))
            .unwrap_or_else(|| "Reasoning: pick… ▾".into());
        let (leaf_cnt, caller_cnt) = subtree_leaf_caller_counts(&self.sky_nodes, &self.selected_targets);
        let summary = if n == 1 {
            let id = self.selected_targets.iter().next().unwrap();
            let base = self
                .sky_nodes
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.label.clone())
                .unwrap_or_else(|| id.clone());
            format!("{base} (1 target)")
        } else if n == 0 {
            self.focused_node_id
                .as_deref()
                .and_then(|id| self.sky_nodes.iter().find(|s| s.id == id))
                .map(|s| format!("{} (0 targets)", s.label))
                .unwrap_or_else(|| "Selected (0 targets)".into())
        } else {
            format!("{n} targets ({leaf_cnt} leaves, {caller_cnt} callers)")
        };

        Some(
            div()
                .occlude()
                .absolute()
                .bottom(px(34.0))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .px_3()
                        .py_1p5()
                        .rounded_full()
                        .bg(bg_panel())
                        .border_1()
                        .border_color(hsla(0.0, 0.0, 0.9, 0.25))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .max_w(px(200.0))
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_hi())
                                .pr_1()
                                .child(summary),
                        )
                        // Explicit agent picker (blank until user picks!)
                        .child(
                            Button::new("sel-agent-picker")
                                .xsmall()
                                .outline()
                                .label(agent_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_agent_menu = !this.show_agent_menu;
                                    this.show_model_menu = false;
                                    this.show_effort_menu = false;
                                    this.open_worker_menu = None;
                                    cx.notify();
                                })),
                        )
                        .when(self.show_agent_menu, |d| {
                            d.child(
                                deferred(
                                    div()
                                        .occlude()
                                        .absolute()
                                        .bottom(px(38.0))
                                        .left(px(100.0))
                                        .min_w(px(210.0))
                                        .p_1()
                                        .rounded_md()
                                        .bg(bg_panel())
                                        .border_1()
                                        .border_color(border_dim())
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .children(agents.into_iter().map(|a| {
                                            let aid = a.id.clone();
                                            let aid_click = aid.clone();
                                            let lbl = if a.label.is_empty() { aid.clone() } else { a.label.clone() };
                                            div()
                                                .id(SharedString::from(format!("sel-agent-{aid}")))
                                                .px_2()
                                                .py_1()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .text_xs()
                                                .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.selected_agent = Some(aid_click.clone());
                                                    this.selected_model = None;
                                                    this.selected_effort = None;
                                                    save_ui_prefs(
                                                        &this.root,
                                                        &UiPrefs {
                                                            agent: aid_click.clone(),
                                                            model: String::new(),
                                                            effort: String::new(),
                                                        },
                                                    );
                                                    this.show_agent_menu = false;
                                                    this.set_toast(format!("Agent set to {aid_click}"));
                                                    cx.notify();
                                                }))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .justify_between()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .text_color(if a.available { text_hi() } else { text_dim() })
                                                                .child(lbl),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_color(if a.available { col_green() } else { col_red() })
                                                                .child(if a.available { "ready" } else { "missing" }),
                                                        ),
                                                )
                                        })),
                                )
                                .with_priority(30),
                            )
                        })
                        .when(active_spec.as_ref().is_some_and(|s| !s.models.is_empty()), |d| {
                            let models = active_spec.as_ref().unwrap().models.clone();
                            d.child(
                                Button::new("sel-model-picker")
                                    .xsmall()
                                    .outline()
                                    .label(model_label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_model_menu = !this.show_model_menu;
                                        this.show_agent_menu = false;
                                        this.show_effort_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .when(self.show_model_menu, |d| {
                                d.child(
                                    deferred(
                                        div()
                                            .occlude()
                                            .absolute()
                                            .bottom(px(38.0))
                                            .left(px(190.0))
                                            .min_w(px(180.0))
                                            .p_1()
                                            .rounded_md()
                                            .bg(bg_panel())
                                            .border_1()
                                            .border_color(border_dim())
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .children(models.into_iter().map(|m| {
                                                let m_click = m.clone();
                                                div()
                                                    .id(SharedString::from(format!("sel-model-{m}")))
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(if self.selected_model.as_deref() == Some(m.as_str()) {
                                                        col_frozen()
                                                    } else {
                                                        text_hi()
                                                    })
                                                    .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.selected_model = Some(m_click.clone());
                                                        save_ui_prefs(
                                                            &this.root,
                                                            &UiPrefs {
                                                                agent: this.selected_agent.clone().unwrap_or_default(),
                                                                model: m_click.clone(),
                                                                effort: this.selected_effort.clone().unwrap_or_default(),
                                                            },
                                                        );
                                                        this.show_model_menu = false;
                                                        cx.notify();
                                                    }))
                                                    .child(m)
                                            })),
                                    )
                                    .with_priority(31),
                                )
                            })
                        })
                        .when(active_spec.as_ref().is_some_and(|s| !s.effort_levels.is_empty()), |d| {
                            let efforts = active_spec.as_ref().unwrap().effort_levels.clone();
                            d.child(
                                Button::new("sel-effort-picker")
                                    .xsmall()
                                    .outline()
                                    .label(effort_label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_effort_menu = !this.show_effort_menu;
                                        this.show_agent_menu = false;
                                        this.show_model_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .when(self.show_effort_menu, |d| {
                                d.child(
                                    deferred(
                                        div()
                                            .occlude()
                                            .absolute()
                                            .bottom(px(38.0))
                                            .left(px(290.0))
                                            .min_w(px(140.0))
                                            .p_1()
                                            .rounded_md()
                                            .bg(bg_panel())
                                            .border_1()
                                            .border_color(border_dim())
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .children(efforts.into_iter().map(|ef| {
                                                let ef_click = ef.clone();
                                                div()
                                                    .id(SharedString::from(format!("sel-effort-{ef}")))
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(if self.selected_effort.as_deref() == Some(ef.as_str()) {
                                                        col_orange()
                                                    } else {
                                                        text_hi()
                                                    })
                                                    .hover(|s| s.bg(hsla(220.0 / 360.0, 0.2, 0.2, 0.6)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.selected_effort = Some(ef_click.clone());
                                                        save_ui_prefs(
                                                            &this.root,
                                                            &UiPrefs {
                                                                agent: this.selected_agent.clone().unwrap_or_default(),
                                                                model: this.selected_model.clone().unwrap_or_default(),
                                                                effort: ef_click.clone(),
                                                            },
                                                        );
                                                        this.show_effort_menu = false;
                                                        cx.notify();
                                                    }))
                                                    .child(ef)
                                            })),
                                    )
                                    .with_priority(32),
                                )
                            })
                        })
                        .child(
                            Button::new("act-include-deps")
                                .xsmall()
                                .ghost()
                                .label(if self.include_dependencies {
                                    "Include Dependencies ✓"
                                } else {
                                    "Include Dependencies"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.include_dependencies = !this.include_dependencies;
                                    if let Some(fid) = this.focused_node_id.clone() {
                                        let raw_ids = target_ids_for_node(&this.sky_nodes, &fid);
                                        let ids = if this.include_dependencies && !raw_ids.is_empty() {
                                            expand_with_dependencies(&this.sky_nodes, &raw_ids)
                                        } else {
                                            raw_ids
                                        };
                                        this.selected_targets = ids.into_iter().collect();
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-pipeline-mode")
                                .xsmall()
                                .outline()
                                .label(match pipeline_mode {
                                    PipelineMode::IsolatedWall => "Isolated Test Wall",
                                    PipelineMode::SinglePass => "Single-Pass",
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let next = match pipeline_mode {
                                        PipelineMode::IsolatedWall => PipelineMode::SinglePass,
                                        PipelineMode::SinglePass => PipelineMode::IsolatedWall,
                                    };
                                    let lbl = match next {
                                        PipelineMode::IsolatedWall => "Mode → Isolated Test Wall",
                                        PipelineMode::SinglePass => "Mode → Single-Pass",
                                    };
                                    this.toggle_pipeline_option(Some(next), None, None, None, lbl);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-leaf-first")
                                .xsmall()
                                .ghost()
                                .label(if leaf_first { "Leaf-First ✓" } else { "Leaf-First" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let next = !leaf_first;
                                    this.toggle_pipeline_option(
                                        None,
                                        Some(next),
                                        None,
                                        None,
                                        if next { "Leaf-First ON" } else { "Leaf-First OFF" },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-verify-toggle")
                                .xsmall()
                                .ghost()
                                .label(if verify_enabled { "Verify ✓" } else { "Verify" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let next = !verify_enabled;
                                    this.toggle_pipeline_option(
                                        None,
                                        None,
                                        Some(next),
                                        None,
                                        if next { "Auto-Verify ON" } else { "Auto-Verify OFF" },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-berry-toggle")
                                .xsmall()
                                .ghost()
                                .label(if berry_guard { "Berry Guard ✓" } else { "Berry Guard" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let next = !berry_guard;
                                    this.toggle_pipeline_option(
                                        None,
                                        None,
                                        None,
                                        Some(next),
                                        if next { "Berry Guard ON" } else { "Berry Guard OFF" },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-decompile")
                                .xsmall()
                                .outline()
                                .label("Decompile")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::Decompile);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-freeze-checks")
                                .xsmall()
                                .outline()
                                .label("Freeze checks")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::FreezeChecks);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-rewrite")
                                .xsmall()
                                .outline()
                                .label("Rewrite")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::Rewrite);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-verify")
                                .xsmall()
                                .outline()
                                .label("Verify")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::Verify);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-deliver")
                                .xsmall()
                                .outline()
                                .label("Deliver")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::Deliver);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-all")
                                .xsmall()
                                .primary()
                                .label("Run all")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_action(Action::All);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("act-clear")
                                .xsmall()
                                .ghost()
                                .label("×")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selected_targets.clear();
                                    this.focused_node_id = None;
                                    this.focus3_target = Vec3::default();
                                    this.focus2_target = point(0.0, 0.0);
                                    this.show_agent_menu = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    fn render_live_status_line(&self) -> impl IntoElement {
        let (msg, is_working) = if let Some(run) = &self.run {
            let busy_workers: Vec<_> = run.workers.iter().filter(|w| w.task.is_some()).collect();
            if !busy_workers.is_empty() {
                let mut parts: Vec<String> = busy_workers
                    .iter()
                    .take(6)
                    .map(|w| {
                        let act = w.action.map(|a| a.label()).unwrap_or("working");
                        let tgt = w.target.as_deref().unwrap_or("");
                        format!("W{}: {act} {tgt}", w.slot)
                    })
                    .collect();
                if busy_workers.len() > 6 {
                    parts.push(format!("+{} more", busy_workers.len() - 6));
                }
                (parts.join("  ·  "), true)
            } else if let Some(ev) = run.events.last() {
                (ev.message.clone(), false)
            } else {
                ("Ready — click a star or cluster to control it.".into(), false)
            }
        } else {
            ("No run loaded — click + New Run to start.".into(), false)
        };

        div()
            .absolute()
            .bottom(px(8.0))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .px_6()
            .child(
                div()
                    .text_xs()
                    .text_color(if is_working { col_orange() } else { text_mid() })
                    .truncate()
                    .child(msg),
            )
    }

    fn render_hover_card(&self) -> Option<impl IntoElement> {
        let idx = self.hovered_idx?;
        let node = self.frame_nodes.get(idx)?;
        let laid = self.layout.get(idx)?;
        let sx = (laid.screen.x - self.canvas_bounds.origin.x.into_f32() + 18.0).clamp(12.0, 980.0);
        let sy = (laid.screen.y - self.canvas_bounds.origin.y.into_f32() - 26.0).clamp(12.0, 620.0);
        let color = sky::star_color(node.state);

        Some(
            div()
                .absolute()
                .left(px(sx))
                .top(px(sy))
                .max_w(px(340.0))
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(bg_panel())
                .border_1()
                .border_color(color.alpha(0.55))
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(div().flex_shrink_0().w(px(7.0)).h(px(7.0)).rounded_full().bg(color))
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(text_hi()).truncate().child(node.label.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_mid())
                        .child(if node.is_leaf {
                            let mut s = node.state.label().to_string();
                            if node.tests_total > 0 {
                                s.push_str(&format!(" · {}/{} tests", node.tests_passed, node.tests_total));
                            }
                            if let Some(c) = &node.claimed_by {
                                s.push_str(&format!(" · claimed {c}"));
                            }
                            if let Some(vr) = &node.verified_result {
                                s.push_str(&format!(" · {vr}"));
                            }
                            if !node.callers.is_empty() || !node.callees.is_empty() {
                                s.push_str(&format!(
                                    " · {} in / {} out",
                                    node.callers.len(),
                                    node.callees.len()
                                ));
                            }
                            if let Some(a) = &node.addr {
                                s.push_str(&format!(" · {a}"));
                            }
                            s
                        } else {
                            format!("Group · {} target(s) (click to select cluster)", node.child_count)
                        }),
                )
                .when_some(node.last_error.clone(), |d, e| {
                    d.child(div().text_xs().text_color(col_red()).truncate().child(e))
                }),
        )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self
            .focused_node_id
            .as_deref()
            .and_then(|id| self.sky_nodes.iter().find(|n| n.id == id))
            .cloned();
        let events: Vec<_> = self
            .run
            .as_ref()
            .map(|r| r.events.iter().rev().take(12).cloned().collect())
            .unwrap_or_default();

        div()
            .occlude()
            .absolute()
            .top(px(50.0))
            .right(px(12.0))
            .w(px(360.0))
            .max_h(px(620.0))
            .overflow_hidden()
            .p_3()
            .rounded_lg()
            .bg(bg_panel())
            .border_1()
            .border_color(border_dim())
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_xs().font_weight(FontWeight::BOLD).text_color(text_hi()).child("INSPECTOR"))
                    .child(
                        Button::new("insp-close")
                            .xsmall()
                            .ghost()
                            .label("×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = false;
                                cx.notify();
                            })),
                    ),
            )
            .when_some(focused, |d, node| {
                let color = sky::star_color(node.state);
                d.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(hsla(220.0 / 360.0, 0.25, 0.11, 0.7))
                        .border_1()
                        .border_color(color.alpha(0.45))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(text_hi()).child(node.label))
                        .child(
                            div()
                                .text_xs()
                                .text_color(color)
                                .child(format!(
                                    "{} · {}{}",
                                    node.stage.label(),
                                    node.status.label(),
                                    if node.tests_total > 0 {
                                        format!(" · {}/{} tests", node.tests_passed, node.tests_total)
                                    } else {
                                        String::new()
                                    }
                                )),
                        )
                        .when_some(node.claimed_by.clone(), |d, c| {
                            d.child(div().text_xs().text_color(col_orange()).child(format!("claimed: {c}")))
                        })
                        .when_some(node.verified_result.clone(), |d, vr| {
                            d.child(div().text_xs().text_color(col_green()).child(format!("result: {vr}")))
                        })
                        .when(!node.callers.is_empty() || !node.callees.is_empty(), |d| {
                            d.child(div().text_xs().text_color(text_mid()).child(format!(
                                "edges: {} caller(s) · {} callee(s)",
                                node.callers.len(),
                                node.callees.len()
                            )))
                        })
                        .when_some(node.addr, |d, a| d.child(div().text_xs().text_color(text_dim()).child(format!("addr: {a} · attempts: {}", node.attempts))))
                        .when_some(node.last_error, |d, e| d.child(div().text_xs().text_color(col_red()).child(e)))
                        .when_some(node.note, |d, n| d.child(div().text_xs().text_color(text_mid()).child(n))),
                )
            })
            .when_some(self.cached_decompile.clone(), |d, dec| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(text_mid()).child(format!("DECOMPILE · {}", dec.summary)))
                        .child(
                            div()
                                .p_2()
                                .max_h(px(140.0))
                                .overflow_hidden()
                                .rounded_md()
                                .bg(hsla(222.0 / 360.0, 0.3, 0.05, 0.9))
                                .text_xs()
                                .text_color(text_hi())
                                .child(dec.snippet.lines().take(12).collect::<Vec<_>>().join("\n")),
                        )
                        .when(!dec.xrefs.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(text_dim())
                                    .child(format!("xrefs: {}", dec.xrefs.iter().take(4).cloned().collect::<Vec<_>>().join(" · "))),
                            )
                        }),
                )
            })
            .when_some(self.cached_frozen_checks.clone(), |d, code| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(col_frozen())
                                .child("FROZEN CHECKS (Test designer)"),
                        )
                        .child(
                            div()
                                .p_2()
                                .max_h(px(120.0))
                                .overflow_hidden()
                                .rounded_md()
                                .bg(hsla(222.0 / 360.0, 0.3, 0.05, 0.9))
                                .text_xs()
                                .text_color(text_hi())
                                .child(code.lines().take(10).collect::<Vec<_>>().join("\n")),
                        ),
                )
            })
            .when_some(self.cached_rewrite.clone(), |d, code| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(col_green()).child("REWRITE (Author)"))
                        .child(
                            div()
                                .p_2()
                                .max_h(px(140.0))
                                .overflow_hidden()
                                .rounded_md()
                                .bg(hsla(222.0 / 360.0, 0.3, 0.05, 0.9))
                                .text_xs()
                                .text_color(text_hi())
                                .child(code.lines().take(12).collect::<Vec<_>>().join("\n")),
                        ),
                )
            })
            .when_some(self.cached_verify_log.clone(), |d, log| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(text_mid()).child("VERIFY LOG"))
                        .child(
                            div()
                                .p_2()
                                .max_h(px(90.0))
                                .overflow_hidden()
                                .rounded_md()
                                .bg(hsla(222.0 / 360.0, 0.3, 0.05, 0.9))
                                .text_xs()
                                .text_color(text_mid())
                                .child(log.lines().take(6).collect::<Vec<_>>().join("\n")),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(text_mid()).child("EVENTS"))
                    .children(events.into_iter().take(6).map(|ev| {
                        div()
                            .text_xs()
                            .text_color(text_dim())
                            .truncate()
                            .child(ev.message)
                    })),
            )
    }

    fn render_bottom_bar(&self) -> impl IntoElement {
        let c: RunCounts = self.run.as_ref().map(|r| r.counts.clone()).unwrap_or_default();
        let total = c.total_targets.max(1) as f32;
        let pct = verified_pct(&c);

        let seg = |count: usize, color: Hsla| {
            let frac = (count as f32 / total).clamp(0.0, 1.0);
            div().h_full().w(relative(frac)).bg(color)
        };

        div()
            .w_full()
            .px_4()
            .py_2()
            .bg(hsla(222.0 / 360.0, 0.34, 0.06, 0.95))
            .border_t_1()
            .border_color(border_dim())
            .flex()
            .flex_col()
            .gap_1p5()
            // Top row: exact Nanolize legend + %
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_3p5()
                            .when(c.working > 0, |d| d.child(dot_legend(col_orange(), "Working", c.working, false)))
                            .child(dot_legend(col_slate(), "Discovered", c.discovered, true))
                            .child(dot_legend(hsla(198.0 / 360.0, 0.85, 0.62, 1.0), "Selected", self.selected_targets.len(), true))
                            .child(dot_legend(col_white(), "Decompiled", c.decompiled, true))
                            .child(dot_legend(col_frozen(), "Frozen", c.frozen, false))
                            .child(dot_legend(col_moss(), "Rewritten", c.rewritten, true))
                            .child(dot_legend(col_green(), "Verified", c.verified, false))
                            .child(dot_legend(col_delivered(), "Delivered", c.delivered, true))
                            .child(dot_legend(col_red(), "Failed", c.failed, true))
                            .child(dot_legend(col_amber(), "Cannot verify", c.cannot_verify, true)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_mid())
                                    .child(format!("{} / {} targets", c.verified + c.delivered, c.total_targets)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child(format!("{pct}%")),
                            ),
                    ),
            )
            // Bottom row: exact 1-to-1 stacked progress bar
            .child(
                div()
                    .w_full()
                    .h(px(6.0))
                    .rounded_full()
                    .bg(hsla(220.0 / 360.0, 0.22, 0.16, 0.8))
                    .overflow_hidden()
                    .flex()
                    .child(seg(c.delivered, col_delivered()))
                    .child(seg(c.verified, col_green()))
                    .child(seg(c.rewritten, col_moss()))
                    .child(seg(c.frozen, col_frozen()))
                    .child(seg(c.decompiled, col_white()))
                    .child(seg(c.cannot_verify, col_amber()))
                    .child(seg(c.failed, col_red())),
            )
    }

    fn render_sweep_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .run
            .as_ref()
            .map(|r| r.title.clone())
            .unwrap_or_else(|| "current project".into());
        let counts: &[(usize, &str)] = &[(100, "100"), (500, "500"), (2000, "2000"), (0, "All")];
        let go_label = if self.sweep_limit == 0 {
            "Sweep ALL".to_string()
        } else {
            format!("Sweep {}", self.sweep_limit)
        };

        div()
            .occlude()
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.62))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.0))
                    .p_5()
                    .rounded_xl()
                    .bg(hsla(222.0 / 360.0, 0.32, 0.09, 0.98))
                    .border_1()
                    .border_color(border_dim())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_hi())
                                    .child(format!("Sweep {title}")),
                            )
                            .child(
                                Button::new("sweep-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_sweep_modal = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(div().text_xs().text_color(text_mid()).child("Mode"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("sw-mode-whole")
                                    .xsmall()
                                    .when(self.sweep_mode == 0, |b| b.primary())
                                    .when(self.sweep_mode != 0, |b| b.outline())
                                    .label("Whole Binary")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sweep_mode = 0;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("sw-mode-strings")
                                    .xsmall()
                                    .when(self.sweep_mode == 1, |b| b.primary())
                                    .when(self.sweep_mode != 1, |b| b.outline())
                                    .label("Keyword")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sweep_mode = 1;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("sw-mode-classes")
                                    .xsmall()
                                    .when(self.sweep_mode == 2, |b| b.primary())
                                    .when(self.sweep_mode != 2, |b| b.outline())
                                    .label("C++ Classes")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sweep_mode = 2;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.sweep_mode == 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(text_dim())
                                .child("Uses zword sweep-prepare / sweep-page directly — zero keyword lists, zero caps. Groups candidates by memory region."),
                        )
                    })
                    .when(self.sweep_mode != 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(text_mid())
                                .child(if self.sweep_mode == 1 {
                                    "Your keyword (matches string refs in binary)"
                                } else {
                                    "Class filter (optional, blank = all RTTI classes)"
                                }),
                        )
                        .child(Input::new(&self.sweep_input).small())
                    })
                    .child(div().text_xs().text_color(text_mid()).child("Batch size (0 = uncapped All)"))
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .children(counts.iter().copied().map(|(n, lbl)| {
                                let active = self.sweep_limit == n;
                                Button::new(SharedString::from(format!("sw-lim-{n}")))
                                    .xsmall()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .label(lbl)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sweep_limit = n;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("sw-cancel")
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_sweep_modal = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("sw-go")
                                    .small()
                                    .primary()
                                    .label(go_label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let q_raw = this.sweep_input.read(cx).value().trim().to_string();
                                        let query = if q_raw.is_empty() || this.sweep_mode == 0 {
                                            None
                                        } else {
                                            Some(q_raw.clone())
                                        };
                                        let mode = match this.sweep_mode {
                                            1 => Some("strings".to_string()),
                                            2 => Some("classes".to_string()),
                                            _ => Some("whole".to_string()),
                                        };
                                        let limit = this.sweep_limit;
                                        this.show_sweep_modal = false;
                                        let msg = match (this.sweep_mode, limit) {
                                            (0, 0) => "Running uncapped whole-binary sweep...".to_string(),
                                            (0, n) => format!("Running whole-binary sweep ({n} candidates)..."),
                                            (1, _) => format!("Sweeping keyword '{q_raw}'..."),
                                            _ => "Sweeping C++ RTTI classes...".to_string(),
                                        };
                                        let parent_hub = this.focused_node_id.clone().filter(|id| {
                                            this.sky_nodes.iter().any(|n| n.id == *id && !n.is_leaf)
                                        });
                                        this.send(
                                            ControlCommand::Sweep {
                                                query,
                                                limit,
                                                mode,
                                                parent: parent_hub,
                                                binary: None,
                                            },
                                            Some(&msg),
                                        );
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    fn render_new_run_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .occlude()
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.62))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.0))
                    .p_5()
                    .rounded_xl()
                    .bg(hsla(222.0 / 360.0, 0.32, 0.09, 0.98))
                    .border_1()
                    .border_color(border_dim())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_sm().font_weight(FontWeight::BOLD).text_color(text_hi()).child("New Run"))
                            .child(
                                Button::new("new-run-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_new_run = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(div().text_xs().text_color(text_mid()).child("Run name"))
                    .child(Input::new(&self.new_run_name).small())
                    .child(div().text_xs().text_color(text_mid()).child("Display title (optional)"))
                    .child(Input::new(&self.new_run_title).small())
                    .child(div().text_xs().text_color(text_mid()).child("Binary path (.exe)"))
                    .child(Input::new(&self.new_run_binary).small())
                    .child(div().text_xs().text_color(text_mid()).child("Target addresses (optional — blank = full uncapped sweep)"))
                    .child(Input::new(&self.new_run_targets).small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().text_color(text_mid()).child("Starting workers (no default agent)"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        Button::new("nr-w-minus")
                                            .xsmall()
                                            .outline()
                                            .label("−")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.new_run_workers = this.new_run_workers.saturating_sub(1).max(1);
                                                cx.notify();
                                            })),
                                    )
                                    .child(div().min_w(px(20.0)).text_center().text_xs().text_color(text_hi()).child(format!("{}", self.new_run_workers)))
                                    .child(
                                        Button::new("nr-w-plus")
                                            .xsmall()
                                            .outline()
                                            .label("+")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.new_run_workers = (this.new_run_workers + 1).min(64);
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("nr-cancel")
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_new_run = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("nr-create")
                                    .small()
                                    .primary()
                                    .label("Create & start")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_new_run(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    fn render_sky_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sky_nodes = self.frame_nodes.clone();
        let layout = self.layout.clone();
        let bg_stars = self.bg_stars.clone();
        let selected = self.selected_targets.clone();
        let hovered_idx = self.hovered_idx;
        let yaw = self.yaw;
        let pitch = self.pitch;
        let zoom = self.zoom;
        let morph_2d = self.morph_2d;
        let focus3 = self.focus3;
        let focus2 = self.focus2;
        let elapsed = self.started_at.elapsed().as_secs_f32();
        let search_mask: Vec<bool> = sky_nodes.iter().map(|n| self.matches_search(n)).collect();
        let id_to_idx: BTreeMap<String, usize> = sky_nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        let view_entity = cx.entity().clone();

        canvas(
            move |bounds, _window, cx| {
                let mut laid = layout.clone();
                sky::project_nodes(&mut laid, bounds, yaw, pitch, zoom, morph_2d, focus3, focus2);
                let _ = view_entity.update(cx, |this, _| {
                    this.canvas_bounds = bounds;
                    this.layout = laid.clone();
                });
                laid
            },
            move |bounds, laid, window, _cx| {
                // Deep space backdrop
                window.paint_quad(fill(bounds, hsla(224.0 / 360.0, 0.38, 0.032, 1.0)));

                let w = bounds.size.width.into_f32();
                let h = bounds.size.height.into_f32();
                let ox = bounds.origin.x.into_f32();
                let oy = bounds.origin.y.into_f32();

                // Twinkling background starfield
                for s in &bg_stars {
                    let twinkle = 0.65 + 0.35 * (elapsed * 1.1 + s.phase).sin();
                    let sx = ox + s.x * w;
                    let sy = oy + s.y * h;
                    let b = Bounds {
                        origin: point(px(sx - s.r), px(sy - s.r)),
                        size: size(px(s.r * 2.0), px(s.r * 2.0)),
                    };
                    window.paint_quad(
                        fill(b, hsla(220.0 / 360.0, 0.3, 0.9, s.alpha * twinkle))
                            .corner_radii(Corners::all(px(s.r))),
                    );
                }

                // Draw edges
                for (i, n) in sky_nodes.iter().enumerate() {
                    let Some(pid) = n.parent.as_deref() else {
                        continue;
                    };
                    let Some(&pi) = id_to_idx.get(pid) else {
                        continue;
                    };
                    let (Some(a), Some(b)) = (laid.get(pi), laid.get(i)) else {
                        continue;
                    };
                    let mut ec = if n.status == NodeStatus::Working {
                        col_orange()
                    } else if n.stage == Stage::Delivered {
                        col_delivered()
                    } else if n.stage == Stage::Verified {
                        col_green()
                    } else if n.stage == Stage::Failed {
                        col_red()
                    } else {
                        let (hue, sat, lit) = cluster_color_hsl(&n.cluster);
                        hsla(hue, sat * 0.5, lit * 0.85, 0.38)
                    };
                    let active = search_mask.get(i).copied().unwrap_or(true);
                    ec.a = if active {
                        if n.status == NodeStatus::Working || n.stage == Stage::Verified || n.stage == Stage::Delivered {
                            0.46
                        } else {
                            0.24
                        }
                    } else {
                        0.06
                    };
                    sky::paint_edge(window, a.screen, b.screen, ec, if active { 1.2 } else { 0.8 });
                }

                // Draw stars (back-to-front by depth)
                let mut order: Vec<usize> = (0..laid.len()).collect();
                order.sort_by(|&a, &b| laid[a].depth.partial_cmp(&laid[b].depth).unwrap_or(std::cmp::Ordering::Equal));

                for i in order {
                    let Some(n) = sky_nodes.get(i) else {
                        continue;
                    };
                    let Some(ln) = laid.get(i) else {
                        continue;
                    };
                    let mut color = sky::star_color(n.state);
                    let visible = search_mask.get(i).copied().unwrap_or(true);
                    if !visible {
                        color.a *= 0.18;
                    }
                    let ring = n.ring_state.map(sky::star_color);
                    let is_hovered = hovered_idx == Some(i);
                    let is_selected = n.is_leaf && selected.contains(&n.id);
                    let dense_sky = laid.len() > 40;
                    let base_r = if dense_sky { ln.radius * 0.62 } else { ln.radius };
                    let radius = if n.is_leaf { base_r * ln.depth } else { base_r * ln.depth * 0.68 };
                    let show_sel_ring = is_selected && selected.len() <= 25;

                    if !n.is_leaf {
                        sky::paint_group_hub(window, ln.screen, (base_r * ln.depth * 0.72).max(3.6), is_hovered, ring);
                    } else if n.status == NodeStatus::Working {
                        let pulse = 1.0 + 0.18 * (elapsed * 5.0).sin();
                        sky::paint_glow_star(window, ln.screen, radius * pulse, color, is_hovered, show_sel_ring, ring);
                    } else {
                        sky::paint_glow_star(window, ln.screen, radius, color, is_hovered, show_sel_ring, ring);
                    }
                }
            },
        )
        .size_full()
    }
}

impl Render for SubRex64App {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(224.0 / 360.0, 0.38, 0.032, 1.0))
            .text_color(text_hi())
            .child(self.render_top_bar(cx))
            .child(self.render_manual_chip_bar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.dragging = true;
                        this.drag_moved = false;
                        this.last_mouse = e.position;
                        this.show_run_menu = false;
                        this.show_agent_menu = false;
                        this.open_worker_menu = None;
                        cx.notify();
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, _, cx| {
                        let was_click = !this.drag_moved;
                        this.dragging = false;
                        if was_click {
                            if let Some(hit) = sky::hit_test(&this.layout, e.position) {
                                this.focus_node(hit, e.modifiers.shift);
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if this.dragging {
                            let dx = e.position.x.into_f32() - this.last_mouse.x.into_f32();
                            let dy = e.position.y.into_f32() - this.last_mouse.y.into_f32();
                            if dx.abs() > 1.5 || dy.abs() > 1.5 {
                                this.drag_moved = true;
                            }
                            this.last_mouse = e.position;
                            if this.mode_2d {
                                let scale = (1.0 / this.zoom.max(0.25)) * 1.1;
                                this.focus2_target.x -= dx * scale;
                                this.focus2_target.y -= dy * scale;
                            } else {
                                this.yaw += dx * 0.008;
                                this.pitch = (this.pitch + dy * 0.008).clamp(-1.25, 1.25);
                            }
                            cx.notify();
                        } else {
                            let hit = sky::hit_test(&this.layout, e.position);
                            if hit != this.hovered_idx {
                                this.hovered_idx = hit;
                                cx.notify();
                            }
                        }
                    }))
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                        let dy = e.delta.pixel_delta(px(24.0)).y.into_f32();
                        let factor = if dy > 0.0 { 1.12 } else { 0.89 };
                        this.zoom = (this.zoom * factor).clamp(0.32, 3.8);
                        // Semantic zoom: >=1.55x drills into hovered/focused group; <=0.64x pops back out.
                        // Navigation never modifies `selected_targets`.
                        let candidate_id = this
                            .hovered_idx
                            .and_then(|i| this.frame_nodes.get(i))
                            .filter(|n| !n.is_leaf && this.graph_index.has_children(&n.id))
                            .map(|n| n.id.clone())
                            .or_else(|| {
                                this.focused_node_id
                                    .clone()
                                    .filter(|id| this.graph_index.has_children(id))
                            });
                        let can_enter = candidate_id.is_some();
                        let can_exit = this.nav.focus_id.is_some();
                        match depth_intent(this.zoom, 1.0, dy, can_enter, can_exit) {
                            Some(DepthIntent::In) => {
                                if let Some(id) = candidate_id
                                    && this.nav.drill_into(&this.graph_index, &id)
                                {
                                    this.zoom = 1.0;
                                    this.rebuild_frame();
                                }
                            }
                            Some(DepthIntent::Out) => {
                                if this.nav.drill_out(&this.graph_index) {
                                    this.zoom = 1.0;
                                    this.rebuild_frame();
                                }
                            }
                            None => {}
                        }
                        cx.notify();
                    }))
                    .child(self.render_sky_canvas(cx))
                    // Clean floating star labels (cluster names always with child count; leaf names only on hover, small selection, or search!)
                    .children(self.frame_nodes.iter().enumerate().filter_map(|(i, n)| {
                        let ln = self.layout.get(i)?;
                        let is_hovered = self.hovered_idx == Some(i);
                        let is_selected = self.selected_targets.contains(&n.id);
                        let small_sel = is_selected && self.selected_targets.len() <= 8;
                        let searching = !self.search_query.is_empty() && self.matches_search(n);
                        let is_data_ref = n.label.to_ascii_lowercase().contains("data ref");
                        let show_label = if !n.is_leaf && !is_data_ref {
                            true
                        } else {
                            is_hovered || small_sel || searching
                        };
                        if !show_label {
                            return None;
                        }
                        let x_pad = if is_selected { 18.0 } else { 10.0 };
                        let sx = ln.screen.x - self.canvas_bounds.origin.x.into_f32() + x_pad;
                        let sy = ln.screen.y - self.canvas_bounds.origin.y.into_f32() - 8.0;
                        let label_color = if n.status == NodeStatus::Working {
                            col_orange()
                        } else if n.stage == Stage::Delivered {
                            col_delivered()
                        } else if n.stage == Stage::Verified {
                            col_green()
                        } else if n.stage == Stage::Failed {
                            col_red()
                        } else if n.stage == Stage::Frozen {
                            col_frozen()
                        } else if n.stage == Stage::Decompiled {
                            col_white()
                        } else if !n.is_leaf {
                            text_hi()
                        } else {
                            text_mid()
                        };
                        let display_text = if !n.is_leaf {
                            let cnt = self.graph_index.direct_child_count(&n.id);
                            if cnt > 0 {
                                format!("{} ({cnt})", n.label)
                            } else {
                                n.label.clone()
                            }
                        } else {
                            n.label.clone()
                        };
                        Some(
                            div()
                                .absolute()
                                .left(px(sx))
                                .top(px(sy))
                                .text_xs()
                                .font_weight(if !n.is_leaf { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                .text_color(label_color.alpha(if is_hovered { 1.0 } else { 0.86 }))
                                .child(display_text),
                        )
                    }))
                    .when_some(self.render_nav_bar(cx), |d, bar| d.child(bar))
                    .child(self.render_corner_pills(cx))
                    .when(self.show_workers_drawer, |d| d.child(self.render_workers_drawer(cx)))
                    .when(self.show_telemetry_drawer && !self.show_inspector, |d| d.child(self.render_telemetry_drawer()))
                    .when(self.show_inspector, |d| d.child(self.render_inspector(cx)))
                    .when_some(self.render_selection_bar(cx), |d, bar| d.child(bar))
                    .child(self.render_live_status_line())
                    .when_some(self.render_hover_card(), |d, card| d.child(card))
                    .when_some(self.toast.clone(), |d, (msg, _)| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(34.0))
                                .left(px(14.0))
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(bg_panel())
                                .border_1()
                                .border_color(col_green().alpha(0.45))
                                .text_xs()
                                .text_color(text_hi())
                                .child(msg),
                        )
                    }),
            )
            .child(self.render_bottom_bar())
            .when(self.show_sweep_modal, |d| d.child(self.render_sweep_modal(cx)))
            .when(self.show_new_run, |d| d.child(self.render_new_run_modal(cx)))
    }
}

trait PixelsExt {
    fn into_f32(self) -> f32;
}

fn build_graph_index(nodes: &[SkyNode]) -> GraphIndex {
    let items: Vec<GraphItem> = nodes
        .iter()
        .map(|n| GraphItem {
            id: n.id.clone(),
            parent: n.parent.clone(),
            label: n.label.clone(),
            addr: n.addr.clone(),
            is_leaf: n.is_leaf,
        })
        .collect();
    GraphIndex::from_items(&items)
}

fn compute_frame(
    all_nodes: &[SkyNode],
    index: &GraphIndex,
    nav: &NavigationState,
    search: &str,
) -> (GraphFrame, Vec<SkyNode>) {
    let frame = index.frame(&FrameRequest {
        focus_id: nav.focus_id.clone(),
        page: nav.page,
        page_size: nav.page_size,
        search: search.to_string(),
    });
    let by_id: BTreeMap<&str, &SkyNode> = all_nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let nodes = frame
        .ids
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied().cloned())
        .collect();
    (frame, nodes)
}

impl SubRex64App {
    fn render_nav_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let f = &self.current_frame;
        if f.breadcrumbs.is_empty() && f.pages <= 1 {
            return None;
        }
        let page = f.page;
        let pages = f.pages;
        let start = f.start;
        let end = f.end;
        let total = f.total;
        let can_up = self.nav.focus_id.is_some();
        let crumbs: Vec<(String, String)> = f
            .breadcrumbs
            .iter()
            .filter_map(|id| self.graph_index.get(id).map(|it| (id.clone(), it.label.clone())))
            .collect();

        Some(
            div()
                .occlude()
                .absolute()
                .top(px(12.0))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded_full()
                        .bg(bg_panel())
                        .border_1()
                        .border_color(border_dim())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .when(can_up, |d| {
                            d.child(
                                Button::new("nav-up")
                                    .xsmall()
                                    .ghost()
                                    .label("← Up")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.nav.drill_out(&this.graph_index) {
                                            this.zoom = 1.0;
                                            this.rebuild_frame();
                                            cx.notify();
                                        }
                                    })),
                            )
                        })
                        .children(crumbs.into_iter().map(|(cid, lbl)| {
                            Button::new(SharedString::from(format!("crumb-{cid}")))
                                .xsmall()
                                .ghost()
                                .label(lbl)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.nav.focus_id = Some(cid.clone());
                                    this.nav.page = 0;
                                    this.zoom = 1.0;
                                    this.rebuild_frame();
                                    cx.notify();
                                }))
                        }))
                        .when(pages > 1, |d| {
                            d.child(
                                Button::new("nav-prev")
                                    .xsmall()
                                    .outline()
                                    .label("‹")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if page > 0 {
                                            this.nav.page = page - 1;
                                            this.rebuild_frame();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .px_1()
                                    .text_xs()
                                    .text_color(text_mid())
                                    .child(format!("{start}–{end} of {total}")),
                            )
                            .child(
                                Button::new("nav-next")
                                    .xsmall()
                                    .outline()
                                    .label("›")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if page + 1 < pages {
                                            this.nav.page = page + 1;
                                            this.rebuild_frame();
                                            cx.notify();
                                        }
                                    })),
                            )
                        }),
                ),
        )
    }
}
impl PixelsExt for Pixels {
    fn into_f32(self) -> f32 {
        self.into()
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_BRAND.into()),
                    appears_transparent: false,
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1380.0), px(860.0)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| SubRex64App::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
