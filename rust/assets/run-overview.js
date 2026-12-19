// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* The overview page of a run: the page a run's link opens. It shows the repository's capabilities as a sky
   (run-sky.js draws it), each capability in the color of how far it is (run-progress.js reads that from the
   run's records), one bar for the whole run, and the way to the detailed page. While the run waits for its
   owner's scope the sky lies flat as a tree with a tick box on every capability; the rules of a selection are
   the selection page's own (planner.js, progressive-graph.js), and so are the submission (execution.js) and what
   holds it back or stands as a note before it (understanding-graph.js).
   Words the run page already has (stage titles, a run's state, the steps of the discovery) are taken from
   run-dashboard.js; this page's own are in ZH below. The pure parts are exported for tests; the browser part
   builds DOM nodes with textContent only (a capability's name and description are data). */
(function (root, factory) {
  "use strict";
  const api = factory(root);
  if (typeof module === "object" && module.exports) module.exports = api;
  else {
    root.NanolizeRunOverview = api;
    if (root.document && root.document.getElementById("sky")) root.NanolizeRunPage = api.start(root);  // the running page: stop() and refresh()
  }
})(typeof self !== "undefined" ? self : this, function (root) {
  "use strict";

  /* The scripts this page stands on. In the page each has set its global; a test in Node requires the files. */
  const lib = (name, file) => root[name] || (typeof require === "function" ? require("./" + file) : null);
  function modules(given) {
    const g = given || {};
    return {progress: g.progress || lib("NanolizeRunProgress", "run-progress.js"), sky: g.sky || lib("NanolizeRunSky", "run-sky.js"),
      planner: g.planner || lib("NanolizePlanner", "planner.js"), groups: g.groups || lib("NanolizeProgressiveGraph", "progressive-graph.js"),
      execution: g.execution || lib("NanolizeCapabilityExecution", "execution.js"), flow: g.flow || lib("NanolizeRunFlow", "run-flow.js"),
      dashboard: g.dashboard || lib("NanolizeRunDashboard", "run-dashboard.js"),
      graph: g.graph === null ? null : g.graph || lib("NanolizeUnderstandingGraph", "understanding-graph.js")};
  }

  const list = value => Array.isArray(value) ? value : [];
  const record = value => value && typeof value === "object" && !Array.isArray(value) ? value : {};
  const whole = value => typeof value === "number" && isFinite(value) && value >= 0 ? Math.floor(value) : 0;
  const attempt = (run, otherwise) => { try { return run(); } catch (error) { return otherwise; } };

  /* A capability's state in words, and the words execution.js writes on the Submit button and in its panel
     (they are written there in English; the page puts them in its language where it has them). */
  const STATE_WORDS = {out: "Dropped", dim: "To rewrite", ready: "Frozen", wrote: "Rewritten",
    pass: "Verified", fail: "Failed", kept: "Kept"};
  /* Why code is kept as the original's, in the words a card has room for, by the manifest's reason (the selection
     page's table has a sentence for each: planner.js KEEP_REASONS). */
  const KEPT_WHY = {owner_choice: "Your choice", kept_by_rule: "Device kernel code, found by the rule", needed_by_scope: "The selected scope needs it",
    data_table: "A data table", file_choice: "Listed by its path", needed_by_kept: "Kept code needs it"};
  const EXECUTION_WORDS = ["Submit & start", "Contacting service…", "Resume status", "Run paused", "Run in progress",
    "Retry original selection", "Run complete", "Submit with this reason", "Execution service unavailable",
    "The scope check holds this selection back", "Execution progress", "No job was started. This selection is held back for:",
    "Why this selection should start as it is", "At most 2,000 characters. Press “Submit with this reason” when it is written."];
  // One paragraph of its panel, which execution.js writes as three pieces in a row.
  const EXECUTION_PARTS = ["Changing the choices and submitting again makes the check again, for the selection that is then sent. ",
    "What no choice changes needs a corrected manifest and a new review. To start this selection as it is, say why: ",
    "the reason is kept with the job, and the job's record says that one was given."];
  /* What understanding-graph.js writes on a Submit it holds back (submitGate): the button's words and the
     message, whose last sentence speaks of the selection page's own controls and is left out here. */
  const GATE_TAIL = " You can explore the graph and export your selection now.";
  const GATE_WORDS = ["Review needed", "Checks needed",
    "The structure information of this plan is not marked as reviewed. The host agent must bind the reviewed manifest again before this run can start.",
    "This manifest is bound to a structure index and declares no verification checks. The host agent must declare checks before this run can start."];
  /* The notes the selection page writes itself, from what the plan holds (viewer.js; a test holds these to its
     sentences): source files no capability maps, a plan without a structure index or with one of an earlier
     version. */
  const PLAN_NOTES = {
    unmapped: "{n} unmapped original source files count toward the baseline; review their capability mapping before rewriting.",
    unbound: "This plan is not bound to a structure index: references between capabilities are not shown.",
    earlier: "The structure information of this plan was written by an earlier version of nanolize and is not shown. To see how the capabilities relate, remove that block from the manifest, bind the manifest to a structure index and plan it again."};
  // The stage titles as the server names them (run_dashboard.STAGES), for a view that carries no model.
  const STAGE_TITLES = {discover: "Discover", scope: "Select scope", freeze: "Freeze contract", rewrite: "Rewrite",
    verify: "Verify & repair", deliver: "Deliver"};

  /* Page language. English text is the key; a missing translation falls back to English. {name} slots are
     filled once, so a capability's name is never expanded again. */
  const ZH = {
    "Detailed progress": "详细进度", "Capability list": "能力列表", "Capabilities": "能力", "Choose the scope": "选择范围",
    "Progress of the run": "运行进度", "Stage {n} / {of} · {title}": "阶段 {n} / {of} · {title}",
    "Frozen {n} / {of}": "已冻结 {n} / {of}", "Rewritten {n} / {of}": "已重写 {n} / {of}", "Verified {n} / {of}": "已验证 {n} / {of}",
    "Failed {n}": "未通过 {n}", "Cannot be verified {n}": "无法验证 {n}", "{n} capabilities mapped": "已分析出 {n} 个能力",
    "1 capability mapped": "已分析出 1 个能力", "1 public class or callable": "1 个对外的类或函数",
    "Point at a capability to read about it here: what it is, how large it is, whether it is selected, and why a tick box takes no click.": "把指针移到某个能力上，这里会显示它的说明：它是什么、有多大、是否选中，以及勾选框为什么不能点。",
    "Dropped": "丢弃", "To rewrite": "待重写", "Frozen": "已冻结", "Rewritten": "已重写",
    "Verified": "已验证", "Failed": "未通过", "cannot be fully verified": "无法完整验证",
    "Mapped, not chosen yet": "已分析，尚未选择", "Kept": "保留", "A group": "分组",
    "Mapping the repository": "正在分析仓库", "Mapping the repository · step {n} of {of}: {step}": "正在分析仓库 · 第 {n} / {of} 步：{step}",
    "The run stopped before a job started. The detailed page says why.": "运行在作业开始前停下了。原因见详细页面。",
    "The host agent submits the scope: nobody is asked.": "范围由 host agent 提交，不需要任何人操作。",
    "Selected {n}": "选中 {n}", "Selected {n} of {of}": "选中 {n} / {of}", "{n} more below": "下面还有 {n} 个", "{name}, continued": "{name}（续）",
    "Delivered. Every rewritten capability is verified.": "已交付。重写的每个能力都已验证。", "Delivered.": "已交付。",
    "Delivered with gaps.": "已交付，但有缺口。",
    "{gap} of {leaves} capabilities cannot be fully verified.": "{leaves} 个能力中有 {gap} 个无法完整验证。",
    " ({n} of {of} verified by nothing)": "（{of} 个里有 {n} 个没有被任何检查验证）",
    "The capability map is complete: {n} capabilities": "功能图分析完成：共 {n} 个能力",
    "Holds": "包含", "{n} capabilities": "{n} 个能力", "{n} capabilities: {parts}": "{n} 个能力：{parts}", ", ": "、",
    "{n} verified": "{n} 个已验证", "{n} failed": "{n} 个未通过", "{n} rewritten": "{n} 个已重写", "{n} frozen": "{n} 个已冻结",
    "{n} to rewrite": "{n} 个待重写", "{n} cannot be verified": "{n} 个无法验证", "Code, with all under it": "代码（含下属）",
    "Static": "静止", "Stop the sky from turning": "让星空停止旋转", "Let the sky turn again": "让星空继续旋转",
    "Lay the sky flat: the tree of the selection, every capability in the color of how far it is": "平铺成 2D 功能图：和选择范围时同一棵树，每个能力按进度着色",
    "Back to the sky in space": "回到 3D 星空", "The sky in space, or flat as a tree": "3D 星空或 2D 功能图",
    "Point at a capability to read about it here: what it is, how far it is, its tests, and who works on it now.": "把指针移到某个能力上，这里会显示它的说明：它是什么、进度到哪一步、测试情况，以及现在谁在处理它。",
    "{name}: {state}": "{name}：{state}",
    "Find a capability": "查找能力", "{n} found": "找到 {n} 个", "none found": "没有找到", "Whole tree": "整棵树",
    "Point here to see what the selection dropped; click to keep it shown": "指向这里可以看到丢弃的部分；点击可保持显示",
    "{n}% of the code selected": "选中 {n}% 的代码", "A lock: the box takes no click. Point at the row to read why.": "带锁的行不能取消勾选，指向它可以看到原因。",
    "Time": "用时", "Point at a count to light the capabilities it counts; click to keep them lit": "指向一个计数，星空里只点亮它数的那些能力；点击可保持点亮",
    "This run's function graph cannot be read right now, so there is nothing to draw. The detailed page shows the run step by step.":
      "现在读不到这次运行的功能图，所以这里没有可画的内容。详细页按步骤显示这次运行。",
    "{fail} of {leaves} capabilities fail their tests.": "{leaves} 个能力中有 {fail} 个未通过测试。",
    "The detailed page says which.": "具体是哪些见详细页面。",
    "Delivered with failures: {fail} of {leaves} capabilities fail their tests.": "已交付，但有失败：{leaves} 个能力中 {fail} 个未通过测试。",
    "The run failed in stage {n}: {title}.": "运行在阶段 {n}（{title}）失败。", "The run was cancelled in stage {n}: {title}.": "运行在阶段 {n}（{title}）被取消。",
    "Open the report": "打开报告", "Open detailed progress": "打开详细进度",
    "The run waits for your choice of scope. Choose it on the detailed page.": "运行在等你选择范围。请到详细页面选择。",
    "This plan is shown in part here, so the scope cannot be chosen on this page. Choose it on the detailed page.":
      "这里只显示了计划的一部分，不能在本页选择范围。请到详细页面选择。",
    "The controller has a question for you. Answer it on the detailed page.": "controller 有一个问题要问你。请到详细页面回答。",
    "The controller asks you to authorize a change. The detailed page says which.": "controller 请你授权一项修改。具体内容见详细页面。",
    "The run is paused and waits for you. The detailed page says why and how to go on.": "运行已暂停，在等你处理。原因和继续的办法见详细页面。",
    "Core features": "核心功能", "All features": "全部功能", "Custom selection": "自定义选择",
    "their own code {kept} of {all} tokens": "自身代码 {kept} / {all} tokens", "1 note": "1 条说明", "{n} notes": "{n} 条说明",
    "The tokens of each selected capability's own files, added up: a file that two capabilities map counts in both, and configuration is not counted. The selection page's estimate for the rewrite is on the detailed page.": "每个选中能力自己的文件的 tokens 之和：两个能力共用的文件会各算一次，配置不计入。选择页对重写规模的估算见详细页面。",
    "Notes of the selection page: open the detailed page to read them": "选择页的说明：到详细页面查看全文",
    "+{n} more on the detailed page": "另有 {n} 条见详细页面",
    "Scope check": "范围检查", "Holds a submission back": "会拦下提交",
    "Selected “{name}” with what it needs.": "已选中“{name}”及其依赖。", "Dropped “{name}” with what depends on it.": "已丢弃“{name}”及依赖它的能力。",
    "“{name}” stays: it is required, or a selected capability needs it.": "“{name}”保持选中：它是必需的，或有选中的能力依赖它。",
    "Core features and what they depend on are selected.": "已选中核心功能及其依赖。", "All features are selected.": "已选中全部功能。",
    "Foundation: it is selected in every scope.": "基础能力：任何范围都选中。", "Required by the core workflow.": "核心流程需要它。",
    "Pinned as selected, with what it needs.": "已固定选中，连同它的依赖。",
    "Needed by selected capabilities: {names}. Untick those first.": "选中的能力需要它：{names}。请先去掉它们。",
    "Everything under it is required, or needed by a selected capability.": "它下面的每个能力都是必需的，或被选中的能力依赖。",
    "Review needed": "需要先审阅", "Checks needed": "需要先声明检查",
    "The structure information of this plan is not marked as reviewed. The host agent must bind the reviewed manifest again before this run can start.":
      "这份计划的结构信息没有标记为已审阅。host agent 需要重新绑定审阅过的 manifest，运行才能开始。",
    "This manifest is bound to a structure index and declares no verification checks. The host agent must declare checks before this run can start.":
      "这份 manifest 绑定了结构索引，但没有声明任何验证检查。host agent 需要先声明检查，运行才能开始。",
    "This selection cannot be submitted yet. The detailed page says what is missing.": "这个选择还不能提交。缺什么见详细页面。",
    "{n} unmapped original source files count toward the baseline; review their capability mapping before rewriting.":
      "有 {n} 个原始源文件没有映射到任何能力，但计入基线；重写前请检查它们的能力映射。",
    "This plan is not bound to a structure index: references between capabilities are not shown.": "这份计划没有绑定结构索引：能力之间的引用关系不显示。",
    "The structure information of this plan was written by an earlier version of nanolize and is not shown. To see how the capabilities relate, remove that block from the manifest, bind the manifest to a structure index and plan it again.":
      "这份计划的结构信息由较早版本的 nanolize 写入，不显示。要查看能力之间的关系，请从 manifest 中去掉这一块，把 manifest 绑定到结构索引后重新生成计划。",
    "The inventory of this plan is incomplete: the sizes shown are subtotals of what was measured.": "这份计划的清单不完整：显示的规模只是已测量部分的小计。",
    "Show what is under {name}": "展开 {name}", "Hide what is under {name}": "收起 {name}",
    "Tests": "测试", "{passed} / {total} passing": "{passed} / {total} 通过", "none yet": "还没有", "exempted from a leaf test": "已豁免，没有叶子测试", "Code": "代码",
    "1 file": "1 个文件", "{n} files": "{n} 个文件", "{n} tokens": "{n} tokens", "Depends on": "依赖", "+{n} more": "另有 {n} 个",
    "Interface": "对外接口", "{n} public classes and callables": "{n} 个对外的类和函数", "Now": "现在", "Capability": "能力", "State": "状态",
    "Submit & start": "提交并开始", "Contacting service…": "正在联系服务…", "Resume status": "重新读取状态", "Run paused": "运行已暂停",
    "Run in progress": "运行进行中", "Retry original selection": "重试原来的选择", "Run complete": "运行已结束",
    "Submit with this reason": "带上这条理由提交", "Execution service unavailable": "执行服务不可用",
    "The scope check holds this selection back": "范围检查拦下了这个选择", "Execution progress": "执行进度",
    "No job was started. This selection is held back for:": "没有启动作业。这个选择被拦下的原因：",
    "Why this selection should start as it is": "为什么要按现在的选择开始",
    "At most 2,000 characters. Press “Submit with this reason” when it is written.": "最多 2,000 个字符。写好后点“带上这条理由提交”。",
    [EXECUTION_PARTS.join("")]: "改了选择再提交，会对那时提交的选择重新检查。任何选择都改变不了的问题，需要修正 manifest 并重新开始审阅。如果要按现在的选择开始，请写明理由：理由会随作业保存，作业的记录里会注明给过理由。",
    "Waiting for Submit": "等待提交",
    "Kept {n}": "保留 {n}", "Kept in part": "部分保留",
    "Your choice": "你的选择", "Device kernel code, found by the rule": "设备内核代码（规则找到的）", "The selected scope needs it": "所选范围需要它",
    "A data table": "数据表", "Listed by its path": "按路径点名保留", "Kept code needs it": "保留的代码需要它",
    "Nothing here can verify it": "本机无法验证它", "Why": "原因",
    "Keep “{name}”: its code stays as it is, nobody rewrites it": "保留“{name}”：代码保持原样，不会被重写",
    "Rewrite “{name}” again": "让“{name}”重新参与重写",
    "“{name}” is kept: its code stays as it is, nobody rewrites it, and it counts on neither side of the size.": "“{name}”保留：代码保持原样，不会被重写，也不计入体积对比。",
    "“{name}” is rewritten again.": "“{name}”重新参与重写。",
    "Kept by the run's settings: it cannot be changed here.": "按这次运行的设置保留，这里不能改。",
    "Kept: the code stays as it is, nobody rewrites it. Click the mark of a row, or press K on it.": "保留：代码保持原样，不会被重写。点击行尾的标记，或在该行按 K。",
    "{n}% kept": "其中 {n}% 保留",
    "Agent": "Agent", "Ask the agent, or let it suggest ways to choose": "问 agent，或者让它推荐几种选法",
    "Suggest ways to choose": "推荐选法", "Ask again": "重新推荐",
    "The agent reads the repository and suggests a few ways to choose, each for a use: what to rewrite, what to drop, and what to keep.": "agent 会阅读仓库，按不同用途推荐几种选法：哪些重写、哪些丢弃、哪些保留。",
    "The agent is reading the repository…": "agent 正在阅读仓库…", "The agent is reading the repository… {time}": "agent 正在阅读仓库… {time}",
    "The agent is thinking…": "agent 正在思考…", "The agent is thinking… {time}": "agent 正在思考… {time}",
    "Selects {kept} of {of}": "选中 {kept} / {of}", "{n} kept": "{n} 个保留", "{n}% of the code": "代码的 {n}%",
    "“{title}” is selected. Adjust it in the tree before Submit.": "已按“{title}”选好。提交前可以在树上调整。",
    "The agent changed the selection. Adjust it in the tree before Submit.": "agent 已改好选择。提交前可以在树上调整。",
    "Not applied: the selection was changed on the page while the agent was thinking. Ask again if you still want the change.":
      "没有应用：agent 思考期间页面上的选择已经改过。如果仍然需要，请再问一次。",
    "Not applied: {why}": "没有应用：{why}", "Ask the agent…": "问 agent，或让它帮你选…", "Send": "发送",
    "The agent's advice": "agent 的建议", "Message to the agent": "给 agent 的消息",
    "Not kept: {names}": "没有保留：{names}",
    "“{name}” is kept as the original's and names code of {names}, which this selection drops. Kept code is never edited: take its mark off (it is then rewritten for this selection), or select what it names.":
      "“{name}”被标为保留，但它的代码里写着 {names} 的代码，而这个选择丢弃了它们。保留的代码不会被任何人修改：请去掉它的保留标记（它会随这个选择重写），或者把它指向的能力选回来。",
    "A file that is kept as the original's names code of {names}, which this selection drops. Kept code is never edited: select what it names.":
      "有一个保留的文件里写着 {names} 的代码，而这个选择丢弃了它们。保留的代码不会被任何人修改：请把它指向的能力选回来。",
    "{name} names code of {names}": "{name} 的代码里写着 {names} 的代码",
    "{name} names code this selection drops": "{name} 的代码里写着这个选择丢弃的代码",
    "Kept code is never edited, so its files would name files that are not there: it is rewritten for this selection instead.": "保留的代码不会被任何人修改，所以它会指向不存在的文件：这部分改为随这个选择重写。",
    "; ": "；",
  };
  let locale = "en";
  function setLocale(value) { locale = value === "zh-CN" ? "zh-CN" : "en"; return locale; }
  function T(template, values) {
    const chosen = locale === "zh-CN" && Object.hasOwn(ZH, template) ? ZH[template] : template;
    // A value that is missing leaves its place empty: "null" and "undefined" are no words of a page.
    return values ? chosen.replace(/\{(\w+)\}/g, (slot, key) => !Object.hasOwn(values, key) ? slot : values[key] == null ? "" : String(values[key])) : chosen;
  }
  const count = value => whole(value).toLocaleString("en-US");
  // How many of a thing, in words: one of them has its own sentence.
  const mapped = n => whole(n) === 1 ? T("1 capability mapped") : T("{n} capabilities mapped", {n: count(n)});
  const declared = n => whole(n) === 1 ? T("1 public class or callable") : T("{n} public classes and callables", {n: count(n)});
  // What a page may write of a value that should be text: the text, or nothing.
  const words = value => typeof value === "string" ? value : typeof value === "number" && isFinite(value) ? String(value) : "";

  /* ---- The selection: the selection page's rules over an /api/plan answer ---- */

  /* An /api/plan answer as planner.js and progressive-graph.js read a plan. The answer names how many files a
     capability maps and holds no inventory; a selection's locked and excluded follow from ids, parents,
     dependencies and what is required alone, so the sizes are left empty. */
  function plannerPlan(plan) {
    const from = record(plan);
    return {...from, capabilities: list(from.capabilities).filter(item => item && typeof item === "object")
      .map(item => ({...item, parent: item.parent ?? null, depends_on: list(item.depends_on), files: []})),
      locked: list(from.locked), excluded: list(from.excluded), inventory: {}, baseline: {source_lines: 0}, protected_files: [],
      manifest: {checks: []}};
  }

  /* Whether this page may offer the selection: the review serves a submission, the answer holds the whole plan
     (one that left capabilities or dependencies out would apply the rules to a part), and it is a current
     plan (rewrite, explicit scope). Anything else is chosen on the detailed page. */
  function selectable(plan) {
    const p = record(plan);
    return p.available === true && p.phase === "review" && p.truncated !== true && typeof p.submit_url === "string" && p.submit_url !== ""
      && typeof p.operation_contract_digest === "string" && typeof p.manifest_sha256 === "string"
      && p.mode === "rewrite" && p.scope_policy === "explicit" && typeof p.retain_percent === "number" && list(p.capabilities).length > 0;
  }

  /* One selection in the making. Every change goes through the selection page's own functions: a preset is
     planner.scopePreset, a tick or an untick (of one capability or of a branch) progressive-graph.selectGroup,
     and what is kept is planner.planCapabilities of the result. It throws for a plan those functions refuse. */
  function chooser(plan, given) {
    const m = modules(given), engine = m.planner, groups = m.groups, full = plannerPlan(plan);
    const index = groups.createIndex(full.capabilities);
    const core = engine.graph(full).keepClosure(full.capabilities.filter(node => node.required).map(node => node.id));
    let requested = {mode: full.mode || "rewrite", scopePolicy: full.scope_policy || null, retainPercent: full.retain_percent,
      locked: [...full.locked], excluded: [...full.excluded]};
    let current = engine.planCapabilities(full, requested);
    const apply = next => { const planned = engine.planCapabilities(full, {...requested, ...next}); requested = {...requested, ...next}; current = planned; };
    const sizes = new Map(full.capabilities.map(node => [node.id, node.tokens]));
    const measured = [...sizes.values()].every(value => typeof value === "number" && value >= 0);
    const byId = new Map(full.capabilities.map(node => [node.id, node]));
    /* What the owner keeps as the original's code (a selection's `carried`: planner.js keeping). `fixed`: the
       capabilities the plan's manifest keeps whole already (the entry's carry=, the rule, what cannot be
       verified), which no tick here changes; `mapped`: how many files each capability maps, by which one that
       maps none (a group) is offered through what stands under it. */
    const mapped = new Map(list(record(plan).capabilities).filter(item => item && item.id != null).map(item => [item.id, whole(item.files)]));
    const fixed = new Map(full.capabilities.filter(node => record(node.kept).state === "whole").map(node => [node.id, node.kept]));
    const offered = id => mapped.get(id) > 0 && !fixed.has(id);
    let carried = new Set();
    const under = id => attempt(() => index.descendants(id), [id]);
    // The selection page's own test of a tick box that takes no click (viewer.js: protectedCount === total).
    const held = id => { const found = groups.summarize(full, index, id, current.selection.kept, requested.locked); return found.total > 0 && found.protectedCount === found.total; };
    return {
      total: full.capabilities.length, core,
      /* Why a capability cannot be left out as the selection stands, in the selection page's order of reasons
         (viewer.js): it is a foundation, the core needs it, it is pinned, kept capabilities depend on it
         (`users`: their names), or it is a group of nothing but such. Null for one that can be left out. */
      why(id) {
        const node = byId.get(id);
        if (!node || !held(id)) return null;
        if (node.required) return {kind: "foundation"};
        if (core.has(id)) return {kind: "core"};
        if (requested.locked.includes(id)) return {kind: "pinned"};
        const kept = new Set(current.selection.kept);
        const users = full.capabilities.filter(item => kept.has(item.id) && item.id !== id && item.depends_on.includes(id)).map(item => words(item.label) || String(item.id));
        return users.length ? {kind: "needed", users} : {kind: "group"};
      },
      kept: () => new Set(current.selection.kept),
      requested: () => ({locked: [...requested.locked], excluded: [...requested.excluded]}),
      // What the tick box of a capability shows: all, some or none of what stands under it is kept, and whether nothing of it can be left out.
      summary(id) {
        const found = groups.summarize(full, index, id, current.selection.kept, requested.locked);
        return {checked: found.checked, indeterminate: found.indeterminate, locked: found.total > 0 && found.protectedCount === found.total,
          kept: found.kept, total: found.total};
      },
      choose(id, keep) { const next = groups.selectGroup(full, index, requested, id, keep, engine); apply({locked: next.locked, excluded: next.excluded}); return next; },
      preset(name) { apply(engine.scopePreset(full, name)); },
      // The selection page's own name for what is kept.
      label() {
        const kept = current.selection.kept;
        return kept.length === core.size && kept.every(id => core.has(id)) ? "core" : kept.length === full.capabilities.length ? "all" : "custom";
      },
      /* The tokens of the kept capabilities' own files, and of all capabilities', each capability by itself
         (the plan's own_tokens); null where the plan does not measure every capability. This is not the
         selection page's estimate, which counts a shared file once and adds configuration: that is made
         from the inventory of every file, which /api/plan does not carry. */
      tokens() {
        if (!measured) return null;
        let kept = 0, all = 0;
        for (const [id, value] of sizes) { all += value; if (current.selection.kept.includes(id)) kept += value; }
        return {kept, all};
      },
      /* Kept as the original's. `keeps(id)`: of what stands under a capability and is kept in the selection, how
         much its owner keeps as the original's ({on, some}: all or a part of what can be), whether a tick here
         can change it (`can`), and where the manifest keeps it whole already, why (`fixed`: the reason's code).
         `keep(id, on)`: ticks or unticks all of it that can be. `carried()`: what Submit names. */
      keeps(id) {
        const kept = new Set(current.selection.kept), mine = under(id).filter(other => kept.has(other) && offered(other));
        const on = mine.filter(other => carried.has(other)).length, held = fixed.get(id);
        return {can: mine.length > 0, on: mine.length > 0 && on === mine.length, some: on > 0 && on < mine.length,
          fixed: held ? words(held.reason) || "kept" : !mine.length && under(id).some(other => fixed.has(other) && kept.has(other))
            && under(id).filter(other => kept.has(other) && mapped.get(other) > 0).every(other => fixed.has(other)) ? "kept" : null};
      },
      keep(id, on) {
        const kept = new Set(current.selection.kept);
        for (const other of under(id)) if (offered(other) && kept.has(other)) { if (on) carried.add(other); else carried.delete(other); }
      },
      carried: () => { const kept = new Set(current.selection.kept); return [...carried].filter(id => kept.has(id)).sort(); },
      setCarried(ids) { carried = new Set(list(ids).filter(id => offered(id))); },
      /* A whole selection in the place of this one (the agent's answer, or one of the ways it suggests): what it
         pins and leaves out goes through the planner like a tick, which throws for what the rules refuse; what it
         keeps as the original's replaces what was kept so, where it says (`carried`). */
      set(selection) {
        apply({locked: [...list(selection.locked)], excluded: [...list(selection.excluded)]});
        if (Array.isArray(selection.carried)) carried = new Set(selection.carried.filter(id => offered(id)));
      },
      // The selection as the agent is told it: what is pinned, left out and kept as the original's.
      selection() { return {locked: [...requested.locked], excluded: [...requested.excluded], carried: this.carried()}; },
      /* The tokens of the kept capabilities that stay as the original's (the owner's ticks and the manifest's own),
         each capability by itself as in `tokens`; null where the plan does not measure every capability. */
      heldTokens() {
        if (!measured) return null;
        const kept = new Set(current.selection.kept);
        let held = 0;
        for (const [id, value] of sizes) if (kept.has(id) && (carried.has(id) || fixed.has(id))) held += value;
        return held;
      },
      // What Submit sends: the selection page's selectionPayload, and what the owner keeps as the original's where there is any.
      payload() {
        const kept = this.carried();
        return {schema_version: 3, manifest_sha256: full.manifest_sha256, retain_percent: requested.retainPercent,
          locked: [...current.locked], excluded: [...current.excluded], ...(kept.length ? {carried: kept} : {})};
      },
    };
  }

  /* What the selection page reads of the plan to hold Submit back and to show its notes, as /api/plan carries
     it for a review (`review`): the structure block's status, how many checks the manifest declares, the scope
     check in classes and counts, the plan's own notes. */
  const reads = plan => record(record(plan).review);

  /* Why Submit is held back for this plan, or null: {button, message}. The rule and the words are the
     selection page's (understanding-graph.js submitGate), given what it is given there: the plan's block and
     its manifest's checks (their number is all the rule reads). A page without that script holds a plan with a
     block back, since it cannot tell. */
  function gateOf(plan, given) {
    const m = modules(given), told = reads(plan), block = told.understanding == null ? null : told.understanding;
    const shut = {button: "Review needed", message: ""};
    if (!m.graph) return block && typeof block === "object" ? shut : null;
    const gate = attempt(() => m.graph.submitGate(block, {checks: Array.from({length: whole(told.checks)})}), shut);
    return gate ? {button: words(gate.button) || shut.button, message: words(gate.message).replace(GATE_TAIL, "")} : null;
  }

  /* The notes the selection page shows before Submit, as short texts: {kind, text, holds}. First what its scope
     check says (understanding-graph.js scopeSummary: one row for each class with something to say; `holds`
     where this review holds a submission back for it), then the notes it writes from the plan (PLAN_NOTES)
     and the plan's own warnings and limitations as nanolize wrote them. The notes that depend on the checks'
     record or on the inventory (check groups left out of acceptance, a budget below the minimum) are on the
     detailed page alone. `more`: how many of the plan's notes the answer left out. */
  function notesOf(plan, given) {
    const m = modules(given), told = reads(plan), notes = [];
    const check = m.graph && told.scope_check ? attempt(() => m.graph.scopeCheck({scope_check: told.scope_check}), null) : null;
    const summary = check ? attempt(() => m.graph.scopeSummary(check), null) : null;
    if (summary && check.status !== "checked") notes.push({kind: "scope", text: words(list(summary.lines)[0]), holds: false});
    for (const row of summary && check.status === "checked" ? list(summary.rows) : [])
      notes.push({kind: "scope", text: [words(row.label), words(row.sentence)].filter(Boolean).join(": "), holds: check.mode === "block" && Boolean(row.blocks)});
    const state = m.graph ? attempt(() => m.graph.blockState(told.understanding == null ? null : told.understanding), "none") : null;
    if (whole(told.protected_files)) notes.push({kind: "plan", text: T(PLAN_NOTES.unmapped, {n: count(told.protected_files)})});
    if (state === "earlier") notes.push({kind: "plan", text: T(PLAN_NOTES.earlier)});
    if (told.complete === false) notes.push({kind: "plan", text: T("The inventory of this plan is incomplete: the sizes shown are subtotals of what was measured.")});
    const own = list(told.notes).filter(text => typeof text === "string" && text.trim());
    for (const text of own) notes.push({kind: "plan", text});
    if (state === "none" && Object.keys(told).length) notes.push({kind: "plan", text: T(PLAN_NOTES.unbound)});
    const more = Math.max(0, whole(told.notes_total) - list(told.notes).length);
    return {notes: notes.filter(note => note.text), more, count: notes.filter(note => note.text).length + more};
  }

  /* ---- Words ---- */

  // A stage's title in the page's language: the view's own model names it, the catalog otherwise.
  function stageTitle(view, n, id, m, catalog) {
    const key = words(id) || words(list(m.progress && m.progress.STAGE_IDS)[n - 1]);
    const named = record(list(record(record(view).model).stages)[n - 1]).title
      || record(list(record(catalog).stages).find(stage => stage && stage.id === key)).title || (Object.hasOwn(STAGE_TITLES, key) ? STAGE_TITLES[key] : null);
    return typeof named === "string" && named ? m.dashboard.T(named) : key || String(n);
  }

  // The public classes and callables the plan's capabilities declare: the small stars of the sky.
  const starsOf = plan => list(record(plan).capabilities).reduce((sum, item) => sum + (whole(record(item).interface_total) || list(record(item).interface).length), 0);

  /* The bar's words: the stage, the percentage, and beside them the true counts of the kept leaves (how many
     are selected, of how many where some were left out, and of those how many have their tests ready, are written and pass), with how many fail and
     how many cannot be verified where there are any. Before a job there is nothing to count but the capabilities
     of the plan and the public classes and callables round them. `dots`: the look of each count's dot, which is
     the look of a capability in that state in the sky, so the counts are the sky's legend. `keys`: what each
     count counts (ready, wrote, pass, fail, gap), which the page lights in the sky when the count is pointed at; "out" for
     the first count where the selection left capabilities out, which the page then shows as ghosts. */
  function barWords(progress, view, plan, given, catalog) {
    const m = modules(given), stage = record(progress.stage);
    const c = Object.fromEntries(["leaves", "all", "kept", "ready", "wrote", "pass", "fail", "gap"].map(key => [key, whole(record(progress.counts)[key])]));
    const known = record(plan).available === true, stars = starsOf(plan);
    // (Of how many: the leaves of the whole graph, where the selection left some out. What is kept as the original's
    // code is nobody's to write: it has a count of its own, and the tests, the writing and the passing are of the rest.)
    const of = Math.max(0, c.leaves - c.kept);
    const counts = c.leaves ? [c.all > c.leaves ? T("Selected {n} of {of}", {n: c.leaves, of: c.all}) : T("Selected {n}", {n: c.leaves}),
      ...(c.kept ? [T("Kept {n}", {n: c.kept})] : []), T("Frozen {n} / {of}", {n: c.ready, of}), T("Rewritten {n} / {of}", {n: c.wrote, of}),
      T("Verified {n} / {of}", {n: c.pass, of}), ...(c.fail ? [T("Failed {n}", {n: c.fail})] : []),
      ...(c.gap ? [T("Cannot be verified {n}", {n: c.gap})] : [])]
      : known ? [mapped(list(plan.capabilities).length), ...(stars ? [declared(stars)] : [])] : [];
    const held = c.kept ? [""] : [], heldDot = c.kept ? ["kept"] : [], heldKey = c.kept ? ["kept"] : [];
    const tones = c.leaves ? ["", ...held, "", "", "", ...(c.fail ? ["bad"] : []), ...(c.gap ? ["warn"] : [])] : counts.map(() => "");
    const dots = c.leaves ? ["dim", ...heldDot, "ready", "wrote", "pass", ...(c.fail ? ["fail"] : []), ...(c.gap ? ["gap"] : [])] : ["cloud", "small"].slice(0, counts.length);
    // What each count counts, for the page that lights those capabilities in the sky ("": nothing to pick out).
    // (The first one, where the selection left capabilities out, shows those: "out".)
    const keys = c.leaves ? [c.all > c.leaves ? "out" : "", ...heldKey, "ready", "wrote", "pass", ...(c.fail ? ["fail"] : []), ...(c.gap ? ["gap"] : [])] : counts.map(() => "");
    return {keys, stage: T("Stage {n} / {of} · {title}", {n: whole(stage.n) || 1, of: whole(stage.of) || 6, title: stageTitle(view, whole(stage.n) || 1, stage.id, m, catalog)}),
      percent: whole(progress.percent) + "%", counts, tones, dots};
  }

  /* What the run does now, in the run page's own sentence (run-flow.js `sentence`, which writes the head of its
     "now" bar), or "": this page words nothing of its own here, so the two pages never say two things of one moment. */
  function nowText(view, given, catalog) {
    const m = modules(given), v = record(view), flow = record(v.flow);
    if (!m.flow || typeof m.flow.sentence !== "function") return "";
    /* A pair's main job that waits for its draft job: the step it is on is the import, which takes nothing
       until the draft job is ready. What the run does then is what the draft job does, and the run page says
       that in the line under its own (run-flow.js `draftSentence`): that line is the one said here. */
    const step = record(list(flow.steps)[record(flow.focus).step]);
    if (step.tool === "import_draft" && step.state === "active" && typeof m.flow.draftSentence === "function") {
      const draft = record(attempt(() => m.flow.draftSentence(v, catalog), null));
      if (draft.state === "active" && words(draft.text)) return words(draft.text);
    }
    return words(record(attempt(() => m.flow.sentence(v, flow, catalog, m.dashboard.pauseText, undefined, undefined, m.dashboard.endedText), null)).text);
  }

  /* Since when what nowText says has been so (the run page's `since` of the same sentence), as a time in ms, or null. */
  function nowSince(view, given, catalog) {
    const m = modules(given), v = record(view), flow = record(v.flow);
    if (!m.flow || typeof m.flow.sentence !== "function") return null;
    const step = record(list(flow.steps)[record(flow.focus).step]);
    let since = null;
    if (step.tool === "import_draft" && step.state === "active" && typeof m.flow.draftSentence === "function") {
      const draft = record(attempt(() => m.flow.draftSentence(v, catalog), null));
      if (draft.state === "active" && words(draft.text)) since = draft.since;
    }
    if (since == null) since = record(attempt(() => m.flow.sentence(v, flow, catalog, m.dashboard.pauseText, undefined, undefined, m.dashboard.endedText), null)).since;
    const at = typeof since === "string" ? Date.parse(since) : NaN;
    return Number.isFinite(at) ? at : null;
  }

  /* The one line a scene says over the sky, or null: {text, tone, link: {href, text}}. */
  function sceneLine(scene, view, plan, progress, given, catalog) {
    const m = modules(given), v = record(view), stage = record(progress.stage);
    const c = Object.fromEntries(["leaves", "kept", "ready", "wrote", "pass", "fail", "gap"].map(key => [key, whole(record(progress.counts)[key])]));
    const where = {n: whole(stage.n) || 1, title: stageTitle(view, whole(stage.n) || 1, stage.id, m, catalog)};
    if (scene.name === "done") {
      const status = record(v.job).status, report = record(record(v.progress).report).route === "/report/" ? {href: "/report/", text: T("Open the report")} : null;
      if (scene.outcome === "ok") return {tone: "ok", link: report,
        text: c.leaves > c.kept && c.pass === c.leaves - c.kept ? T("Delivered. Every rewritten capability is verified.") : T("Delivered.")};
      if (scene.outcome === "gaps") {
        /* What the gaps are, from the run's own records: the capabilities the function graph marks as not
           verified or failing, and the run page's own sentence for the delivery (run-dashboard.js endNote: the
           criteria that were not shown to hold, the gaps the delivery recorded, or that nothing failed and a
           check was not configured). A count of zero is never given as the reason; a delivery whose records
           name nothing this page can read sends its reader to the detailed page. */
        const note = attempt(() => m.dashboard.endNote(v), null);
        /* The run page names the criteria that were not shown to hold. Of the one about the original tests a
           conversion left out of acceptance, the delivery's record counts them (result.original_checks.summary):
           the numbers are said beside its name, which by itself reads as if those tests had been verified. */
        const left = record(record(record(record(v.job).result).original_checks).summary), label = attempt(() => m.dashboard.T("Left-out original tests verified"), "");
        const said = note && words(note.text) ? note.text : "";
        const counted = said && label && whole(left.unverified) > 0 && whole(left.tests) > 0 && said.includes(label)
          ? said.replace(label, label + T(" ({n} of {of} verified by nothing)", {n: whole(left.unverified), of: whole(left.tests)})) : said;
        const parts = [c.gap ? T("{gap} of {leaves} capabilities cannot be fully verified.", c) : "",
          c.fail ? T("{fail} of {leaves} capabilities fail their tests.", c) : "", counted].filter(Boolean);
        return {tone: "warn", link: report, text: [T("Delivered with gaps."), ...(parts.length ? parts : [T("The detailed page says which.")])].join(" ")};
      }
      if (status === "delivered_with_failures") return {tone: "bad", link: report,
        text: T("Delivered with failures: {fail} of {leaves} capabilities fail their tests.", c)};
      return {tone: "bad", link: null, text: scene.outcome === "stopped" ? T("The run was cancelled in stage {n}: {title}.", where)
        : T("The run failed in stage {n}: {title}.", where)};
    }
    if (scene.outcome === "failed") return {tone: "bad", link: null, text: T("The run stopped before a job started. The detailed page says why.")};
    if (scene.name === "mapping") {
      const known = list(m.dashboard.DISCOVER_STEPS), steps = list(record(record(v.stages).discover).steps).filter(step => step && typeof step === "object");
      // (Where two steps run, one of them again: the one furthest on is where the discovery is.)
      const at = Math.max(-1, ...steps.filter(step => step.status === "active").map(step => known.findIndex(item => item.id === step.id)));
      // No step of the discovery runs (it is done and the review has not opened, or the host agent is away): the
      // run page's sentence says what the run waits for.
      /* The discovery's steps, each with how far it is (done, skipped, active, failed, pending: the records list a
         step once it began), for the row of marks under the line. Only while the discovery is at work. */
      const far = id => { const found = steps.find(step => step.id === id), status = found ? words(found.status) : "";
        return ["done", "skipped", "active", "failed"].includes(status) ? status : "pending"; };
      const marks = at < 0 ? null : known.map(step => ({label: m.dashboard.T(step.label), status: far(step.id)}));
      return {tone: "", link: null, steps: marks, text: at < 0 ? (whole(stage.n) > 1 && nowText(view, given, catalog)) || T("Mapping the repository")
        : T("Mapping the repository · step {n} of {of}: {step}", {n: at + 1, of: known.length, step: m.dashboard.T(known[at].label)})};
    }
    /* A job at work: what it does now. A job that waits for its owner says so in the notice instead. */
    if (scene.name === "kept" && !scene.attention) { const text = nowText(view, given, catalog); return text ? {tone: "", link: null, text} : null; }
    // The cloud's counts are the bar's; the line says only what a reader would otherwise wait for.
    if (scene.name === "cloud" && scene.unattended) return {tone: "", link: null, text: T("The host agent submits the scope: nobody is asked.")};
    return null;
  }

  /* What the page says when the run waits for its owner and this page cannot take the answer: one sentence
     (the detailed page has the rest), or null. `here`: the selection is offered on this page. */
  function noticeText(scene, plan, here) {
    if (!scene.attention || here) return null;
    const what = record(scene.waits).what;
    if (what === "submit") return record(plan).truncated === true
      ? T("This plan is shown in part here, so the scope cannot be chosen on this page. Choose it on the detailed page.")
      : T("The run waits for your choice of scope. Choose it on the detailed page.");
    if (what === "awaiting_clarification") return T("The controller has a question for you. Answer it on the detailed page.");
    if (what === "awaiting_authorization") return T("The controller asks you to authorize a change. The detailed page says which.");
    return T("The run is paused and waits for you. The detailed page says why and how to go on.");
  }

  /* How long the selection's opening shows the map before it is laid flat, in ms: long enough for the cloud to
     come in and turn a little, short enough not to keep an owner waiting. */
  const OPENING_MS = 3600;
  const firstSentence = (text, most) => {
    const line = String(text || "").split(/\n/)[0].trim(), cut = line.search(/[.。!?！？](\s|$)/);
    const said = cut >= 0 && cut < most ? line.slice(0, cut + 1) : line;
    return said.length > most ? said.slice(0, most - 1).trimEnd() + "…" : said;
  };

  /* Why a tick box takes no click, in words: what chooser.why found, or "" for a capability that can be left out. */
  function lockWords(why) {
    if (!why) return "";
    if (why.kind === "foundation") return T("Foundation: it is selected in every scope.");
    if (why.kind === "core") return T("Required by the core workflow.");
    if (why.kind === "pinned") return T("Pinned as selected, with what it needs.");
    if (why.kind === "needed") return T("Needed by selected capabilities: {names}. Untick those first.",
      {names: [...why.users.slice(0, 4), why.users.length > 4 ? T("+{n} more", {n: why.users.length - 4}) : ""].filter(Boolean).join(", ")});
    return T("Everything under it is required, or needed by a selected capability.");
  }

  /* The hover card of one capability: its name, one line of its description, its state in words, its tests,
     its files and size, what it depends on, and who works on it now. `at`: {scene, caps: id -> the plan's
     capability, nodes: id -> the graph's node, states, choice: the selection in the making or null}. */
  function cardOf(id, at, given) {
    const m = modules(given), cap = record(at.caps && at.caps.get(id)), node = record(at.nodes && at.nodes.get(id));
    const entry = at.states && typeof at.states.get === "function" ? at.states.get(id) || null : null;
    const name = other => words(record(at.caps && at.caps.get(other)).label) || words(record(at.nodes && at.nodes.get(other)).label) || String(other);
    const out = {id, title: words(cap.label) || words(node.label) || String(id), description: firstSentence(words(cap.description) || words(node.description), 160),
      state: "", tone: "", rows: [], now: "", lock: ""};
    // Why code is kept as the original's, in a few words: the manifest's reason (a job's graph, or the plan's own).
    const why = reason => Object.hasOwn(KEPT_WHY, reason) ? T(KEPT_WHY[reason]) : reason ? T("Nothing here can verify it") : "";
    const held = record(node.kept).state ? record(node.kept) : record(cap.kept);
    if (at.scene === "select" && at.choice) {
      const summary = at.choice.summary(id), keeps = typeof at.choice.keeps === "function" ? at.choice.keeps(id) : {};
      const some = summary.checked || summary.indeterminate;
      // In the words of the states a job gives a capability: one that is selected is to be rewritten, one that is not
      // is dropped, and one whose code stays the original's is kept. A group says how many of it are selected.
      const keptAll = some && (keeps.on || Boolean(keeps.fixed));
      out.state = summary.total > 1 ? T("Selected {n} of {of}", {n: summary.kept, of: summary.total}) + (keptAll ? " · " + T(STATE_WORDS.kept) : "")
        : !summary.checked ? T(STATE_WORDS.out) : keptAll ? T(STATE_WORDS.kept) : T(STATE_WORDS.dim);
      out.tone = keptAll ? "kept" : some ? "picked" : "out";
      if (some && !keptAll && keeps.some) out.state += " · " + T("Kept in part");
      if (some && keeps.fixed) out.rows.push([T("Why"), keeps.fixed === "kept" ? T("Kept by the run's settings: it cannot be changed here.") : why(keeps.fixed)]);
      else if (some && keeps.on) out.rows.push([T("Why"), T(KEPT_WHY.owner_choice)]);
      out.lock = lockWords(at.choice.why(id));
    } else if (!entry) {
      out.state = at.scene === "kept" || at.scene === "done" ? T(STATE_WORDS.dim) : T("Mapped, not chosen yet");
    } else {
      out.state = T(STATE_WORDS[entry.state] || STATE_WORDS.dim) + (entry.gap ? " · " + T("cannot be fully verified") : "");
      out.tone = entry.state === "kept" ? "kept" : entry.gap && entry.state !== "fail" ? "gap" : entry.state;
      if (entry.kept) out.rows.push([T("Why"), why(entry.reason || held.reason)]);
      else if (entry.state !== "out" && entry.leaf && held.state === "part") out.rows.push([T("Kept in part"), why(held.reason)]);
      const tests = record(entry.tests);
      if (entry.state !== "out" && tests.total) out.rows.push([T("Tests"), T("{passed} / {total} passing", {passed: whole(tests.passed), total: tests.total})]);
      // A leaf the job's records exempt from a leaf test has none to wait for, and says so.
      else if (entry.state !== "out" && entry.leaf && !entry.unlisted) out.rows.push([T("Tests"), node.leaf_test === "exempted" ? T("exempted from a leaf test") : T("none yet")]);
      const look = m.progress.liveLook(entry.live);
      if (look && words(look.words)) out.now = look.words;
    }
    /* A group has little code of its own: its card counts what stands under it, every capability once (how many,
       and once a job exists how far they are; their files, tokens and interface names added up). */
    const source = at.caps && at.caps.size ? at.caps : at.nodes, kids = new Map();
    if (source && typeof source.values === "function") for (const item of source.values()) {
      const parent = record(item).parent;
      if (parent != null && parent !== record(item).id) { if (!kids.has(parent)) kids.set(parent, []); kids.get(parent).push(item); }
    }
    const below = [], seen = new Set([id]);
    for (const stack = [...(kids.get(id) || [])]; stack.length;) {
      const item = stack.pop();
      if (seen.has(item.id)) continue;
      seen.add(item.id); below.push(item); stack.push(...(kids.get(item.id) || []));
    }
    const group = below.length > 0, all = group ? [source.get(id) || cap, ...below] : [];
    if (group) {
      const leaves = below.filter(item => !(kids.get(item.id) || []).length);
      const entries = at.states && typeof at.states.get === "function" && at.scene !== "select" ? leaves.map(item => at.states.get(item.id)).filter(item => item && item.state !== "out") : null;
      if (entries && entries.length && entries.some(item => item.leaf)) {
        const n = state => entries.filter(item => item.state === state).length, gaps = entries.filter(item => item.gap).length;
        const parts = [n("pass") ? T("{n} verified", {n: n("pass")}) : "", n("fail") ? T("{n} failed", {n: n("fail")}) : "", n("wrote") ? T("{n} rewritten", {n: n("wrote")}) : "",
          n("ready") ? T("{n} frozen", {n: n("ready")}) : "", n("dim") ? T("{n} to rewrite", {n: n("dim")}) : "", gaps ? T("{n} cannot be verified", {n: gaps}) : ""].filter(Boolean);
        out.rows.unshift([T("Holds"), T("{n} capabilities: {parts}", {n: entries.length, parts: parts.join(T(", "))})]);
      } else out.rows.unshift([T("Holds"), T("{n} capabilities", {n: leaves.length})]);
    }
    const filesOf = item => typeof record(item).files === "number" ? whole(item.files) : list(record(item).files).length;
    const files = group ? all.reduce((sum, item) => sum + filesOf(item), 0) : typeof cap.files === "number" ? whole(cap.files) : list(node.files).length;
    const measured = group ? all.some(item => typeof record(item).tokens === "number") : typeof cap.tokens === "number";
    const tokens = group ? all.reduce((sum, item) => sum + (typeof record(item).tokens === "number" ? whole(item.tokens) : 0), 0) : cap.tokens;
    const code = [files === 1 ? T("1 file") : files ? T("{n} files", {n: count(files)}) : "", measured ? T("{n} tokens", {n: count(tokens)}) : ""].filter(Boolean);
    if (code.length) out.rows.push([group ? T("Code, with all under it") : T("Code"), code.join(" · ")]);
    const stars = group ? all.reduce((sum, item) => sum + (whole(record(item).interface_total) || list(record(item).interface).length), 0)
      : whole(cap.interface_total) || list(cap.interface).length;
    if (stars) out.rows.push([T("Interface"), declared(stars)]);
    const needs = list(Array.isArray(cap.depends_on) ? cap.depends_on : node.depends_on).filter(other => typeof other === "string");
    if (needs.length) out.rows.push([T("Depends on"), [...needs.slice(0, 3).map(name), needs.length > 3 ? T("+{n} more", {n: needs.length - 3}) : ""].filter(Boolean).join(", ")]);
    return out;
  }

  /* The capabilities a job keeps, before its function graph can be read: all of the plan but what the submitted
     selection leaves out, with what that takes along (planner's removeClosure). */
  function plannedStates(plan, given) {
    const m = modules(given), out = new Map();
    const gone = attempt(() => m.planner.graph(plannerPlan(plan)).removeClosure(list(record(plan).excluded)), new Set());
    for (const item of list(record(plan).capabilities)) if (item && item.id != null) {
      const kept = !gone.has(item.id) && record(item.kept).state === "whole";
      out.set(item.id, {state: gone.has(item.id) ? "out" : kept ? "kept" : "dim", gap: false, live: null, tests: {total: 0, passed: 0},
        ...(kept ? {kept: true, reason: words(item.kept.reason) || null} : {})});
    }
    return out;
  }

  /* ---- The page ---- */

  function start(win, options) {
    const opt = options || {}, m = modules(opt.modules), doc = win.document, P = m.progress, D = m.dashboard;
    const $ = id => doc.getElementById(id);
    if (!$("sky")) return null;
    function h(tag, cls, ...children) {
      const node = doc.createElement(tag);
      if (cls) node.className = cls;
      for (const child of children) if (child !== null && child !== undefined && child !== false)
        node.append(typeof child === "string" ? doc.createTextNode(child) : child);
      return node;
    }
    // An element's content, without what is not there (the DOM would write null as a word).
    const fillWith = (node, ...children) => node.replaceChildren(...children.filter(child => child !== null && child !== undefined && child !== false)
      .map(child => typeof child === "string" ? doc.createTextNode(child) : child));
    const params = attempt(() => new URLSearchParams(record(win.location).search || ""), new URLSearchParams(""));
    const frozen = params.has("freeze") && isFinite(Number(params.get("freeze"))) ? Number(params.get("freeze")) : null;
    // Whether the sky moves on this page: not where it is drawn still (?freeze), in a window that cannot animate, or for a reader who asked for less motion.
    const moves = frozen === null && typeof win.requestAnimationFrame === "function"
      && !attempt(() => win.matchMedia("(prefers-reduced-motion: reduce)").matches === true, false);
    function speak(lang) {
      setLocale(lang);
      D.setLocale(lang);
      if (m.flow && typeof m.flow.setLocale === "function") m.flow.setLocale(lang);
      $("detail-link").textContent = T("Detailed progress");
      $("list-toggle").textContent = T("Capability list");
      $("select").setAttribute("aria-label", T("Choose the scope"));
      $("list").setAttribute("aria-label", T("Capabilities"));
      $("bar").setAttribute("aria-label", T("Progress of the run"));
      $("find").placeholder = T("Find a capability");
      $("find").setAttribute("aria-label", T("Find a capability"));
      $("whole").textContent = T("Whole tree");
      $("static").textContent = T("Static");
      doc.title = D.T("nanolize run");
    }
    speak(doc.documentElement.lang);

    /* The bar: its fill and one tick where each stage ends (the stages' shares, added up). Under it each stage's
       name stands below its own part of the bar, so the bar says what it measures; the page fills the names in
       with every picture (the stage the run is in is the bright one). */
    const fill = h("i", "ov-fill");
    $("bar").replaceChildren(fill);
    let sum = 0;
    for (const id of P.STAGE_IDS.slice(0, -1)) {
      sum += P.WEIGHTS[id];
      const tick = h("i", "ov-tick");
      tick.style.left = sum + "%";
      $("bar").append(tick);
    }
    const stageNames = P.STAGE_IDS.map(id => { const name = h("span", "ov-stage-name"); name.style.width = P.WEIGHTS[id] + "%"; return name; });
    $("stages").replaceChildren(...stageNames);

    /* The sky. A page whose canvas cannot be drawn on shows the list of capabilities instead. */
    const still = {set() { return still; }, frame() { return still; }, play() { return still; }, on() { return still; }, places: () => ({}),
      state: () => ({morph: 0, height: 0}), focus() { return still; }, scroll: () => 0, celebrate: () => false, destroy() {}};
    const canvas = $("sky");
    const usable = attempt(() => typeof canvas.getContext === "function" && Boolean(canvas.getContext("2d")), false);
    const sky = usable && m.sky ? attempt(() => m.sky.mount(canvas, {auto: frozen === null}), still) : still;
    let listOpen = params.get("list") === "1" || sky === still;
    // What follows a Submit is written by execution.js when it has something to say: the selection's controls and
    // that panel grow or shrink with it, and the tree and the card are placed again.
    const watched = typeof win.ResizeObserver === "function" ? attempt(() => new win.ResizeObserver(() => { if (view && shown === "select") draw(); }), null) : null;
    if (watched) attempt(() => watched.observe($("select")), null);

    let view = null, plan = null, graph = null, catalog = null, version = null, last = null, force = false;
    let timer = 0, generation = 0, stopped = false, failures = 0, service = "";
    let trees = {plan: null, graph: null, from: null, tree: null, caps: new Map(), nodes: new Map()};
    let shown = "", skyKey = "", states = null, choice = null, choiceOf = null, controller = null, said = "";
    let celebrated = null, cardId = null, listKey = "", tabKind = null;
    let opening = 0, openingTimer = 0;   // the selection's opening: 0 not begun, 1 the map is shown, 2 over
    let query = "", hits = [], hitAt = -1, ghostly = false;   // the search: what is looked for, the capabilities found, the one gone to; whether the left-out are shown
    let countsKey = "", pointed = null, stuck = null, litKey = "";   // the legend: the count under the pointer, the one clicked, what the sky is told
    /* A run's tree laid flat ("2D" at the sky's corner): whether its reader asked for it (also ?flat=1), whether the
       page shows it now, the tree its rows were made for, and what the legend picks out among them. */
    let flatWanted = params.get("flat") === "1", flatOn = false, flatOf = null, picked = null;
    const flatShown = () => shown === "select" || flatOn;
    // The page's clock: a replay answers for the moment it shows (as on the run page).
    const clock = () => typeof win.NANOLIZE_CLOCK === "function" ? win.NANOLIZE_CLOCK() : Date.now();
    const rows = new Map();

    /* The tree the sky draws: the plan's capabilities (they carry the names of their interfaces, which are the
       small stars), or the function graph's nodes for a run whose plan cannot be read. Made once for each answer. */
    function treeNow() {
      const usePlan = record(plan).available === true && list(plan.capabilities).length > 0, source = usePlan ? plan : graph;
      if (trees.from !== source || !trees.tree) {
        trees = {...trees, from: source, tree: m.sky ? m.sky.tree(source) : {root: null, nodes: [], byId: {}},
          caps: new Map(list(record(plan).capabilities).filter(item => item && item.id != null).map(item => [item.id, item]))};
      }
      trees.nodes = P.index(graph).nodes;
      return trees.tree;
    }

    /* Where the page's parts are, in CSS px. The canvas lies under the whole page, bars included; what the sky
       tells of places is counted from the canvas's corner, and what the page writes over it stands in the stage
       between the bars. `dx`, `dy`: the stage's corner seen from the canvas's; `top`, `bottom`: how much of the
       canvas lies under the bar above the stage and under the one below it; `wide`, `tall`: the stage. */
    const boxOf = node => attempt(() => node.getBoundingClientRect(), null) || {left: 0, top: 0, width: 0, height: 0};
    function geometry() {
      const sky0 = boxOf(canvas), stage = boxOf($("stage"));
      return {dx: Math.round(stage.left - sky0.left) || 0, dy: Math.round(stage.top - sky0.top) || 0, top: Math.max(0, Math.round(stage.top - sky0.top) || 0),
        bottom: Math.max(0, Math.round(sky0.top + sky0.height - stage.top - stage.height) || 0),
        wide: Math.round(stage.width) || whole($("stage").clientWidth) || 1200, tall: Math.round(stage.height) || whole($("stage").clientHeight) || 700};
    }
    const clamp = (value, low, high) => Math.max(low, Math.min(high, value));

    /* ---- The hover card ---- */
    let laid = new Map();        // the flat tree's rows as they are laid out now: id -> its box, from the canvas's corner
    /* The side of the selection scene. On a stage at least `least` wide the flat tree keeps a column free at its
       right (the scene's pad), and what speaks of the tree stands there, never over it: what follows a Submit
       (execution.js's panel) and under it the card of the capability in hand. */
    const SIDE = {least: 900, width: 300, edge: 28};
    const gateShown = panel => /\bgate\b/.test(words(record(panel).className));
    /* Where the card stands (the stage's own px). It never lies over what it speaks of, nor over what its reader
       is likely to turn to next. In space: beside the star, clear of its ring, on the side with more room. In the
       flat tree: in the column the tree keeps free at its side, the same place for every row. On a stage too
       narrow for that column, and in space on a phone: a sheet across the half of the stage the capability is
       not in (the foot for one in the upper half, the head for one in the lower half), so the rows after a row
       that was ticked stay free. */
    function cardPlace(id, x, y, w, t) {
      const g = geometry(), select = flatShown(), row = select ? laid.get(id) || null : null, head = shown === "select" ? whole($("select").offsetHeight) : 0;
      // (In space the card stands clear of the line at the foot of the sky, and of a delivery's facts over it: what
      // the run does now, and what it came to, stay readable.)
      const foot = shown === "select" ? 0 : (!$("line").hidden ? whole($("line").offsetHeight) + 28 : 0) + (!$("facts").hidden ? whole($("facts").offsetHeight) + 16 : 0);
      const top0 = head + 8, low = Math.max(top0, g.tall - t - 8 - foot);
      if (select && g.wide >= SIDE.least) {
        const panel = choice ? record(choice.head).panel : null, aid = choice ? record(choice.head).helper : null;
        const over = (panel && !panel.hidden && !gateShown(panel) ? whole(panel.offsetHeight) + 10 : 0) + (aid && !aid.hidden ? whole(aid.offsetHeight) + 10 : 0);
        return {docked: true, sheet: false, left: g.wide - SIDE.edge - SIDE.width, top: top0 + over};
      }
      if (select || g.wide < 640) {
        const middle = (row ? row.y + row.h / 2 : y) - g.dy;
        return {docked: false, sheet: true, left: 8, top: middle > (top0 + g.tall) / 2 ? top0 : low};
      }
      const clear = (attempt(() => sky.places()[id].r, 0) || 6) + 23, sx = x - g.dx, sy = y - g.dy;
      const left = sx > g.wide / 2 ? sx - clear - w : sx + clear;
      return {docked: false, sheet: false, left: Math.round(clamp(left, 8, Math.max(8, g.wide - w - 8))), top: Math.round(clamp(sy - 20, 8, Math.max(8, g.tall - t - 8 - foot)))};
    }
    /* Shows the card of a capability, or of none: the card then goes, but for the column at the side of the flat
       tree, which is never empty: it says what it is for. */
    function showCard(id, x, y) {
      const card = $("card"), known = id != null && trees.tree && trees.tree.byId[id] && !trees.tree.byId[id].synthetic;
      const told = known ? attempt(() => cardOf(id, {scene: shown, caps: trees.caps, nodes: trees.nodes, states, choice: shown === "select" ? choice : null}, m), null) : null;
      const idle = !told && flatShown() && geometry().wide >= SIDE.least;
      cardId = told ? id : null;
      card.classList.toggle("idle", idle);
      if (!told && !idle) { card.hidden = true; card.classList.toggle("docked", false); return; }
      if (told) {
        const facts = h("dl", "ov-card-rows");
        for (const [label, value] of told.rows) facts.append(h("dt", "", label), h("dd", "", value));
        fillWith(card, h("b", "ov-card-title", told.title), told.description ? h("p", "ov-card-text", told.description) : null,
          h("p", "ov-card-state t-" + (told.tone || "none"), h("i", "ov-dot"), told.state), told.rows.length ? facts : null,
          told.now ? h("p", "ov-card-now", h("span", "", T("Now")), told.now) : null, told.lock ? h("p", "ov-card-lock", h("i", "ov-lock"), told.lock) : null);
      } else fillWith(card, h("p", "ov-card-hint", shown === "select" ? T("Point at a capability to read about it here: what it is, how large it is, whether it is selected, and why a tick box takes no click.")
        : T("Point at a capability to read about it here: what it is, how far it is, its tests, and who works on it now.")));
      card.hidden = false;
      const at = cardPlace(id, x, y, whole(card.offsetWidth) || 300, whole(card.offsetHeight) || 180);
      card.classList.toggle("sheet", at.sheet);
      card.classList.toggle("docked", at.docked);
      card.style.left = at.left + "px";
      card.style.top = at.top + "px";
      // In its column the card ends where the stage ends, whatever stands over it.
      card.style.maxHeight = at.docked ? Math.max(60, geometry().tall - at.top - 8 - (shown === "select" ? 0 : whole($("facts").hidden ? 0 : $("facts").offsetHeight + 16))) + "px" : "";
    }
    sky.on("hover", told => showCard(told && told.id, record(told).x || 0, record(told).y || 0));
    doc.addEventListener("keydown", event => { if (event.key === "Escape") { sky.focus(null); showCard(null); if (typeof sky.frameOn === "function") sky.frameOn(null); if (stuck) { stuck = null; light(); } } });

    /* ---- The selection scene: the flat tree's rows, written over the canvas from the layout's row boxes ---- */
    /* The groups shut in the flat tree. Until the owner opens or shuts one the layout folds what it must for the
       tree to fit the stage (`folds` is then what it chose, as the sky tells it); from the first click on, the
       set is the owner's and is obeyed as it stands. What the owner opened is kept for the plan it was opened
       in, so a scene that comes back shows the tree as it was left. */
    let folds = null, touched = false, orderKey = "", captionKey = "", ordered = [];
    const opened = new Map();
    const digestOf = () => words(record(plan).manifest_sha256) || "plan";
    /* The folds are also kept in the browser, by the plan's digest, as the run page keeps a viewer's choices
       (localStorage): a reload shows the tree as its owner left it. The last few plans are kept, the oldest
       dropped. A browser that refuses storage, or holds something else under the key, changes nothing: the
       folds then last as long as the page. */
    const FOLDS_KEY = "nanolize.overview.folds", FOLDS_PLANS = 8;
    const shelf = () => attempt(() => win.localStorage || null, null);
    const shelved = () => attempt(() => { const held = JSON.parse(shelf().getItem(FOLDS_KEY)); return record(held); }, {});
    function recall(digest, tree) {
      const had = shelved()[digest];
      if (!Array.isArray(had)) return null;
      // Only what is a group of this tree: an id the plan no longer has, or one that became a leaf, is nothing to shut.
      return new Set(had.filter(id => typeof id === "string" && tree.byId[id] && !tree.byId[id].leaf));
    }
    function remember(digest, shut) {
      attempt(() => {
        const held = shelved();
        delete held[digest];
        held[digest] = [...shut];
        const keys = Object.keys(held);
        for (const key of keys.slice(0, Math.max(0, keys.length - FOLDS_PLANS))) delete held[key];
        shelf().setItem(FOLDS_KEY, JSON.stringify(held));
      }, null);
    }
    function fold(id, shut) {
      if (!folds) folds = new Set(list(sky.state().collapsed));
      const now = folds.has(id), want = shut === undefined ? !now : Boolean(shut);
      if (want === now) return false;
      if (want) folds.add(id); else folds.delete(id);
      touched = true;
      opened.set(digestOf(), new Set(folds));
      remember(digestOf(), folds);
      skyKey = "";
      draw();
      return true;
    }
    const setVar = (node, name, value) => { if (typeof node.style.setProperty === "function") node.style.setProperty(name, value); else node.style[name] = value; };
    // The element of a row that takes the keyboard: its tick box, or the row itself where the box takes no click.
    const focusOf = row => row.box && !row.box.disabled ? row.box : row.el;
    function place() {
      const layer = $("rows"), holder = $("tree"), more = $("more");
      if (!flatShown()) { more.hidden = true; return; }
      const flat = typeof sky.flat === "function" ? sky.flat() : null, g = geometry(), head = shown === "select" ? whole($("select").offsetHeight) : FLAT_HEAD - 14;
      holder.classList.toggle("on", Boolean(flat) && (sky.state().morph ?? 1) > .98);
      holder.style.top = head + "px";
      laid = new Map(flat ? flat.rows.map(row => [row.id, row]) : []);
      if (!flat) { more.hidden = true; return; }
      // A row's anatomy is the layout's: its height, the slot of the fold mark, the tick box, the size of the names.
      setVar(holder, "--row", flat.row + "px"); setVar(holder, "--lead", flat.lead + "px"); setVar(holder, "--box", flat.box + "px"); setVar(holder, "--type", flat.type + "px");
      holder.classList.toggle("touch", flat.row >= 40);
      const dx = g.dx, dy = g.dy + head, low = g.dy + g.tall;
      let below = 0;
      for (const [id, row] of rows) {
        const at = laid.get(id);
        row.el.hidden = !at;
        if (!at) continue;
        row.el.style.transform = "translate(" + Math.round(at.x - dx) + "px," + Math.round(at.y - dy) + "px)";
        row.el.style.width = Math.round(at.w) + "px";
        row.el.classList.toggle("shut", at.folded === true);
        if (row.count) { row.count.textContent = count(at.count); row.count.title = at.folded && at.hidden ? T("Show what is under {name}", {name: row.name}) : ""; }
        if (at.y + at.h / 2 > low) below += 1;
      }
      // The rows stand in the document in the order they are read, so the keyboard walks the tree as the eye does.
      const key = flat.rows.map(row => row.id).join("\n");
      if (key !== orderKey) {
        orderKey = key;
        const active = attempt(() => doc.activeElement, null), placed = new Set(flat.rows.map(row => row.id));
        ordered = flat.rows.map(row => row.id).filter(id => rows.has(id));
        layer.replaceChildren(...ordered.map(id => rows.get(id).el), ...[...rows].filter(([id]) => !placed.has(id)).map(([, row]) => row.el));
        if (active && typeof active.focus === "function" && attempt(() => layer.contains(active), false)) attempt(() => active.focus({preventScroll: true}), null);
        if (shown === "select") syncRows(); else syncFlat();
      }
      /* What is written and takes no tick: the caption of a group that runs on into the next column, and the
         project's name where the plan has several roots (the sky hangs them from one made-up root, which is no
         capability: its row is a name and nothing to click). */
      const top = record(trees.tree && trees.tree.byId[trees.tree.root]), project = top.synthetic ? laid.get(top.id) : null;
      const captions = flat.continued.map(item => [item.of, Math.round(item.x - dx), Math.round(item.y - dy), Math.round(item.w), ""]);
      if (project) captions.push([top.id, Math.round(project.x - dx), Math.round(project.y - dy), Math.round(project.w), "project"]);
      if (JSON.stringify(captions) !== captionKey) {
        captionKey = JSON.stringify(captions);
        $("captions").replaceChildren(...captions.map(([of, x, y, w, kind]) => {
          const name = words(record(trees.tree && trees.tree.byId[of]).label) || String(of);
          const line = h("p", "ov-caption" + (kind ? " " + kind : ""), kind ? name : T("{name}, continued", {name}));
          line.style.transform = "translate(" + x + "px," + y + "px)"; line.style.width = w + "px";
          return line;
        }));
      }
      // What goes on under the bar at the foot is said: how many more rows there are below.
      more.hidden = below === 0;
      if (below) more.textContent = T("{n} more below", {n: count(below)});
    }
    sky.on("move", place);
    function syncRows() {
      if (!choice) return;
      for (const [id, row] of rows) {
        const summary = choice.summary(id);
        row.box.checked = summary.checked; row.box.indeterminate = summary.indeterminate; row.box.disabled = summary.locked;
        row.el.classList.toggle("locked", summary.locked);
        // The lock is the selection page's: a box that takes no click there takes none here, and says why.
        const why = summary.locked ? lockWords(choice.why(id)) : "";
        row.box.title = why; row.lock.title = why;
        // A row whose box takes no click is still reached with the keyboard, to be opened and to say why.
        if (summary.locked) row.el.setAttribute("tabindex", "0"); else if (typeof row.el.removeAttribute === "function") row.el.removeAttribute("tabindex");
        row.el.classList.toggle("out", !summary.checked && !summary.indeterminate);
        /* Kept as the original's: the mark at the row's end. It is there for what is kept in the selection and can
           be kept as the original's or is so already; pressed where all of it is (the owner's tick, or the run's
           settings, which no click here changes), half where a part of what stands under the row is. */
        const keeps = choice.keeps(id), on = summary.checked || summary.indeterminate;
        const held = on && (keeps.on || Boolean(keeps.fixed));
        row.keep.hidden = !on || !(keeps.can || keeps.fixed);
        row.keep.disabled = !keeps.can;
        row.keep.setAttribute("aria-pressed", held ? "true" : on && keeps.some ? "mixed" : "false");
        row.keep.title = !keeps.can && keeps.fixed ? T("Kept by the run's settings: it cannot be changed here.")
          : keeps.on ? T("Rewrite “{name}” again", {name: row.name}) : T("Keep “{name}”: its code stays as it is, nobody rewrites it", {name: row.name});
        row.keep.setAttribute("aria-label", row.keep.title);
        row.el.classList.toggle("kept", held);
        row.el.classList.toggle("kept-part", on && !held && keeps.some);
        if (row.fold) {
          const at = laid.get(id), shut = at ? at.folded === true : Boolean(folds && folds.has(id));
          row.fold.setAttribute("aria-expanded", String(!shut));
          row.fold.setAttribute("aria-label", shut ? T("Show what is under {name}", {name: row.name}) : T("Hide what is under {name}", {name: row.name}));
          row.el.classList.toggle("shut", shut);
        }
      }
      const kept = choice.kept(), tokens = choice.tokens(), label = choice.label();
      const head = record(choice.head);
      head.core.setAttribute("aria-pressed", String(label === "core"));
      head.all.setAttribute("aria-pressed", String(kept.size === choice.total));
      // How much is kept, in parts that stay whole where a narrow page wraps the line.
      const parts = [T("Selected {n} of {of}", {n: kept.size, of: choice.total}),
        tokens && tokens.all ? T("their own code {kept} of {all} tokens", {kept: count(tokens.kept), all: count(tokens.all)}) : "",
        label === "core" ? T("Core features") : label === "all" ? T("All features") : T("Custom selection")].filter(Boolean);
      fillWith(head.count, ...parts.flatMap((part, at) => [at ? " " : null, h("span", "", part + (at < parts.length - 1 ? " ·" : ""))]));
      /* How much of the code the selection keeps, where the plan measures it: the number an owner chooses by, as a
         share and a bar that move with every tick. */
      const share = tokens && tokens.all ? Math.round(100 * tokens.kept / tokens.all) : null;
      // (Of that, how much stays as the original's: the end of the bar in the color of what is kept so.)
      const heldTokens = tokens && tokens.all ? choice.heldTokens() : null, heldShare = heldTokens ? Math.max(1, Math.round(100 * heldTokens / tokens.all)) : 0;
      head.meter.hidden = share === null;
      if (share !== null) {
        const width = Math.max(0, Math.min(100, share));
        head.meter.children[0].children[0].style.width = width + "%";
        head.meter.children[0].children[1].style.left = Math.max(0, width - heldShare) + "%";
        head.meter.children[0].children[1].style.width = Math.min(width, heldShare) + "%";
        head.meter.children[1].textContent = T("{n}% of the code selected", {n: share}) + (heldShare ? " · " + T("{n}% kept", {n: heldShare}) : "");
      }
      // Of the ways the agent suggests, the one the tree shows now is the pressed one, whatever was ticked since.
      const picked = list(head.ways).length ? choice.selection() : null;
      for (const [way, selection] of list(head.ways)) way.setAttribute("aria-pressed", String(same(selection, picked)));
      // (A Submit that has something to say takes the agent's place: its panel is asked for again once that is gone.)
      if (head.helper && head.helper.hidden !== !agentShown(head)) drawAgent();
      // The rows a search finds, and those it does not.
      const wanted = query && hits.length ? new Set(hits) : null;
      for (const [id, row] of rows) { row.el.classList.toggle("hit", Boolean(wanted) && wanted.has(id)); row.el.classList.toggle("miss", Boolean(wanted) && !wanted.has(id)); }
      // The legend of the lock is there while some row has one; the one of the mark of what is kept as the original's while some row has that.
      head.key.hidden = ![...rows.values()].some(row => row.box.disabled);
      head.keepKey.hidden = ![...rows.values()].some(row => !row.keep.hidden);
      head.count.title = tokens && tokens.all ? T("The tokens of each selected capability's own files, added up: a file that two capabilities map counts in both, and configuration is not counted. The selection page's estimate for the rewrite is on the detailed page.") : "";
      head.message.textContent = said;
      // The notes the selection page shows before Submit: how many, their first words under the pointer, and the way to them.
      const found = attempt(() => notesOf(plan, m), {notes: [], more: 0, count: 0});
      head.notes.hidden = !found.count;
      head.notes.textContent = found.count === 1 ? T("1 note") : T("{n} notes", {n: found.count});
      head.notes.classList.toggle("holds", found.notes.some(note => note.holds));
      const shownNotes = found.notes.slice(0, 6), rest = found.count - shownNotes.length;
      head.notes.title = [T("Notes of the selection page: open the detailed page to read them"), "",
        ...shownNotes.map(note => "· " + (note.kind === "scope" ? T("Scope check") + (note.holds ? " (" + T("Holds a submission back") + ")" : "") + " · " : "") + firstSentence(note.text, 200)),
        rest > 0 ? T("+{n} more on the detailed page", {n: rest}) : ""].join("\n").trim();
    }
    // One change of the selection: what it did is said under the presets, and a change the rules refuse says why.
    function change(run, words) {
      try { run(); said = words(); } catch (error) { said = String((error && error.message) || error); }
      if (controller) controller.selectionChanged();
      skyKey = "";
      draw();
    }
    // Brings a row onto the stage when the keyboard reaches one that is under a bar.
    function reveal(id) {
      const at = laid.get(id), g = geometry(), head = shown === "select" ? whole($("select").offsetHeight) : FLAT_HEAD - 8;
      if (!at) return;
      const top = g.dy + head + 8, low = g.dy + g.tall - 8;
      if (at.y < top) sky.scroll(sky.scroll() - (top - at.y));
      else if (at.y + at.h > low) sky.scroll(sky.scroll() + at.y + at.h - low);
    }
    function buildSelect() {
      const tree = treeNow(), layer = $("rows");
      flatOf = null;      // the rows are the selection's from here on
      choice = chooser(plan, m); choiceOf = plan; said = "";
      rows.clear(); laid = new Map(); orderKey = ""; captionKey = ""; ordered = [];
      const had = opened.get(digestOf()) || recall(digestOf(), tree);
      folds = had ? new Set(had) : null; touched = Boolean(had);
      const chip = (text, preset, told) => {
        const button = h("button", "ov-chip", text);
        button.type = "button";
        button.addEventListener("click", () => change(() => choice.preset(preset), () => told));
        return button;
      };
      const head = {core: chip(T("Core features"), "core", T("Core features and what they depend on are selected.")),
        all: chip(T("All features"), "all", T("All features are selected.")), count: h("span", "ov-kept"), notes: h("a", "ov-notes"),
        meter: h("span", "ov-meter", h("span", "ov-meter-bar", h("i", ""), h("i", "held")), h("b", "")),
        key: h("span", "ov-key", h("i", "ov-lock"), T("A lock: the box takes no click. Point at the row to read why.")),
        keepKey: h("span", "ov-key ov-key-keep", h("i", "ov-keep-mark"), T("Kept: the code stays as it is, nobody rewrites it. Click the mark of a row, or press K on it.")),
        message: h("p", "ov-said"), submit: h("button", "button ov-submit", T("Submit & start")), panel: h("div", "ov-panel")};
      head.notes.href = "/detail"; head.notes.hidden = true;
      head.notes.setAttribute("title", T("Notes of the selection page: open the detailed page to read them"));
      head.message.setAttribute("aria-live", "polite");
      head.submit.type = "button"; head.submit.id = "submit-button"; head.panel.id = "execution-panel"; head.panel.hidden = true;
      if (watched) attempt(() => watched.observe(head.panel), null);
      choice.head = head;
      head.meter.hidden = true;
      // (What a lock means stands at the end of the line under the bar, where what a change did is said.)
      head.agent = h("button", "ov-chip ov-agent-chip", T("Agent"));
      head.agent.type = "button"; head.agent.title = T("Ask the agent, or let it suggest ways to choose");
      head.agent.setAttribute("aria-pressed", String(helper.open)); head.agent.setAttribute("aria-controls", "agent-panel");
      head.agent.addEventListener("click", () => { helper.open = !helper.open; if (helper.open) recallAdvice(); drawAgent(); draw(); });
      head.helper = h("div", "ov-agent"); head.helper.id = "agent-panel"; head.helper.hidden = true;
      if (watched) attempt(() => watched.observe(head.helper), null);
      $("select").replaceChildren(h("div", "ov-select-bar", h("div", "ov-presets", head.core, head.all, head.agent), head.meter, head.count, head.notes,
        h("span", "ov-grow"), head.submit), h("div", "ov-under", head.message, head.keepKey, head.key), head.helper, head.panel);
      drawAgent();
      const made = [];
      for (const node of tree.nodes) {
        if (node.synthetic) continue;
        /* One row: the whole of it is the target of the tick (it is the tick box's label). In the order it is
           read: the fold mark of a group in the slot before the box, the box, the name, a group's count, the lock. */
        const named = words(node.label) || String(node.id), top = node.id === tree.root;
        const box = h("input", "ov-box"), name = h("span", "ov-name", named), lock = h("i", "ov-lock"), keep = h("button", "ov-keep", h("i", "ov-keep-mark"));
        box.type = "checkbox"; box.id = "ov-" + made.length;
        keep.type = "button"; keep.hidden = true;
        keep.setAttribute("tabindex", "-1");      // the row is one stop of the keyboard: K on it keeps it as the original's
        const mark = node.leaf ? null : h("button", "ov-fold"), total = node.leaf ? null : h("span", "ov-count");
        const el = h("label", "ov-row" + (node.leaf ? "" : " group") + (top ? " root" : !node.leaf && node.depth <= 1 ? " top" : ""), box, name, lock, mark, total, keep);
        // Keeps what stands under the row as the original's code, or has it rewritten again (the mark, and K on the row).
        const hold = () => {
          const keeps = choice.keeps(node.id);
          if (!keeps.can) { said = keeps.fixed ? T("Kept by the run's settings: it cannot be changed here.") : ""; head.message.textContent = said; return; }
          change(() => choice.keep(node.id, !keeps.on), () => keeps.on ? T("“{name}” is rewritten again.", {name: named})
            : T("“{name}” is kept: its code stays as it is, nobody rewrites it, and it counts on neither side of the size.", {name: named}));
        };
        keep.addEventListener("click", event => { if (event && typeof event.preventDefault === "function") event.preventDefault(); if (event && typeof event.stopPropagation === "function") event.stopPropagation(); hold(); });
        el.hidden = true;
        el.htmlFor = box.id;
        el.dataset.capability = String(node.id);
        box.addEventListener("change", () => {
          const keep = box.checked, before = [...choice.kept()].sort().join("\n");
          change(() => choice.choose(node.id, keep), () => [...choice.kept()].sort().join("\n") === before
            ? T("“{name}” stays: it is required, or a selected capability needs it.", {name: named})
            : keep ? T("Selected “{name}” with what it needs.", {name: named}) : T("Dropped “{name}” with what depends on it.", {name: named}));
        });
        if (mark) {
          mark.type = "button";
          mark.setAttribute("tabindex", "-1");      // the row is one stop of the keyboard: Enter and the arrows open and shut it
          mark.addEventListener("click", event => { if (event && typeof event.preventDefault === "function") event.preventDefault(); fold(node.id); });
        }
        /* The keyboard on a row. Space ticks (the box's own); Enter opens or shuts a group, the right arrow opens
           one and the left arrow shuts it; the arrows up and down go to the row before and after. On a row whose
           box takes no click, Space says why. */
        el.addEventListener("keydown", event => {
          const key = event.key, stop = () => { if (typeof event.preventDefault === "function") event.preventDefault(); };
          const shut = Boolean(mark) && (laid.get(node.id) ? laid.get(node.id).folded === true : Boolean(folds && folds.has(node.id)));
          if (mark && (key === "Enter" || (key === "ArrowRight" && shut) || (key === "ArrowLeft" && !shut))) { stop(); fold(node.id, key === "Enter" ? !shut : key === "ArrowLeft"); }
          else if (key === "Enter") stop();
          else if (key === "ArrowDown" || key === "ArrowUp") {
            const next = rows.get(ordered[ordered.indexOf(node.id) + (key === "ArrowDown" ? 1 : -1)]);
            stop();
            if (next) attempt(() => focusOf(next).focus(), null);
          } else if ((key === " " || key === "Spacebar") && box.disabled) { stop(); said = lockWords(choice.why(node.id)); head.message.textContent = said; }
          else if ((key === "k" || key === "K") && !event.ctrlKey && !event.metaKey && !event.altKey && !keep.hidden) { stop(); hold(); }
        });
        const near = () => sky.focus(node.id), away = () => sky.focus(null);
        el.addEventListener("mouseenter", near); el.addEventListener("mouseleave", away);
        // A capability reached with the keyboard is brought onto the stage before it is marked.
        el.addEventListener("focusin", () => { reveal(node.id); near(); });
        el.addEventListener("focusout", away);
        rows.set(node.id, {el, box, fold: mark, lock, keep, count: total, name: named});
        made.push(el);
      }
      layer.replaceChildren(...made);
      $("captions").replaceChildren();
      // What the selection page would not let through is not let through here, for its reason and in its words.
      const gate = gateOf(plan, m);
      if (gate) {
        head.submit.disabled = true; head.submit.textContent = T(gate.button);
        head.panel.hidden = false; head.panel.className = "ov-panel gate";
        const more = h("a", "", T("Open detailed progress"));
        more.href = "/detail";
        head.panel.append(h("p", "", gate.message ? T(gate.message) : T("This selection cannot be submitted yet. The detailed page says what is missing.")), h("p", "", more));
      } else {
        controller = m.execution.mount({config: {mode: "api", submit_url: plan.submit_url, operation_contract_digest: plan.operation_contract_digest,
          review_id: plan.review_id}, getSelection: () => choice.payload(), button: head.submit, panel: head.panel,
          // What a refusal of the service's scope check holds a submission back for, in the selection page's words.
          // (and, where kept code names code the selection drops, which kept capability names what: heldNames)
          describeRefusal: (refused, names) => [...(refused && m.graph ? m.graph.scopeHeld(m.graph.scopeCheck({scope_check: refused})) : []), ...heldNames(names)],
          fetch: (...args) => win.fetch(...args), location: opt.location || win.location, storage: opt.storage, crypto: opt.crypto || win.crypto});
        // execution.js writes its button and its panel in English: they are put in the page's language where it has the words.
        const localize = node => {
          for (const child of list(node && node.childNodes ? Array.from(node.childNodes) : [])) {
            if (child.nodeType === 3 && Object.hasOwn(ZH, child.nodeValue) && (EXECUTION_WORDS.includes(child.nodeValue) || child.nodeValue === EXECUTION_PARTS.join(""))) child.nodeValue = ZH[child.nodeValue];
            else if (child.nodeType === 1) localize(child);
          }
        };
        if (locale === "zh-CN" && typeof win.MutationObserver === "function") {
          const watch = new win.MutationObserver(() => { localize(head.submit); localize(head.panel); });
          for (const node of [head.submit, head.panel]) watch.observe(node, {childList: true, subtree: true, characterData: true});
          localize(head.submit); localize(head.panel);
        }
      }
      syncRows();
    }
    // The rows of the flat tree whose capability is kept in the selection and stays as the original's, all of it.
    function heldRows() {
      const out = new Set();
      if (choice) for (const id of rows.keys()) { const keeps = choice.keeps(id), summary = choice.summary(id); if ((summary.checked || summary.indeterminate) && (keeps.on || keeps.fixed)) out.add(id); }
      return out;
    }
    /* ---- The agent: it suggests ways to choose, and takes a message ----
       The review's agent, as the selection page asks it (execution.js createAgent: the service's /api/chat and
       /api/advice). Its panel opens from the selection's bar. A switch asks for its advice: a few whole selections,
       each for a use it names, as buttons; a click puts one in the place of the selection on the page, through the
       planner like any tick, and the tree shows it at once. A line takes a message ("keep only what inference
       needs"): its reply stands above the line, and a selection it returns is applied the same way. What the agent
       advised is the review's and is kept there: a page that is opened again finds it. Nothing here submits. */
    const helper = {open: false, wanted: false, busy: "", since: 0, advice: null, error: "", reply: "", note: "", asked: false, timer: 0, said: false};
    const agent = m.execution && typeof m.execution.createAgent === "function"
      ? attempt(() => m.execution.createAgent({fetch: (...args) => win.fetch(...args)}), null) : null;
    const same = (a, b) => Boolean(m.execution) && typeof m.execution.sameSelection === "function" && m.execution.sameSelection(a, b);
    const elapsed = () => helper.since ? D.span(Math.max(0, (clock() - helper.since) / 1000)) : "";
    function busy(kind) {
      helper.busy = kind; helper.since = kind ? clock() : 0;
      if (helper.timer) { attempt(() => win.clearInterval(helper.timer), null); helper.timer = 0; }
      // While the agent works, the line says for how long (a run takes a minute or more).
      if (kind && typeof win.setInterval === "function") helper.timer = win.setInterval(() => { if (!stopped) drawAgent(); }, 1000);
    }
    // What the review's agent advised last, read once when the panel first opens: a review that has advice shows it.
    async function recallAdvice() {
      if (helper.asked || !agent) return;
      helper.asked = true;
      const known = await agent.known();
      if (known.status === "done" && !helper.advice) { helper.advice = known; helper.wanted = true; }
      else if (known.status === "running" && !helper.busy) { helper.wanted = true; busy("advice"); poll(); }
      drawAgent(); draw();
    }
    // A run another page started: asked for until it has answered.
    function poll() {
      win.setTimeout(async () => {
        if (stopped || helper.busy !== "advice" || !agent) return;
        const known = await agent.known();
        if (known.status === "running") return poll();
        busy(""); if (known.status === "done") helper.advice = known;
        drawAgent(); draw();
      }, 3000);
    }
    async function advise(again) {
      if (!agent || !choice || helper.busy) return;
      helper.error = ""; helper.said = false; busy("advice"); drawAgent();
      const answer = await agent.advice(choice.selection(), locale, again);
      busy("");
      if (answer.status === "done") helper.advice = answer; else helper.error = words(answer.error);
      drawAgent(); draw();
    }
    /* What holds a Submit back where kept code names code the selection drops (the service's kept_names: which kept
       capability names which dropped ones), a sentence for each kept capability, in the page's language. */
    function heldNames(names) {
      const named = id => words(record(trees.caps.get(id)).label) || String(id);
      const some = ids => { const all = list(ids).map(named); return [...all.slice(0, 4), all.length > 4 ? T("+{n} more", {n: all.length - 4}) : ""].filter(Boolean).join(T(", ")); };
      return list(names).map(item => item.capability == null
        ? T("A file that is kept as the original's names code of {names}, which this selection drops. Kept code is never edited: select what it names.", {names: some(item.names)})
        : T("“{name}” is kept as the original's and names code of {names}, which this selection drops. Kept code is never edited: take its mark off (it is then rewritten for this selection), or select what it names.",
          {name: named(item.capability), names: some(item.names)}));
    }
    /* Capabilities the service did not keep as the original's although the agent listed them (review_chat: unkept):
       their files name code that the selection drops, and kept code is never edited. In a few words, and why. */
    function unkeptWords(listed) {
      const items = list(listed).filter(item => item && trees.caps.has(item.capability));
      if (!items.length) return null;
      const named = id => words(record(trees.caps.get(id)).label) || String(id);
      const some = ids => { const all = list(ids).map(named); return [...all.slice(0, 3), all.length > 3 ? T("+{n} more", {n: all.length - 3}) : ""].filter(Boolean).join(T(", ")); };
      return {short: T("Not kept: {names}", {names: items.map(item => named(item.capability)).join(T(", "))}),
        why: items.map(item => list(item.names).length ? T("{name} names code of {names}", {name: named(item.capability), names: some(item.names)})
          : T("{name} names code this selection drops", {name: named(item.capability)})).join(T("; ")) + (locale === "zh-CN" ? "。" : ". ")
          + T("Kept code is never edited, so its files would name files that are not there: it is rewritten for this selection instead.")};
    }
    // A whole selection of the agent's in the place of the page's: the planner's rules hold, and say why not.
    function take(selection, saying) {
      let refused = "";
      change(() => { try { choice.set(selection); } catch (error) { refused = String((error && error.message) || error); throw error; } }, saying);
      return refused;
    }
    async function ask(text) {
      if (!agent || !choice || helper.busy || !words(text).trim()) return false;
      const sent = choice.selection();
      helper.error = ""; helper.note = ""; helper.said = true; busy("chat"); drawAgent();
      try {
        const answer = await agent.ask(text, sent, cardId);
        helper.reply = answer.reply;
        if (answer.selection && choice && !same(answer.selection, sent)) {
          // The answer was worked out from the selection that was sent: ticks made on the page since then win.
          if (!same(choice.selection(), sent)) helper.note = T("Not applied: the selection was changed on the page while the agent was thinking. Ask again if you still want the change.");
          else { const refused = take(answer.selection, () => T("The agent changed the selection. Adjust it in the tree before Submit.")); if (refused) helper.note = T("Not applied: {why}", {why: refused}); }
        }
        // What the service did not keep as the original's although the agent listed it, and why.
        const off = unkeptWords(answer.unkept);
        if (off) helper.note = [helper.note, off.short + (locale === "zh-CN" ? "。" : ". ") + off.why].filter(Boolean).join(" ");
        if (answer.view && trees.tree && trees.tree.byId[answer.view]) { reveal(answer.view); sky.focus(answer.view); }
        return true;
      } catch (error) { helper.error = String((error && error.message) || error); return false; }
      finally { busy(""); drawAgent(); draw(); }
    }
    // Once a Submit has something to say, its panel has the column: the agent's advice is for before it, and its
    // chip takes no click until then.
    const submitSpeaks = head => Boolean(head.panel && !head.panel.hidden && !gateShown(head.panel));
    const agentShown = head => helper.open && Boolean(agent) && !submitSpeaks(head);
    function drawAgent() {
      const head = choice ? record(choice.head) : {}, panel = head.helper;
      if (!panel) return;
      if (head.agent) { head.agent.hidden = !agent; head.agent.disabled = submitSpeaks(head); head.agent.setAttribute("aria-pressed", String(agentShown(head))); }
      panel.hidden = !agentShown(head);
      if (panel.hidden) return;
      // The switch: with it on the agent's ways are shown (asked for where the review has none yet).
      const flip = h("input", "ov-switch-box"), on = helper.wanted;
      flip.type = "checkbox"; flip.checked = on; flip.setAttribute("role", "switch"); flip.disabled = helper.busy === "advice";
      flip.addEventListener("change", () => { helper.wanted = flip.checked; if (helper.wanted && !helper.advice) advise(false); else { drawAgent(); draw(); } });
      const shown = [];  // the ways as they are drawn, each with its selection: the one the tree shows is the pressed one (syncRows)
      const again = on && helper.advice && !helper.busy ? h("button", "ov-again", T("Ask again")) : null;
      if (again) { again.type = "button"; again.addEventListener("click", () => advise(true)); }
      const parts = [h("div", "ov-agent-head", h("label", "ov-switch", flip, h("i", "ov-switch-knob"), h("span", "", T("Suggest ways to choose"))), again)];
      if (!on && !helper.reply && !helper.busy) parts.push(h("p", "ov-agent-hint",
        T("The agent reads the repository and suggests a few ways to choose, each for a use: what to rewrite, what to drop, and what to keep.")));
      if (helper.busy === "advice") parts.push(h("p", "ov-agent-wait", h("span", "spin"), elapsed() ? T("The agent is reading the repository… {time}", {time: elapsed()}) : T("The agent is reading the repository…")));
      else if (on && helper.advice) {
        const now = choice.selection(), ways = h("div", "ov-ways");
        ways.setAttribute("role", "group"); ways.setAttribute("aria-label", T("The agent's advice"));
        for (const option of list(helper.advice.options)) {
          const counts = [T("Selects {kept} of {of}", {kept: whole(option.kept), of: whole(option.of)}), typeof option.share === "number" ? T("{n}% of the code", {n: whole(option.share)}) : "",
            whole(option.held) ? T("{n} kept", {n: whole(option.held)}) : ""].filter(Boolean).join(" · ");
          // (What the service took out of what the way keeps as the original's, since its files name code the way drops.)
          const off = unkeptWords(option.unkept), lost = off ? h("small", "unkept", off.short) : null;
          if (lost) lost.title = off.why;
          const way = h("button", "ov-way", h("b", "", words(option.title)), h("span", "ov-way-when", words(option.when)), h("small", whole(option.held) ? "held" : "", counts), lost);
          way.type = "button"; way.title = words(option.summary);
          way.setAttribute("aria-pressed", String(same(option.selection, now)));
          way.addEventListener("click", () => { helper.note = ""; helper.said = false; const refused = take(option.selection, () => T("“{title}” is selected. Adjust it in the tree before Submit.", {title: words(option.title)}));
            if (refused) helper.note = T("Not applied: {why}", {why: refused}); drawAgent(); });
          ways.append(way);
          shown.push([way, option.selection]);
        }
        parts.push(ways);
      }
      head.ways = shown;
      if (helper.busy === "chat") parts.push(h("p", "ov-agent-wait", h("span", "spin"), elapsed() ? T("The agent is thinking… {time}", {time: elapsed()}) : T("The agent is thinking…")));
      else if (helper.reply) parts.push(h("p", "ov-agent-reply", helper.reply));
      if (helper.note) parts.push(h("p", "ov-agent-note", helper.note));
      if (helper.error) parts.push(h("p", "ov-agent-error", helper.error));
      // The line that takes a message; what was typed stays while the panel is drawn again.
      const typed = head.ask ? words(head.ask.value) : "", line = h("input", "ov-ask-line"), send = h("button", "button quiet ov-ask-send", T("Send"));
      line.type = "text"; line.value = typed; line.placeholder = T("Ask the agent…"); line.setAttribute("aria-label", T("Message to the agent"));
      line.disabled = Boolean(helper.busy); send.type = "submit"; send.disabled = Boolean(helper.busy);
      const form = h("form", "ov-ask", line, send);
      form.addEventListener("submit", async event => { if (event && typeof event.preventDefault === "function") event.preventDefault();
        const text = words(line.value); if (await ask(text) && choice && record(choice.head).ask) choice.head.ask.value = ""; });
      head.ask = line;
      parts.push(form);
      const active = attempt(() => doc.activeElement, null), writing = Boolean(active) && active === panel.querySelector?.(".ov-ask-line");
      // What scrolls between the switch and the line stays where it was read, and goes to its end for a message:
      // the agent's words stand last (before: a reply came in under the ways, out of sight).
      const read = whole(panel.scrollTop);
      fillWith(panel, ...parts);
      attempt(() => { panel.scrollTop = helper.said ? whole(panel.scrollHeight) : read; }, null);
      if (writing && !line.disabled) attempt(() => line.focus({preventScroll: true}), null);
    }
    /* ---- A run's tree laid flat: the selection's tree with nothing to tick ----
       The sky's corner has one button, "3D | 2D". In 2D the sky lays the run's tree flat with the move it makes for
       the selection, and back: the same outline, the same folds (kept for the plan, so the tree stands as its owner
       left it), every capability of the plan in its row, what the selection dropped included. Where the selection
       has the tick box the sky draws the capability's own point of light, in the look it has in space; the name is
       in that look's ink, and a row somebody works on right now says what is done there (the run page's word). The
       card stands in the column at the tree's side, as it does for the selection. */
    const FLAT_HEAD = 56;      // the room the sky's own controls take at the head of the stage, px
    function buildFlat(tree) {
      rows.clear(); laid = new Map(); orderKey = ""; captionKey = ""; ordered = [];
      const had = opened.get(digestOf()) || recall(digestOf(), tree);
      folds = had ? new Set(had) : null; touched = Boolean(had);
      const made = [];
      for (const node of tree.nodes) {
        if (node.synthetic) continue;
        const named = words(node.label) || String(node.id), top = node.id === tree.root;
        const name = h("span", "ov-name", named), tag = h("span", "ov-tag"), mark = node.leaf ? null : h("button", "ov-fold"), total = node.leaf ? null : h("span", "ov-count");
        const el = h("div", "ov-row run" + (node.leaf ? "" : " group") + (top ? " root" : !node.leaf && node.depth <= 1 ? " top" : ""), h("i", "ov-star"), name, mark, total, tag);
        tag.hidden = true; el.hidden = true;
        el.dataset.capability = String(node.id);
        el.setAttribute("tabindex", "0");
        if (mark) {
          mark.type = "button";
          mark.setAttribute("tabindex", "-1");      // the row is one stop of the keyboard
          el.addEventListener("click", event => { if (event && typeof event.preventDefault === "function") event.preventDefault(); fold(node.id); });
        }
        // The keyboard on a row, as in the selection: Enter opens or shuts a group, the arrows open, shut and walk.
        el.addEventListener("keydown", event => {
          const key = event.key, stop = () => { if (typeof event.preventDefault === "function") event.preventDefault(); };
          const shut = Boolean(mark) && (laid.get(node.id) ? laid.get(node.id).folded === true : Boolean(folds && folds.has(node.id)));
          if (mark && (key === "Enter" || (key === "ArrowRight" && shut) || (key === "ArrowLeft" && !shut))) { stop(); fold(node.id, key === "Enter" ? !shut : key === "ArrowLeft"); }
          else if (key === "ArrowDown" || key === "ArrowUp") {
            const next = rows.get(ordered[ordered.indexOf(node.id) + (key === "ArrowDown" ? 1 : -1)]);
            stop();
            if (next) attempt(() => focusOf(next).focus(), null);
          }
        });
        const near = () => sky.focus(node.id), away = () => sky.focus(null);
        el.addEventListener("mouseenter", near); el.addEventListener("mouseleave", away);
        el.addEventListener("focusin", () => { reveal(node.id); near(); });
        el.addEventListener("focusout", away);
        rows.set(node.id, {el, fold: mark, count: total, name: named, tag});
        made.push(el);
      }
      $("rows").replaceChildren(...made);
      $("captions").replaceChildren();
      flatOf = tree;
    }
    function dropFlat() {
      if (!flatOf) return;
      flatOf = null; rows.clear(); laid = new Map(); folds = null; touched = false; orderKey = ""; captionKey = ""; ordered = [];
      $("rows").replaceChildren(); $("captions").replaceChildren(); $("tree").classList.toggle("on", false);
      $("more").hidden = true;
    }
    /* Each row of the run's flat tree as the run stands: its state (the sky draws its point in that look; the name
       takes the look's ink), what is done on it right now, and whether a search or a count of the legend picks it out. */
    function syncFlat() {
      if (!flatOf) return;
      const wanted = query && hits.length ? new Set(hits) : null, lit = wanted ? null : picked;
      for (const [id, row] of rows) {
        const entry = states && typeof states.get === "function" ? states.get(id) || null : null;
        const state = !states ? "cloud" : entry && Object.hasOwn(STATE_WORDS, entry.state) ? entry.state : "dim";
        row.el.dataset.state = state;
        // What somebody does on it now, in the run page's word for it (whose job it is is on the card): of the
        // marks of the sessions that run, each word once.
        const doing = entry ? [...new Set(list(entry.live).filter(mark => mark && mark.look === "running").map(mark => words(mark.word).split(" · ").pop()).filter(Boolean))].join(" · ") : "";
        if (row.tag.textContent !== doing) row.tag.textContent = doing;
        row.tag.hidden = !doing;
        const stateWords = states ? T(STATE_WORDS[state]) + (entry && entry.gap ? " · " + T("cannot be fully verified") : "") : T("Mapped, not chosen yet");
        row.el.setAttribute("aria-label", T("{name}: {state}", {name: row.name, state: [stateWords, doing].filter(Boolean).join(" · ")}));
        if (row.fold) {
          const at = laid.get(id), shut = at ? at.folded === true : Boolean(folds && folds.has(id));
          row.fold.setAttribute("aria-expanded", String(!shut));
          row.fold.setAttribute("aria-label", shut ? T("Show what is under {name}", {name: row.name}) : T("Hide what is under {name}", {name: row.name}));
          row.el.classList.toggle("shut", shut);
        }
        row.el.classList.toggle("hit", Boolean(wanted) && wanted.has(id));
        row.el.classList.toggle("miss", wanted ? !wanted.has(id) : Boolean(lit) && !lit.has(id));
      }
    }
    function dropSelect() {
      if (controller) controller.destroy();
      if (watched && choice && record(choice.head).panel) attempt(() => watched.unobserve(choice.head.panel), null);
      controller = null; choice = null; choiceOf = null; rows.clear(); laid = new Map(); folds = null; touched = false; orderKey = ""; captionKey = ""; ordered = [];
      $("rows").replaceChildren(); $("captions").replaceChildren(); $("tree").classList.toggle("on", false);
      $("more").hidden = true;
      $("select").replaceChildren();
    }
    // The wheel over a row moves the tree as it does over the canvas, and so does a finger that drags one. A
    // finger that dragged did not tap: the click that would follow ticks nothing.
    const holder = $("tree");
    holder.addEventListener("wheel", event => { if (flatShown()) sky.scroll(sky.scroll() + event.deltaY * (event.deltaMode === 1 ? 16 : 1)); }, {passive: true});
    let held = null, dragged = false;
    holder.addEventListener("pointerdown", event => { dragged = false; held = event.pointerType === "touch" ? {y: event.clientY, scroll: sky.scroll()} : null; });
    holder.addEventListener("pointermove", event => { if (held && Math.abs(event.clientY - held.y) > 6) { dragged = true; sky.scroll(held.scroll - (event.clientY - held.y)); } });
    for (const name of ["pointerup", "pointercancel"]) holder.addEventListener(name, () => { held = null; });
    holder.addEventListener("click", event => { if (dragged) { dragged = false; event.preventDefault(); event.stopPropagation(); } }, true);
    $("more").addEventListener("click", () => { if (flatShown()) sky.scroll(sky.scroll() + Math.max(120, geometry().tall * .7)); });

    /* ---- The list of capabilities: every one with its state and its tests, as a table ---- */
    function renderList() {
      const panel = $("list"), toggle = $("list-toggle");
      panel.hidden = !listOpen;
      // While a scope is chosen the list starts under the selection's controls: the presets and Submit stay in reach.
      panel.style.top = (shown === "select" ? whole($("select").offsetHeight) : 0) + "px";
      toggle.setAttribute("aria-pressed", String(listOpen));
      doc.body.classList.toggle("listing", listOpen);
      const key = listOpen ? [skyKey, locale, states ? [...states.values()].reduce((sum, entry) => sum + whole(record(entry.tests).passed), 0) : ""].join("|") : "";
      if (!listOpen || key === listKey) { listKey = key; return; }
      listKey = key;
      const tree = treeNow(), body = h("tbody", "");
      for (const node of tree.nodes) {
        if (node.synthetic) continue;
        const told = cardOf(node.id, {scene: shown, caps: trees.caps, nodes: trees.nodes, states, choice: shown === "select" ? choice : null}, m);
        const name = h("th", "ov-list-name", words(node.label) || String(node.id));
        name.setAttribute("scope", "row");
        const tests = told.rows.find(row => row[0] === T("Tests")), said = tests ? tests[1] : node.leaf ? "" : T("A group");
        /* One row: the name, the state, the tests, who works on it. On a phone the sheet stacks them (the name on a
           line of its own, the state and the tests under it), so a cell that has nothing to say is marked. */
        const line = h("tr", node.leaf ? "" : "group", name, h("td", "ov-list-state t-" + (told.tone || "none"), h("i", "ov-dot"), told.state),
          h("td", "ov-list-tests" + (said ? "" : " none"), said || "—"), h("td", "ov-list-now" + (told.now ? "" : " none"), told.now || "—"));
        // How deep it stands in the tree (the sheet indents by it, less on a phone).
        setVar(line, "--depth", String(Math.min(8, Math.max(0, node.depth - (tree.byId[tree.root] && tree.byId[tree.root].synthetic ? 1 : 0)))));
        body.append(line);
      }
      const head = h("tr", "", ...[T("Capability"), T("State"), T("Tests"), T("Now")].map(text => { const cell = h("th", "", text); cell.setAttribute("scope", "col"); return cell; }));
      panel.replaceChildren(h("table", "ov-table", h("thead", "", head), body));
    }
    $("list-toggle").addEventListener("click", () => { listOpen = !listOpen; renderList(); });

    /* ---- The legend lights the sky ---- */
    /* The capabilities a count counts, with the groups over them (so the lines to them stay), or null: nothing to
       pick out (no such count, none of them, a scene without states). */
    function counted(key) {
      if (!key || !states || !trees.tree) return null;
      const is = {ready: entry => entry.ready === true, wrote: entry => entry.wrote === true, pass: entry => entry.state === "pass",
        fail: entry => entry.state === "fail", gap: entry => entry.gap === true, kept: entry => entry.kept === true}[key];
      if (!is) return null;
      const out = new Set();
      for (const [id, entry] of states) if (entry && entry.leaf && entry.state !== "out" && is(entry)) out.add(id);
      if (!out.size) return null;
      for (const id of [...out]) for (let up = record(trees.tree.byId[id]).parent, steps = 0; up != null && steps < 64; up = record(trees.tree.byId[up]).parent, steps++) out.add(up);
      if (trees.tree.root != null) out.add(trees.tree.root);
      return out;
    }
    /* What the selection dropped, with the groups over it, or null: in the run's flat tree those have rows of their
       own, and the count of what was selected picks them out there (in space it shows them as ghosts). */
    function dropped() {
      if (!states || !trees.tree) return null;
      const out = new Set();
      for (const [id, entry] of states) if (entry && entry.state === "out") out.add(id);
      if (!out.size) return null;
      for (const id of [...out]) for (let up = record(trees.tree.byId[id]).parent, steps = 0; up != null && steps < 64; up = record(trees.tree.byId[up]).parent, steps++) out.add(up);
      if (trees.tree.root != null) out.add(trees.tree.root);
      return out;
    }
    /* The capabilities a search finds, with the groups over them, or null (nothing is looked for, or nothing found). */
    function sought() {
      if (!query || !hits.length || !trees.tree) return null;
      const out = new Set(hits);
      for (const id of hits) for (let up = record(trees.tree.byId[id]).parent, steps = 0; up != null && steps < 64; up = record(trees.tree.byId[up]).parent, steps++) out.add(up);
      if (trees.tree.root != null) out.add(trees.tree.root);
      return out;
    }
    /* What the sky is told to pick out: what a search finds before what a count counts (the count under the pointer
       before the one that was clicked). The count of what was selected shows what the selection left out, as ghosts
       at their places; so does a search that finds a capability that was left out. */
    function light() {
      const spatial = shown === "kept" || shown === "done" || shown === "cloud", key = pointed || stuck;
      const run = shown === "kept" || shown === "done";
      const found = spatial ? sought() : null, lit = found || (run ? (key === "out" && flatOn ? dropped() : counted(key)) : null);
      const gone = id => { const entry = states && typeof states.get === "function" ? states.get(id) : null; return Boolean(entry) && entry.state === "out"; };
      const ghosts = run && !flatOn && (key === "out" || (Boolean(found) && hits.some(gone)));
      for (const item of list($("counts").children)) {
        const mine = record(item.dataset).key;
        if (!mine) continue;
        const on = mine === key && (mine === "out" && !flatOn ? ghosts : Boolean(lit) && !found);
        item.classList.toggle("on", on);
        item.setAttribute("aria-pressed", String(on && mine === stuck));
      }
      if (ghosts !== ghostly) { ghostly = ghosts; if (typeof sky.ghosts === "function") sky.ghosts(ghosts); }
      const next = lit ? (found ? "?" + query : key) + ":" + [...lit].sort().join(",") : "";
      picked = lit;
      if (next === litKey) return;
      litKey = next;
      if (typeof sky.emphasize === "function") sky.emphasize(lit);
      if (flatOn) syncFlat();
    }
    const keyOf = event => { for (let node = event && event.target, steps = 0; node && steps < 4; node = node.parentNode, steps++) { const key = record(node.dataset).key; if (key) return key; } return null; };
    $("counts").addEventListener("pointerover", event => { pointed = keyOf(event); light(); });
    $("counts").addEventListener("pointerout", () => { pointed = null; light(); });
    $("counts").addEventListener("focusin", event => { pointed = keyOf(event); light(); });
    $("counts").addEventListener("focusout", () => { pointed = null; light(); });
    $("counts").addEventListener("click", event => { const key = keyOf(event); if (key) { stuck = stuck === key ? null : key; light(); } });
    $("counts").addEventListener("keydown", event => {
      const key = keyOf(event);
      if (key && (event.key === "Enter" || event.key === " " || event.key === "Spacebar")) { if (typeof event.preventDefault === "function") event.preventDefault(); stuck = stuck === key ? null : key; light(); }
    });

    /* ---- Finding a capability ---- */
    /* A capability is found by a part of its name (or of its id), whatever the case. In space the sky keeps what is
       found lit and lets the rest go faint; Enter goes to the next one found (Shift+Enter to the one before): the
       sky frames it and its card opens. In the flat tree the rows that are not found go quiet, the groups over a
       found row open for as long as the search lasts (the folds the owner left are not changed), and Enter brings
       the next found row onto the stage. Escape, or an empty box, ends the search and shows the whole tree again. */
    const finder = $("find");
    function seek() {
      const tree = trees.tree, text = query;
      hits = text && tree ? tree.nodes.filter(node => !node.synthetic && ((words(node.label) || "").toLowerCase().includes(text) || String(node.id).toLowerCase().includes(text))).map(node => node.id) : [];
      hitAt = -1;
      $("found").textContent = !text ? "" : hits.length ? T("{n} found", {n: hits.length}) : T("none found");
      // In the flat tree the first row found is brought onto the stage as the search is typed.
      if (flatShown()) { skyKey = ""; draw(); if (hits.length) reveal(hits[0]); } else light();
    }
    function visit(step) {
      if (!hits.length) return;
      hitAt = (hitAt + step + hits.length) % hits.length;
      const id = hits[hitAt];
      if (flatShown()) { const row = rows.get(id); reveal(id); if (row) attempt(() => focusOf(row).focus(), null); return; }
      if (typeof sky.frameOn === "function") sky.frameOn(id);
      sky.focus(id);
    }
    function endSearch() {
      if (!query && !finder.value) return;
      query = ""; finder.value = ""; hits = []; hitAt = -1;
      $("found").textContent = "";
      if (typeof sky.frameOn === "function") sky.frameOn(null);
      sky.focus(null);
      if (flatShown()) { skyKey = ""; draw(); } else light();
    }
    finder.addEventListener("input", () => { query = words(finder.value).trim().toLowerCase(); seek(); });
    finder.addEventListener("keydown", event => {
      if (event.key === "Enter") { if (typeof event.preventDefault === "function") event.preventDefault(); visit(event.shiftKey ? -1 : 1); }
      else if (event.key === "Escape") { if (typeof event.stopPropagation === "function") event.stopPropagation(); endSearch(); }
    });
    /* "Static": the sky stands still while it is pressed (the sky's own `turning`), for a reader who wants to look at
       the tree without it moving; a drag still turns it by hand. The choice is kept in the browser, as the folds are:
       a reload shows the sky as it was left. There is no such button where the sky does not turn anyway (`moves`). */
    const STATIC_KEY = "nanolize.overview.static", fixer = $("static");
    let fixed = moves && attempt(() => shelf().getItem(STATIC_KEY) === "1", false);
    function fix(on, keep) {
      fixed = Boolean(on);
      fixer.setAttribute("aria-pressed", String(fixed));
      fixer.title = fixed ? T("Let the sky turn again") : T("Stop the sky from turning");
      if (typeof sky.turning === "function") sky.turning(!fixed);
      if (keep) attempt(() => { if (fixed) shelf().setItem(STATIC_KEY, "1"); else shelf().removeItem(STATIC_KEY); }, null);
    }
    fixer.hidden = !moves;
    fix(fixed, false);
    fixer.addEventListener("click", () => fix(!fixed, true));
    /* "3D | 2D": one button at the sky's corner. Pressed, the sky lays the run's tree flat (the move it makes for the
       selection) and every capability stands in its row; pressed again, the tree goes back to space. It is the
       reader's for as long as the page shows a tree in space, and starts in space again after a selection. */
    const flatter = $("flat");
    flatter.addEventListener("click", () => { flatWanted = !flatWanted; skyKey = ""; draw(); });
    /* The way back to the whole tree: shown while the sky is zoomed or frames a part of the tree (the sky says so). */
    const whole3 = $("whole");
    whole3.addEventListener("click", () => { if (typeof sky.frameOn === "function") sky.frameOn(null); });
    sky.on("view", told => { whole3.hidden = !(record(told).zoom > 1.01 || record(told).framed != null); });
    // A click on a group in space frames what stands under it; a leaf's click opens its card, as its hover does.
    sky.on("choose", told => {
      const node = told && told.id != null && trees.tree ? trees.tree.byId[told.id] : null;
      if (node && !node.leaf && !node.synthetic && shown !== "select" && typeof sky.frameOn === "function") sky.frameOn(node.id);
    });

    /* ---- One picture of the run ---- */
    function draw() {
      if (!view) return;
      const scene = P.scene(view, plan, graph), live = attempt(() => m.flow.liveLeaves(view), new Map());
      const graphed = P.index(graph).nodes.size > 0;
      const here = scene.name === "select" && selectable(plan) && attempt(() => { if (choiceOf !== plan || !choice) { dropSelect(); buildSelect(); } return true; }, false);
      // A run that waits for a scope this page cannot take shows the cloud and says where to choose.
      let name = scene.name === "select" && !here ? "cloud" : scene.name;
      /* The selection opens on the map it is made of. A review often asks for the scope the moment the plan is
         there, and a page may be opened while it waits: the white cloud was then never on the stage. The page
         shows it for a few seconds, says that the map is complete, and then lays it flat, so that the tree is
         seen to be that cloud. Where the cloud stood on the stage just before, the tree follows it at once. Not
         on a page whose sky does not move (`moves`): there the tree stands from the start. What the owner chose
         is kept through the opening. */
      if (name === "select") {
        if (opening === 0 && moves && shown !== "select" && shown !== "cloud") {
          opening = 1;
          openingTimer = win.setTimeout(() => { if (opening === 1 && !stopped) { opening = 2; draw(); } }, OPENING_MS);
        } else if (opening === 0) opening = 2;
        if (opening === 1) name = "cloud";
      } else if (opening) { opening = 0; win.clearTimeout(openingTimer); }
      const opens = opening === 1;
      if (name !== "select" && choice && !opens) dropSelect();
      states = name === "kept" || name === "done" ? (graphed ? P.states(graph, view, live) : record(plan).available === true ? plannedStates(plan, m) : new Map()) : null;
      const progress = P.progress(view, graph, graphed ? states || undefined : undefined, last);
      last = progress;
      shown = name;
      // The run's tree lies flat where its reader asked for that; after a selection the run starts in space again.
      if (name === "select") flatWanted = false;
      flatOn = flatWanted && sky !== still && !opens && (name === "cloud" || name === "kept" || name === "done");

      // The head: the project, the run's state, and what the tab says of it.
      const model = attempt(() => D.model(view), null), state = (model && attempt(() => D.overall(view, model), null)) || {label: D.T("Preparing"), cls: ""};
      const cls = scene.attention ? "paused" : words(state.cls);
      $("title").textContent = words(view.project) || D.T("nanolize run");
      const pill = $("state");
      pill.className = "pill " + cls + (state.quiet ? " quiet" : "");
      // Where the scope is chosen on this page the run waits for this page's Submit, which is named in the page's language.
      fillWith(pill, cls === "active" ? h("span", "spin") : null, here ? T("Waiting for Submit") : words(state.label));
      // The tab says the run's state as the run page's does: its words and its icon are the run page's own.
      const tab = attempt(() => D.tabState(view, state), null) || {kind: "idle", title: D.T("nanolize run")};
      doc.title = tab.title;
      if (tab.kind !== tabKind) { tabKind = tab.kind; attempt(() => $("favicon").setAttribute("href", D.tabIcon(tab.kind)), null); }

      // The bar.
      const told = barWords(progress, view, plan, m, catalog), bar = $("bar");
      $("stage-line").textContent = told.stage;
      $("percent").textContent = told.percent;
      fill.style.width = whole(progress.percent) + "%";
      bar.className = "ov-bar tone-" + (words(progress.tone) || "run");
      bar.setAttribute("aria-valuenow", String(whole(progress.percent)));
      bar.setAttribute("aria-valuetext", told.stage + " · " + told.percent);
      /* Each count carries the dot of its state as the sky draws it: the counts are the legend. A count that
         counts some of the kept capabilities (ready, written, passing, failing, cannot be verified) can be pointed
         at: the sky then keeps those lit and lets the others go faint, so "which two are not ready" is answered by
         looking; a click keeps them lit until the next click or Escape. The counts are written again only when they
         change, so the one under the pointer or with the focus stays the element it was. */
      const usable = name === "kept" || name === "done";
      const signature = JSON.stringify([told.counts, told.dots, told.tones, usable ? told.keys : null, locale]);
      if (signature !== countsKey) {
        countsKey = signature;
        $("counts").replaceChildren(...told.counts.map((text, at) => {
          const item = h("span", ["t-" + told.dots[at], told.tones[at] ? "c-" + told.tones[at] : ""].filter(Boolean).join(" "), h("i", "ov-dot"), text);
          const key = usable ? told.keys[at] : null;
          if (key) {
            item.dataset.key = key; item.tabIndex = 0;
            item.setAttribute("role", "button");
            item.title = key === "out" ? T("Point here to see what the selection dropped; click to keep it shown")
              : T("Point at a count to light the capabilities it counts; click to keep them lit");
          }
          return item;
        }));
      }
      if (!usable) { pointed = null; stuck = null; }
      light();
      const at = whole(record(progress.stage).n) || 1;
      // The bar marks the part that is the stage the run is in (a lighter track under the fill); none once the run ended.
      const before = P.STAGE_IDS.slice(0, at - 1).reduce((sum, id) => sum + whole(P.WEIGHTS[id]), 0);
      setVar(bar, "--now-left", before + "%");
      setVar(bar, "--now-width", (name === "done" ? 0 : whole(P.WEIGHTS[P.STAGE_IDS[at - 1]])) + "%");
      stageNames.forEach((name, i) => {
        name.textContent = stageTitle(view, i + 1, P.STAGE_IDS[i], m, catalog);
        name.className = "ov-stage-name" + (i + 1 < at ? " done" : i + 1 === at ? " now" : "");
      });

      /* The scene's one line, at the foot of the sky. It is written before the scene is fitted: the sky leaves it
         its room, however many lines a narrow window makes of it, and writes no name under it. */
      const line = opens ? {tone: "", link: null, text: T("The capability map is complete: {n} capabilities", {n: list(record(plan).capabilities).length})}
        : sceneLine(scene, view, plan, progress, m, catalog), caption = $("line");
      caption.hidden = !line;
      if (line) {
        caption.className = "ov-line s-" + name + (line.tone ? " t-" + line.tone : "");
        const link = line.link ? h("a", "ov-link", line.link.text) : null;
        if (link) link.href = line.link.href;
        // While the repository is mapped: a mark for each of the discovery's steps, under the sentence.
        const marks = list(line.steps).length ? h("ol", "ov-steps", ...line.steps.map(step => { const mark = h("li", "s-" + step.status); mark.title = step.label; return mark; })) : null;
        if (marks) marks.setAttribute("aria-hidden", "true");
        fillWith(caption, h("span", "", line.text), link, marks);
      }
      /* How long: the whole run beside its state (as the run page says it), and at the line how long what the run
         does now has been going on; while the repository is mapped, the whole run's time under the steps. The time
         is no part of the line's text: the page writes it after the sentence (CSS, from the sentence's data-time). */
      const ran = attempt(() => D.runSpan(view, clock()), null);
      const total = ran && Number.isFinite(ran.seconds) ? (ran.ended ? D.T("ran {time}", {time: D.span(ran.seconds)}) : D.T("running for {time}", {time: D.span(ran.seconds)})) : "";
      // (The words around the time are an element of their own: a phone shows the time alone, beside the two ways out.)
      const around = total ? (ran.ended ? D.T("ran {time}", {time: "\u0001"}) : D.T("running for {time}", {time: "\u0001"})).split("\u0001") : [];
      fillWith($("time"), around[0] ? h("i", "", around[0]) : null, total ? h("b", "", D.span(ran.seconds)) : null, around[1] ? h("i", "", around[1]) : null);
      const since = line && name === "kept" && !scene.attention && !opens ? nowSince(view, m, catalog) : null;
      const going = since != null && clock() >= since ? D.span((clock() - since) / 1000) : "";
      if (line && name === "mapping" && total && list(line.steps).length) caption.dataset.time = total; else delete caption.dataset.time;
      // On the sentence itself: the page writes it after it. Its words keep together where a narrow stage breaks the line.
      if (line && going && caption.children[0]) caption.children[0].dataset.time = " ·\u00a0" + going.replace(/ /g, "\u00a0");
      /* What a delivery has to show for it, over its line: its size against the original and the behavior checks of
         what it delivered (the run page's own facts, in its words), and the time it took. */
      const facts = $("facts"), shown3 = name === "done" ? list(attempt(() => D.resultFacts(view), [])).filter(fact => fact && !fact.note && !fact.href && words(fact.value)).slice(0, 2) : [];
      if (shown3.length && ran) shown3.push({label: T("Time"), value: D.span(ran.seconds)});
      facts.hidden = !shown3.length;
      if (shown3.length) {
        fillWith(facts, ...shown3.map(fact => h("span", "ov-fact", h("i", "", words(fact.label)), h("b", "", words(fact.value)))));
        facts.style.bottom = (20 + (line ? whole(caption.offsetHeight) : 0) + 16) + "px";
      }
      const lineTall = (line && name !== "mapping" ? whole(caption.offsetHeight) : 0) + (shown3.length ? whole(facts.offsetHeight) + 16 : 0);

      // The sky.
      $("select").hidden = name !== "select";
      if (name === "select") syncRows();
      const tree = treeNow(), empty = name === "mapping";
      if (flatOn && !tree.nodes.length) flatOn = false;
      if (flatOn && flatOf !== tree) buildFlat(tree); else if (!flatOn) dropFlat();
      if (flatOn) syncFlat();
      // The search box is there while there is a tree to search; a search does not outlive its tree.
      const searchable = !empty && tree.nodes.length > 1;
      $("finder").hidden = !searchable;
      // The sky's own controls are there while a tree stands in space.
      $("tools").hidden = empty || name === "select" || !tree.nodes.length;
      flatter.hidden = sky === still;
      flatter.setAttribute("aria-pressed", String(flatOn));
      flatter.setAttribute("aria-label", T("The sky in space, or flat as a tree"));
      flatter.title = flatOn ? T("Back to the sky in space") : T("Lay the sky flat: the tree of the selection, every capability in the color of how far it is");
      Array.from(flatter.children).forEach((word, at) => word.classList.toggle("on", (at === 1) === flatOn));
      fixer.hidden = !moves || flatOn;      // a flat tree does not turn
      if (!searchable && query) { query = ""; finder.value = ""; hits = []; hitAt = -1; $("found").textContent = ""; }
      /* A run past its discovery whose tree cannot be drawn: neither its plan nor its function graph can be read
         (a service that answers /api/run alone, a record that is being written). The sky would be empty with
         nothing to say why: the page says it, and names the page that needs neither. */
      const blank = !empty && !tree.nodes.length, hollow = $("void");
      hollow.hidden = !blank;
      if (blank && hollow.dataset.lang !== locale) {
        hollow.dataset.lang = locale;
        const go = h("a", "ov-link", T("Open detailed progress"));
        go.href = "/detail";
        fillWith(hollow, h("span", "", T("This run's function graph cannot be read right now, so there is nothing to draw. The detailed page shows the run step by step.")), go);
      }
      // The flat tree's folds: the layout's own (null) until the owner opened or shut a group, then the owner's.
      /* While a search goes on in the flat tree, the groups over what is found are open, whatever the folds are:
         the folds themselves (the layout's, or the owner's) are kept as they were for when the search ends. */
      const lying = name === "select" || flatOn, seeking = lying && Boolean(query) && hits.length > 0;
      const over = new Set();
      if (seeking) for (const id of hits) for (let up = record(tree.byId[id]).parent, steps = 0; up != null && steps < 64; up = record(tree.byId[up]).parent, steps++) over.add(up);
      const shut = lying && folds && (touched || seeking) ? new Set([...folds].filter(id => !over.has(id))) : null;
      const next = empty ? {tree: null, states: null, mode: "3d", keep: null, held: null, collapsed: null}
        : name === "select" ? {tree, states: null, mode: "2d", keep: choice.kept(), held: heldRows(), collapsed: shut}
        : name === "cloud" ? {tree, states: null, mode: "3d", keep: null, held: null, collapsed: null}
        : {tree, states, mode: "3d", keep: null, held: null, collapsed: null};
      // (Laid flat, a run's tree keeps its states: each row's point is drawn in the look it has in space.)
      if (flatOn) { next.mode = "2d"; next.collapsed = shut; }
      /* The canvas lies under the bars. The scene is fitted to what is free between them: the flat tree starts
         under the selection's controls, the sky leaves room for the line at its foot, and a narrow stage keeps
         less at its sides. No name is written under a bar (inset). */
      const g = geometry(), narrow = g.wide < 640, side = lying && g.wide >= SIDE.least;
      /* The column at the side of the flat tree: the tree is laid out in what is left of the stage. What follows a
         Submit stands at its head and leaves the card its room; on a narrower stage that panel stands under the
         selection's controls and the tree starts below it. */
      doc.body.classList.toggle("sided", side && name === "select");
      doc.body.classList.toggle("columned", side);
      doc.body.classList.toggle("flat", flatOn);
      const panel = choice ? record(choice.head).panel : null;
      if (panel) panel.style.maxHeight = side && !gateShown(panel) ? Math.max(120, g.tall - whole($("select").offsetHeight) - 250) + "px" : "";
      // The agent's panel stands in the same column: it leaves the card under it and the foot of the page their room
      // (before: its own share of the window, which in a low window reached over the stage line).
      const aid = choice ? record(choice.head).helper : null;
      if (aid) aid.style.maxHeight = side ? Math.max(180, g.tall - whole($("select").offsetHeight) - 250) + "px" : "";
      const head = name === "select" ? whole($("select").offsetHeight) : 0;
      const pad = name === "select" ? {top: g.top + Math.max(narrow ? 60 : 84, head + 10), right: side ? SIDE.edge + SIDE.width : narrow ? 4 : 20, bottom: g.bottom + 14, left: narrow ? 4 : 20}
        : flatOn ? {top: g.top + FLAT_HEAD, right: side ? SIDE.edge + SIDE.width : narrow ? 4 : 20, bottom: g.bottom + Math.max(narrow ? 44 : 52, lineTall + 34), left: narrow ? 4 : 20}
        : {top: g.top + (narrow ? 18 : 30), right: narrow ? 14 : 28, bottom: g.bottom + Math.max(narrow ? 44 : 52, lineTall + 34), left: narrow ? 14 : 28};
      const inset = {top: g.top, right: 0, bottom: g.bottom + (lineTall ? lineTall + 26 : 0), left: 0};
      const key = [name, flatOn ? "flat" : "", empty ? 0 : tree.nodes.length + ":" + (tree.root || ""), record(plan).manifest_sha256 || "",
        next.keep ? [...next.keep].sort().join(",") : "", next.held ? "~" + [...next.held].sort().join(",") : "", next.collapsed ? "=" + [...next.collapsed].sort().join(",") : "",
        next.states ? [...next.states].map(([id, entry]) => id + ":" + entry.state + (entry.gap ? "g" : "") + (entry.live ? "l" : "")).join(",") : "",
        [pad.top, pad.right, pad.bottom, pad.left, inset.bottom, g.wide, g.tall].join(",")].join("|");
      if (key !== skyKey) {
        skyKey = key;
        sky.set({...next, pad, inset, seed: record(plan).manifest_sha256 || record(graph).job_id || view.run_id || "nanolize"});
        // What the layout folded by itself is where the owner's own choice starts from.
        if (lying && !touched && !seeking) folds = new Set(list(sky.state().collapsed));
      }
      doc.body.dataset.scene = name;
      doc.body.dataset.tone = progress.tone;
      // One wave of light for a run that delivered with every kept capability passing; once for a job.
      const job = record(view.job).job_id || "run";
      if (name === "done" && scene.outcome === "ok" && progress.counts.pass > 0 && progress.counts.pass === progress.counts.leaves - whole(progress.counts.kept) && celebrated !== job) {
        celebrated = job;
        sky.celebrate(frozen === null ? undefined : frozen - 1.1);
      }
      if (frozen !== null) sky.frame(frozen);
      // The rows of the run's flat tree end over the line at the foot of the sky, which stays readable; so does
      // the word of how many more rows there are below.
      $("tree").style.bottom = (flatOn && lineTall ? lineTall + 22 : 0) + "px";
      $("more").style.bottom = flatOn && lineTall ? (lineTall + 24) + "px" : "";
      if (lying) place();

      // The notice of a run that waits for its owner.
      const note = service || noticeText(scene, plan, here), box = $("notice");
      box.hidden = !note;
      if (note) {
        const go = h("a", "button", T("Open detailed progress"));
        go.href = "/detail";
        box.className = "ov-notice" + (service ? " lost" : "");
        fillWith(box, h("p", "", note), service ? null : go);
      }
      renderList();
      // The card follows what it speaks of; with nothing in hand it goes, or says what the column at the tree's side is for.
      const spot = cardId != null ? sky.places()[cardId] : null;
      if (spot && spot.shown) showCard(cardId, spot.x, spot.y); else showCard(null);
    }

    /* ---- Asking the service ---- */
    /* The link this page was opened with carries the page's one-time key. Once the service has answered for the
       cookie that link brought, the cookie is what counts, and the key leaves the address (as on the run page):
       a reload is served for the cookie, and an address copied from the bar gives nobody the key. What else the
       address says (?list=1) stays. */
    let keyed = /[?&]key=/.test(record(win.location).search || "");
    function dropKey() {
      if (!keyed) return;
      keyed = false;
      attempt(() => {
        const at = win.location, rest = new URLSearchParams(at.search || "");
        rest.delete("key");
        const query = rest.toString();
        win.history.replaceState(null, "", at.pathname + (query ? "?" + query : "") + (at.hash || ""));
      }, null);
    }
    async function answer(path, headers) {
      try {
        const response = await win.fetch(path, {cache: "no-store", headers: {Accept: "application/json", ...headers}});
        if (response.status === 304) return {same: true};
        if (!response.ok) return {value: null};
        const value = await response.json();
        return {value: value && typeof value === "object" ? value : null};
      } catch (error) { return {value: null}; }
    }
    /* The plan and the function graph. The plan is asked for until there is one, again when a job appears (it
       is then the job's, with the submitted selection), and now and then while a review is open; the graph
       once a job exists, by the version of the page's copy. An answer that fails keeps the copy the page has. */
    let asked = 0;
    async function others(all) {
      asked += 1;
      const job = record(view).job, has = record(plan).available === true;
      const wantPlan = all || !has || (job && plan.phase !== "job") || (!job && asked % 15 === 0);
      const wantGraph = all || Boolean(job) || record(graph).available === true;
      const [nextPlan, nextGraph] = await Promise.all([wantPlan ? answer("/api/plan") : null,
        wantGraph ? answer("/api/graph", !all && version ? {"If-None-Match": '"' + version + '"'} : {}) : null]);
      if (nextPlan && nextPlan.value && (nextPlan.value.available === true || !has || all)) {
        // The same plan asked again keeps the copy in hand: a selection in the making is made over it.
        const same = has && nextPlan.value.available === true && JSON.stringify(nextPlan.value) === JSON.stringify(plan);
        if (!same) plan = nextPlan.value;
      }
      if (nextGraph && nextGraph.value) { graph = nextGraph.value; version = graph.version != null ? String(graph.version) : null; }
      else if (nextGraph && !nextGraph.same && all) { graph = null; version = null; }
    }
    async function poll() {
      if (stopped) return;
      const mine = ++generation, all = force;
      force = false;
      try {
        const response = await win.fetch("/api/run", {cache: "no-store", headers: {Accept: "application/json"}});
        if (response.status === 401) {
          // The page's service was started again and takes only the cookie it gives now (as on the run page).
          stopped = true;
          service = D.T("This page's service was started again. Open the link nanolize gave for this run once more. The run itself is unaffected.");
          const box = $("notice");
          box.hidden = false; box.className = "ov-notice lost"; box.replaceChildren(h("p", "", service));
          return;
        }
        if (!response.ok) throw new Error("HTTP " + response.status);
        const next = await response.json();
        dropKey();
        if (mine !== generation) return;
        if (view && next && next.run_id !== view.run_id) last = null;
        view = next && typeof next === "object" ? next : null;
        failures = 0; service = "";
        if (view) { await others(all); if (mine !== generation) return; draw(); }
      } catch (error) {
        if (mine !== generation) return;
        failures += 1;
        if (failures > 2) {
          service = D.T("The dashboard service is not responding. The run itself is unaffected.");
          const box = $("notice");
          box.hidden = false; box.className = "ov-notice lost"; box.replaceChildren(h("p", "", service));
        }
      }
      timer = win.setTimeout(poll, view && record(view.model).terminal ? 30000 : 1000);
    }
    // A window that changes its size changes the bars and the room between them: the scene is fitted again.
    if (typeof win.addEventListener === "function") win.addEventListener("resize", () => { if (view) { skyKey = ""; draw(); } });

    // The names of stages and tools (run_flow.catalog) do not change while the page is open.
    answer("/api/catalog").then(found => {
      catalog = found.value;
      if (catalog && typeof D.useCatalog === "function") attempt(() => D.useCatalog(catalog, m.flow ? m.flow.T : undefined));
      if (view) draw();
    });
    poll();
    return {stop: () => { stopped = true; generation += 1; win.clearTimeout(timer); win.clearTimeout(openingTimer); if (watched) attempt(() => watched.disconnect(), null); if (controller) controller.destroy(); sky.destroy(); },
      // Asks for everything again and draws it; the bar starts from what the records say (a replay may go back).
      refresh: () => { force = true; last = null; win.clearTimeout(timer); return poll(); },
      state: () => ({scene: shown, progress: last, choice, listOpen, flat: flatOn})};
  }

  return {ZH, OPENING_MS, STATE_WORDS, KEPT_WHY, EXECUTION_WORDS, EXECUTION_PARTS, GATE_WORDS, GATE_TAIL, PLAN_NOTES, STAGE_TITLES, setLocale, T, plannerPlan, selectable, chooser, gateOf, notesOf,
    lockWords, barWords, sceneLine, nowText, nowSince, noticeText, cardOf, plannedStates, start};
});
