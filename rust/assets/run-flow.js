// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* The run's flow, drawn from run_flow.build (view.flow) and run_flow.catalog (/api/catalog).
   Nothing here knows which stages, actors, layers or tools exist: the catalog names them, the flow
   says what happened. Pure functions (layout, sentence, lanes, hierarchy, feed, budgets) are
   exported for tests; the browser part builds DOM nodes with textContent only. */
(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.NanolizeRunFlow = api;
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  const LOCALES = ["en", "zh-CN"];
  const ZH = {
    // actors (run_flow.ACTORS) and what each does
    "Owner": "Owner", "Host agent": "Host agent", "Controller": "Controller", "Fixed order": "固定顺序",
    "Job worker": "Job worker", "Author": "Author", "Test agents": "测试 agent", "Verifier": "验证方",
    "Chooses the scope, authorizes, answers, adds budget": "选范围、授权、回答问题、追加预算",
    "Maps the repository and prepares the review": "梳理仓库并准备 review",
    "Chooses the job's tool calls, round by round": "一轮一轮地选择 job 的工具调用",
    "The repair policy's step when no agent chooses": "没有 agent 选择时，修复策略给出的那一步",
    "Runs each tool and keeps the job's records": "执行每个工具并保存 job 的记录",
    "Writes the implementation from the contract": "按契约写出实现",
    "Design leaf tests": "设计 leaf 测试",
    "Runs the owner's checks and compares with the original": "运行 owner 的检查并与原始比对",
    // layers (run_flow.LAYERS): what each is, and how work reaches it from the layer above
    "People": "人", "Configure, authorize, decide": "配置、授权、拍板",
    "Entry agent": "入口 agent", "Helps choose the scope": "帮人选范围",
    "starts a run": "发起一次运行",
    "Orchestration": "编排", "Decides the job's next step": "决定 job 的下一步",
    "Submit & start creates the job": "Submit & start 创建 job",
    "Job tools": "Job tools", "Run each step, keep the records": "执行每一步并保存记录",
    "tool calls, each with a receipt": "逐个调用工具，每个都有回执",
    "Called by a tool": "被工具调用", "Each does one thing": "各干一件事",
    "starts a session or runs the checks": "启动会话或运行检查",
    "Layer {n}": "第 {n} 层", "waits for the owner": "等 owner 处理", "waits for Submit": "等 owner 提交",
    "Work passes down from layer to layer; the moving line is the hand-over in flight.":
      "工作自上而下逐层交接；流动的线是此刻正在进行的交接。",
    // milestones (run_flow._milestones)
    "Repository mapped": "仓库已梳理", "Scope submitted": "范围已提交", "Contract sealed": "契约已封存",
    "First candidate": "首个候选", "Behavior accepted": "行为已验收", "Delivered": "已交付",
    // lane and step states
    "working": "进行中", "needs you": "等你处理", "waiting": "等待中", "idle": "空闲", "away": "不在场", "not yet": "尚未参与",
    "not in this run": "不参与本次运行",
    "done": "完成", "running": "运行中", "queued": "排队中", "blocked": "被拒", "failed": "失败", "skipped": "跳过",
    "interrupted": "中断", "active": "进行中", "pending": "未开始", "looped": "还会再来", "paused": "已暂停", "gap": "有缺口",
    "notrun": "未运行", "stopped": "已取消", "unknown": "未报告",
    // the Now line
    "The host agent is mapping the repository": "host agent 正在梳理仓库",
    "The host agent is mapping the repository: {step}": "host agent 正在梳理仓库：{step}",
    "Waiting for the host agent": "等待 host agent",
    "Waiting for you: choose the scope below, then press Submit & start": "等你处理：在下方选择范围，然后点 Submit & start",
    "The job is queued": "job 正在排队",
    "The job's record cannot be read right now ({status})": "暂时读不到 job 的记录（{status}）",
    "The controller is choosing the calls of round {n}": "controller 正在选择第 {n} 轮的调用",
    "The author is writing: {what}": "author 正在写代码：{what}",
    "The verifier is working: {tool}": "验证方正在工作：{tool}",
    "The test agents are working: {tool}": "测试 agent 正在工作：{tool}",
    "The job worker is working: {tool}": "job worker 正在工作：{tool}",
    "The job worker is working": "job worker 正在工作", "Last recorded step: {step}": "最近记录的步骤：{step}", "implement": "实现",
    // What the page calls the job's tools, the discovery steps and what each stage is for (run_flow.py).
    "Create the workspace": "创建工作区", "Prepare the environment": "准备环境",
    "Capture the original baseline": "采集原版基线", "Design missing tests": "设计缺少的测试", "Seal the contract": "封存契约",
    "Settle what cannot be verified": "处理本机没法验证的功能",
    "Save a diagnostic contract": "保存诊断契约", "Request a revision": "请求修订",
    "Author call": "调用 author", "Save the candidate": "保存候选版本",
    "Restore a candidate": "恢复候选版本", "Merge candidate parts": "合并候选版本的部分文件",
    "Select the candidate to deliver": "选定要交付的候选版本", "List a candidate's files": "列出候选版本的文件",
    "Compare two candidates": "比较两个候选版本", "Create an implementation workspace": "创建实现工作区",
    "Call authors in parallel": "并行调用 author", "Read the workspaces": "读取工作区状态",
    "Save a workspace's candidate": "保存工作区的候选版本", "Run the checks": "运行检查", "Compare with the original": "与原版比较",
    "Import the draft job's code": "导入草稿作业的代码", "End the draft job": "结束草稿作业",
    "Check installation": "检查安装", "Compare performance": "与原版比较性能", "Time the checks": "测量检查耗时",
    "Read the coverage audit": "读取覆盖审计", "Measure the code": "测量代码规模", "Evaluate acceptance": "评估验收", "Deliver": "交付",
    "Record an open question": "记录未决问题", "Ask the owner": "向 owner 提问", "Flag a check": "标记一项检查",
    "Read the run state": "读取运行状态",
    "Read an operation": "读取一次操作", "Read the operation history": "读取操作历史", "Read the feedback history": "读取反馈历史",
    "Read the knowledge": "读取知识", "Cancel an operation": "取消一次操作",
    "Test environment": "测试环境", "Static evidence": "静态证据", "Structure index": "结构索引", "Capability map": "能力图",
    "Behavior knowledge": "行为知识", "Bind to the index": "绑定到索引", "Scope plan": "范围规划", "Readiness audit": "就绪审计", "Prerequisites": "前置条件",
    "The host agent maps the repository and what tests it": "host agent 梳理仓库以及测试它的内容",
    "The owner chooses what the rewrite keeps": "owner 选择重写要保留的内容",
    "The original's behavior is recorded as the contract": "把原版的行为记录为契约",
    "Authors write the new code from the contract": "author 按契约编写新代码",
    "The new code is compared with the original and repaired": "把新代码与原版比较并修复",
    "The accepted candidate is handed over": "交付通过验收的候选版本",
    "The job waits for its owner: {reason}": "job 在等 owner：{reason}",
    "The run has ended: {status}": "运行已结束：{status}",
    "chosen by the controller in round {n}": "由 controller 在第 {n} 轮选择",
    "the fixed order's step": "固定顺序给出的步骤", "called by the owner": "由 owner 调用",
    "Next in this batch: {tools}": "本批接下来：{tools}",
    "The controller's questions do not pause this job: they are recorded and it goes on": "controller 的提问不会暂停这个作业：只记录，作业继续",
    // flow map
    "Lap {n}": "第 {n} 圈", "back to {stage}": "回到 {stage}", "repair": "修复", "optimize": "优化", "reviewer": "审查", "restore": "恢复候选",
    "merge": "合并候选", "re-freeze": "重新冻结", "parallel authors": "并行 author", "review": "评审", "rewrite": "重写",
    "{n} visits": "到过 {n} 次","planned": "计划中", "+{n} more": "还有 {n} 个",
    "{n} lookups": "{n} 次查询", "1 lookup": "1 次查询", "1 step not configured": "1 个步骤未配置", "{n} steps not configured": "{n} 个步骤未配置", "Show {n} earlier laps": "显示更早的 {n} 圈",
    "Round {n}": "第 {n} 轮", "fixed order": "固定顺序", "owner": "owner", "host agent": "host agent",
    "Nothing has happened yet.": "还没有发生任何事情。",
    "{n} earlier steps are not shown": "更早的 {n} 步未显示",
    // step words
    "screen": "筛查","background": "后台", "inferred from the job's phase": "由 job 的 phase 推断",
    "Worker started": "worker 启动", "Worker resumed": "worker 续跑", "Submitted the scope": "提交了范围",
    "The host agent is working: {step}": "host agent 正在工作：{step}", "Submitted the scope for the owner": "按 owner 的授权提交了范围", "Submitting the scope for the owner": "正在按 owner 的授权提交范围",
    "Waiting for Submit": "等待提交", "Review service": "Review 服务", "Authorized a revision": "授权了一份修订",
    "Round {n}: {tools}": "第 {n} 轮：{tools}", "Round {n}: choosing": "第 {n} 轮：选择中",
    "Round {n}: no usable answer ({outcome})": "第 {n} 轮：没有可用的回答（{outcome}）",
    "advice: {action}": "建议：{action}", "followed": "已采纳", "not followed": "未采纳", "corrected once": "纠正过一次",
    "{n} tokens": "{n} tokens", "{n} s": "{n} 秒", "{n} min": "{n} 分钟",
    // agents and budgets
    "Agents": "Agents", "Progress": "进度", "Activity": "活动",
    "Go to the selection ↓": "前往选择页面 ↓", "Delivery details ↓": "查看交付详情 ↓", "Nobody is working now": "现在没有角色在工作",
    "Show only who is working": "只显示正在工作的角色", "Show all {n} agents in their layers": "按层级显示全部 {n} 个角色",
    "Show every step": "显示每一步", "Hide the steps": "收起步骤列表",
    "{n} steps": "{n} 步", "1 step": "1 步", "no step yet": "还没有动作",
    "Controller rounds": "Controller 轮数", "Author calls": "Author 调用", "Tokens": "Tokens", "Run time": "运行时间",
    "Tool calls": "工具调用", "{used} of {limit}": "{used} / {limit}", "{used} · no limit": "{used} · 无上限",
    "{time} left of {limit}": "剩 {time}，上限 {limit}", "limit {limit}": "上限 {limit}", "ended": "已结束",
    "All": "全部", "Decisions": "决策", "Tools": "工具", "Events": "事件", "No events yet.": "暂无事件。",
    "Optimization rounds": "优化轮数", "{n} left": "还剩 {n}", "none is made for size alone": "不会只为缩小体积而优化",
    // conditions, receipts and delegation to the mainline (run_flow: when, follow)
    "not triggered": "未触发", "if call {n} ended {outcomes}": "仅当第 {n} 个调用的结果是 {outcomes}",
    "would be {status}": "交付的话会是 {status}", "best reachable": "尽力可达", "no failures": "没有失败", "succeeded": "成功",
    "mainline": "主线", "Round {n} · mainline": "第 {n} 轮 · 主线", "Mainline": "主线", "the mainline's step": "主线给出的步骤",
    // a pair's draft job, drawn beside its main job, and a parallel group's authors, drawn one under the other
    "Draft job": "草稿作业", "Writes the first implementation while the main job freezes the contract": "主作业冻结契约的同时，由它写第一版实现",
    "The draft job is writing the first implementation: {step}": "草稿作业正在写第一版实现：{step}",
    "The draft job is writing the first implementation": "草稿作业正在写第一版实现", "The draft job is queued": "草稿作业正在排队",
    "The draft job's first implementation is ready": "草稿作业的第一版实现已写完",
    "The main job imports it once its contract is sealed": "主作业封存契约后导入它",
    "The draft job's record cannot be read right now": "暂时读不到草稿作业的记录",
    "The draft job has stopped: {status}": "草稿作业已停止：{status}",
    "Without its files the main job writes the first implementation itself": "拿不到它的文件时，主作业自己写第一版实现",
    "{active} of {total} authors writing": "{total} 个 author 中 {active} 个正在写",
    // in parallel mode a draft job goes on after its first implementation: it compares and repairs until the main job seals
    "The draft job is comparing and repairing its first implementation: {step}": "草稿作业正在对比并修复它的第一版实现：{step}",
    "The draft job is comparing and repairing its first implementation": "草稿作业正在对比并修复它的第一版实现",
    "until the main job seals its contract": "到主作业封存契约为止",
    "the main job has sealed its contract and waits for the draft job to end": "主作业已封存契约，正在等草稿作业结束",
    "Writes the first implementation while the main job freezes the contract, then compares and repairs it until the main job seals (parallel mode); the main job compares what it imports itself":
      "主作业冻结契约的同时，由它写第一版实现；并行模式下它接着对比并修复，到主作业封存为止；主作业导入后自己再对比",
    "hand-over": "交出草稿", "1 round": "1 轮", "{n} rounds": "{n} 轮", "1 author call": "1 次 author 调用", "{n} author calls": "{n} 次 author 调用",
    "{tokens} author tokens": "author 用了 {tokens} token", "{tokens} controller tokens": "controller 用了 {tokens} token",
    "version {n}": "版本 {n}", "request {n}": "请求 {n}",
    "Steps of the mainline that round {n} delegated to it (follow)": "第 {n} 轮委托给主线走的步骤（follow）",
    "Round {n}: the mainline up to {stage}": "第 {n} 轮：主线走到 {stage}",
    "Round {n}: {tools}, then the mainline up to {stage}": "第 {n} 轮：{tools}，然后主线走到 {stage}",
    "the mainline's step, delegated by the controller in round {n}": "主线的步骤，controller 在第 {n} 轮委托",
    "{n} of at most {max} steps of the mainline": "主线走了 {n} 步，最多 {max} 步",
    "stopped: {why}": "停下：{why}", "still delegating": "仍在委托中",
    "the owner acted": "owner 做了操作", "the job was resumed, and a resumed job asks the controller again": "job 已续跑，续跑后会重新询问 controller",
    "it took {n} steps, as many as it may": "已走满 {n} 步",
    "{tool} ended {word}, which the mainline does not go on from": "{tool} 的结果是 {word}，主线不会接着走",
    "the mainline stops here": "主线在这里停止", "the mainline's next step, {tool}, is past {stage}": "主线的下一步 {tool} 超出了 {stage}",
    "the advice decides {action}, which is the controller's to choose": "建议的下一步是 {action}，这要由 controller 决定",
    "the controller was asked again": "重新询问了 controller", "the job ended ({status})": "job 已结束（{status}）",
    "the controller was not asked again ({outcome})": "没有再询问 controller（{outcome}）",
    "its batch did not run to its end ({tool}: {word})": "这一批没有走到底（{tool}：{word}）",
    "the job waits for its owner": "job 在等 owner",
    "{tokens} tokens": "{tokens} token", "{percent}% of the original": "为原版的 {percent}%", "size target {status}": "规模目标 {status}",
    "{n} unverified: {why}": "{n} 项未验证：{why}", "timed: {checks}": "耗时：{checks}", "1 session": "1 个会话", "{n} sessions": "{n} 个会话",
    "not completed: {how}": "未完成：{how}", "no usable oracle": "不能作为行为基准", "a usable oracle": "可以作为行为基准",
    "1 leaf without a valid test": "1 个叶节点没有有效测试", "{n} leaves without a valid test": "{n} 个叶节点没有有效测试",
    "1 file committed": "提交了 1 个文件", "{n} files committed": "提交了 {n} 个文件", "baseline to be captured again": "基线待重新采集",
    "1 designed file dropped": "丢弃了 1 个设计出的文件", "{n} designed files dropped": "丢弃了 {n} 个设计出的文件",
    "the original changed": "原版发生了变化", "they broke a check of the project": "它们让项目自己的一项检查失败了",
    "their own checks did not pass in the capture, or not the same way in every run": "它们自己的检查在这次采集中没有通过，或者各次运行的结果不一样",
    "designed tests that stay: {n}": "留下的设计出的测试：{n}", "{what}: {why}": "{what}：{why}", "; ": "；",
    "1 file not measured into the fingerprint": "1 个文件没有计入指纹", "{n} files not measured into the fingerprint": "{n} 个文件没有计入指纹",
    "1 cap on the delivery": "交付有 1 个上限", "{n} caps on the delivery": "交付有 {n} 个上限",
    "the named checks passed": "所选的检查都通过了", "on {id}": "在 {id} 上", "1 author": "1 个 author", "{n} authors": "{n} 个 author",
    "{n} authors are writing in parallel, each in a workspace of its own": "{n} 个 author 正在各自的工作区里并行编写",
    // parallel mode (run_parallel_agents): a group's step, its authors at work at once, the layers, the settings
    "Run a parallel group": "运行一个并行组", "split": "拆分", "speculate": "投机", "redone": "重做",
    "from {id}": "基于 {id}", "1 conflict": "1 处冲突", "{n} conflicts": "{n} 处冲突",
    "rerun: request {list}": "需重做：请求 {list}", "1 removed file kept": "1 个被删除的文件已保留", "{n} removed files kept": "{n} 个被删除的文件已保留",
    "versions: {ids}": "版本：{ids}", "given back: no session counted": "已退还：没有会话计入",
    "redone after a conflict: request {n} of {group}": "冲突后重做：{group} 的第 {n} 个请求",
    "layer {n} of {of}": "第 {n} 层，共 {of} 层", "layers {list} of {of}": "第 {list} 层，共 {of} 层",
    "{active} of {total} authors of a parallel group are writing at once, each in a workspace of its own":
      "并行组的 {total} 个 author 中有 {active} 个正在同时编写，各在自己的工作区里",
    "{n} not started yet": "{n} 个还没开始",
    "A parallel group of {n} authors is starting, each in a workspace of its own": "一个由 {n} 个 author 组成的并行组正在开始，各在自己的工作区里",
    "The parallel group's authors have ended: their drafts are saved and merged": "并行组的 author 都已结束：正在保存并合并它们的草稿",
    "The parallel group's authors have ended: their drafts are saved": "并行组的 author 都已结束：正在保存它们的草稿",
    "A parallel group of {n} authors is writing, each in a workspace of its own": "一个由 {n} 个 author 组成的并行组正在编写，各在自己的工作区里",
    "{active} of {total} working": "{total} 个中 {active} 个在工作",
    "First implementation by layers": "按层写第一版实现",
    "Parallel mode": "并行模式", "{n} authors at once": "同时最多 {n} 个 author", "speculate ≤ {n}": "投机最多 {n} 个版本",
    "1 group": "1 个并行组", "{n} groups": "{n} 个并行组", "{n} speculating": "其中 {n} 个投机",
    "Concurrency": "并发数", "{n} knockouts": "{n} 路敲除",
    "{n} checks": "{n} 项检查", "unset ones widened": "未设置的已加宽",
    // sessions that work at the same time (stepSessions): a group's authors, a test design's designers
    "Main job": "主作业", "round {n}": "第 {n} 轮", "batch {n}": "第 {n} 批", "+{n} more sessions": "还有 {n} 个会话",
    "writing": "正在编写", "designing tests": "正在设计测试", "repairing": "正在修复", "optimizing": "正在优化", "reviewing": "正在评审",
    "not started yet": "还没开始", "completed": "已完成", "did not return": "没有返回", "not completed": "未完成",
    "{active} of {total} designers are writing tests at once, one a leaf": "正在设计测试：{total} 个会话中 {active} 个进行中，一个叶节点一个会话",
    "Your answer": "你的回答", "Send the answer": "提交回答", "More counts and settings": "更多计数与设置",
    "1 step done": "1 步完成", "{n} steps done": "{n} 步完成", "{n} skipped": "{n} 步跳过", "Show fewer": "收起",
    // how far the checks of a comparison are (checksProgress)
    "{done} / {total} checks": "{done} / {total} 项检查", "{total} checks": "{total} 项检查", "up to {n} at once": "最多同时 {n} 项",
    "one at a time": "一次一项", "on a compute node": "在计算节点上",
  };
  let locale = "en";
  function setLocale(value) { locale = LOCALES.includes(value) ? value : "en"; return locale; }
  function T(template, values) {
    const chosen = locale === "zh-CN" && Object.hasOwn(ZH, template) ? ZH[template] : template;
    return values ? chosen.replace(/\{(\w+)\}/g, (slot, key) => Object.hasOwn(values, key) ? String(values[key]) : slot) : chosen;
  }
  const words = value => String(value ?? "").replaceAll("_", " ");
  const count = (n, one, many) => n === 1 ? T(one) : T(many, {n});
  // What a stage is called in a sentence: its catalog title, in the page's language once mount() has the
  // page's translation of stage titles (hooks.stageTitle); as the catalog titles it before.
  let stageWords = title => title;
  // What an advice's next step is called: the page's own name for an author mode or an action once
  // mount() has it (hooks.adviceName), so that a round reads one way wherever the page names its
  // advice, in the page's language; the advice's id in words before.
  let adviceWords = words;
  // What an enum value of a record is called (an outcome, a status): the page's own word for it once mount() has
  // the page's table (hooks.enumWord), so that a Chinese page does not say "regressed" or "completed with gaps";
  // the value in words where the page has none, and before.
  let enumWords = words;
  const HOST_FOLD = 3;  // a finished stage of the host agent with this many steps or more is drawn as one line
  const seconds = value => value == null ? "" : value >= 120 ? T("{n} min", {n: Math.round(value / 60)}) : T("{n} s", {n: value < 10 ? Math.round(value * 10) / 10 : Math.round(value)});
  const LANE_STATE = {active: "working", attention: "needs you", waiting: "waiting", idle: "idle", away: "away", pending: "not yet", off: "not in this run"};

  /* Names from the catalog; an id the catalog does not know is shown as it is. A tool has the few
     words the page calls it by (`title`); a discovery step the host agent reports by id has its name. */
  function names(catalog) {
    const list = value => Array.isArray(value) ? value : [];  // a catalog that did not load names nothing
    const stages = new Map(list(catalog?.stages).map((stage, index) => [stage.id, {...stage, index}]));
    const actors = new Map(list(catalog?.actors).map(actor => [actor.id, actor]));
    const layers = list(catalog?.layers).filter(layer => layer && layer.id);
    const tools = catalog?.tools || {}, hostSteps = catalog?.host_steps || {};
    return {
      stage: id => stages.get(id) || {id, title: words(id), role: "other", does: "", index: stages.size},
      actor: id => actors.get(id) || {id, title: words(id), kind: "code", does: ""},
      tool: name => ({stage: null, actor: "worker", moves: false, query: false, summary: "", ...(Object.hasOwn(tools, name) ? tools[name] : {}),
        title: Object.hasOwn(tools, name) && tools[name].title ? T(tools[name].title) : String(name ?? "")}),
      hostStep: id => Object.hasOwn(hostSteps, id) ? T(hostSteps[id]) : null,
      stages: [...stages.values()], actors: [...actors.values()], layers};
  }

  /* What a step is called: a tool by what the page calls it (`name`: names(catalog); without it,
     by its id) and the one word that tells its calls apart (an author call's role, a screen, what a
     delivery requires, a flagged check's alias, what a parallel group does with what its authors
     wrote, and an author call that wrote a split's request again); a discovery step by its name. A
     round that delegated to the mainline says how far it let the mainline go. */
  function stepLabel(step, name) {
    const called = tool => name ? name.tool(tool).title : tool;
    if (step.kind === "tool") {
      const detail = step.detail || {};
      const extra = step.tool === "run_agent" ? detail.role : step.tool === "compare_behavior" && detail.check_names != null ? "screen"
        : detail.scope === "targeted" ? "screen" : step.tool === "deliver" && detail.require && detail.require !== "any" ? detail.require
        : step.tool === "run_parallel_agents" ? detail.group : null;
      // Authors called together in workspaces, or in a parallel group: one call, several authors.
      const authors = ["run_workspace_agents", "run_parallel_agents"].includes(step.tool) && detail.requests
        ? " · " + count(detail.requests, "1 author", "{n} authors") : "";
      return called(step.tool) + (extra ? " · " + T(words(extra)) : "") + authors + (detail.redoes ? " · " + T("redone") : "")
        + (step.tool === "flag_check" && detail.check ? " · " + detail.check : "");
    }
    if (step.kind === "round") {
      if (step.state === "active") return T("Round {n}: choosing", {n: step.round ?? "?"});
      if (step.outcome !== "applied") return T("Round {n}: no usable answer ({outcome})", {n: step.round ?? "?", outcome: enumWords(step.outcome)});
      const tools = (step.tools || []).map(called).join(", "), follow = step.follow;
      if (!follow) return T("Round {n}: {tools}", {n: step.round ?? "?", tools});
      const stage = stageWords(name ? name.stage(follow.until).title : words(follow.until));
      return tools ? T("Round {n}: {tools}, then the mainline up to {stage}", {n: step.round ?? "?", tools, stage})
        : T("Round {n}: the mainline up to {stage}", {n: step.round ?? "?", stage});
    }
    if (step.kind === "session") return step.name === "resume" ? T("Worker resumed") : T("Worker started");
    // An unattended run's Submit is the host agent's own step, made with the owner's authorization.
    if (step.kind === "owner" && step.name === "submit" && step.unattended)
      return step.state === "done" ? T("Submitted the scope for the owner") : T("Submitting the scope for the owner");
    if (step.kind === "owner") return step.name === "submit" ? (step.state === "done" ? T("Submitted the scope") : T("Waiting for Submit"))
      : step.name === "authorize" ? T("Authorized a revision") : words(step.name);
    if (step.name === "review") return T("Review service");
    return (name && step.name && name.hostStep(step.name)) || step.label || words(step.name);
  }

  /* How a step's dot looks, which is what the legend explains: good, bad, warn, running, planned,
     skipped, untriggered or neutral. The reading of the dot's styles (.fdot in run-flow.css), for the
     steps a flow draws. A call whose condition was not met (its receipt not_triggered) is the answer's
     branch that was not taken: neither a call the batch skipped after a failure nor a failure. */
  function stepLook(step) {
    const state = step.state, tone = step.tone || "neutral";
    if (state === "active") return "running";
    if (state === "queued" || state === "pending") return "planned";
    if (state === "failed" || state === "stopped") return "bad";
    if (state === "blocked" || state === "interrupted") return "warn";
    if (state === "skipped") return step.status === "not_triggered" ? "untriggered" : tone === "warn" ? "warn" : "skipped";
    return state !== "done" || tone === "neutral" ? "neutral" : tone === "bad" ? "bad" : tone === "warn" ? "warn" : "good";
  }

  /* What takes a job's step when no agent chooses it (a step's by: policy), by the job's strategy
     (flow.strategy): a controller job's mainline, which freezes, writes the first implementation and
     compares it before the controller is first asked; a fixed job's fixed order. */
  const policyWord = strategy => strategy === "controller" ? T("mainline") : T("fixed order");

  /* Who chose a step, in a few words: the round, and for a step of the mainline it delegated, that it is the mainline's. */
  function chosenBy(step, strategy) {
    return step.by === "controller" && step.round != null ? (step.follow != null ? T("Round {n} · mainline", {n: step.round}) : T("Round {n}", {n: step.round}))
      : step.by === "policy" ? policyWord(strategy) : step.by === "owner" ? T("owner") : step.by === "host" ? T("host agent") : words(step.by);
  }

  /* The author sessions of a parallel group (step.detail.authors, run_flow._authors) as the group's step
     draws them, one under the other since they work at the same time: each by the scope it writes (a
     speculating group's by its version, a request that names capabilities by its number) and how its dot
     looks: running, planned while it waits for a free slot, good or bad once it ended, skipped when the
     group stopped before it returned. */
  function groupAuthors(step) {
    const detail = (step && step.detail) || {};
    return (detail.authors || []).map((author, index) => ({
      label: detail.group === "speculate" ? T("version {n}", {n: index + 1}) : author.scope || T("request {n}", {n: index + 1}),
      look: author.state === "running" ? "running" : author.state === "waiting" ? "planned"
        : author.state !== "ended" ? "skipped" : author.status === "completed" ? "good" : "bad"}));
  }

  /* The sessions that work at the same time inside one step, as the flow lists them one under the other: a
     parallel group's authors (groupAuthors), each by the scope it writes, and a test design's designers
     (step.detail.designers, run_flow._designers), each by the leaf it designs tests for (and its batch,
     where a leaf has several). ``look``: how its dot looks, as groupAuthors reads it; ``capabilities``: the
     capability ids it works on, which the function graph marks; ``round``: a designer's round (null for
     an author); ``work``: what it does (an author's role, or design). */
  function stepSessions(step) {
    const detail = (step && step.detail) || {};
    const authors = groupAuthors(step).map((author, index) => ({...author, state: detail.authors[index].state,
      capabilities: detail.authors[index].capabilities || [], round: null, work: detail.role || "implement"}));
    if (authors.length) return authors;
    return (detail.designers || []).map(item => ({label: item.leaf + (item.batch > 1 ? " · " + T("batch {n}", {n: item.batch}) : ""),
      look: item.state === "running" ? "running" : item.state !== "ended" ? "skipped" : item.status === "completed" ? "good" : "bad",
      state: item.state, capabilities: [item.leaf], round: item.round ?? null, work: "design"}));
  }

  /* The sessions of a step that the flow lists under it: all of a parallel group's, and of a test design those
     of its newest round (``round``; null for a group). More than ``limit``: those that run or wait first, in
     their own order, and the rest counted (``more``). */
  function listedSessions(step, limit = 6) {
    const rows = stepSessions(step), rounds = rows.map(row => row.round).filter(value => value != null);
    const round = rounds.length ? Math.max(...rounds) : null, mine = rows.filter(row => row.round === round);
    const rank = row => row.look === "running" ? 0 : row.look === "planned" ? 1 : 2;
    const shown = mine.length > limit
      ? mine.map((row, index) => [row, index]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).slice(0, limit).map(([row]) => row) : mine;
    return {rows: shown, more: mine.length - shown.length, round: new Set(rounds).size > 1 ? round : null};
  }

  /* How far the checks of the comparison that runs are (view.job.step_progress.checks, written by the step
     itself: job_tools.verify._counting), for the line under its step: how many have their result of how many,
     the share of them, and how many may run beside each other now, in words. On a compute node only the
     batch's size is known. null for a step that is not the one that reports, or reports no checks. */
  function checksProgress(progress, step) {
    const checks = progress && step && step.kind === "tool" && step.state === "active" && progress.tool === step.tool ? progress.checks : null;
    if (!checks || checks.total == null) return null;
    const node = checks.place === "compute_node", done = Math.min(checks.done ?? 0, checks.total);
    const beside = checks.at_once > 1 ? T("up to {n} at once", {n: checks.at_once}) : checks.at_once === 1 ? T("one at a time") : "";
    return {done: node ? null : done, total: checks.total, ratio: node || !checks.total ? null : done / checks.total,
      text: [node ? T("{total} checks", {total: checks.total}) : T("{done} / {total} checks", {done, total: checks.total}),
        node ? T("on a compute node") : "", beside].filter(Boolean).join(" · ")};
  }

  /* What a session is doing or how it ended, in a word: for its row's tooltip and for the function graph's mark. */
  function sessionWord(row) {
    if (row.look === "running") return row.work === "design" ? T("designing tests") : row.work === "repair" ? T("repairing")
      : row.work === "optimize" ? T("optimizing") : row.work === "reviewer" ? T("reviewing") : T("writing");
    return row.look === "planned" ? T("not started yet") : row.look === "good" ? T("completed") : row.look === "bad" ? T("not completed") : T("did not return");
  }

  /* The capabilities somebody works on right now, by id, for the function graph: every capability of a
     session of a step that runs, in the run's own job or in a pair's draft job, with how the session looks
     (running, planned, good, bad, skipped), what it does (``work``) and whose job it is. Of a design that
     is in a later round, a leaf's newest session counts; a capability two sessions name has one mark for
     each. Nothing once no step with sessions runs: the graph then shows what the records say. */
  function liveLeaves(view) {
    const found = new Map();
    const add = (steps, job) => {
      for (const step of steps || []) {
        if (step.kind !== "tool" || step.state !== "active") continue;
        const newest = new Map();  // capability -> its newest session of this step
        // A call of one author has no sessions to list under its step, and works on capabilities all the same:
        // those its step says it writes (detail.writes) are marked as a group's are.
        const detail = step.detail || {}, sessions = stepSessions(step);
        const alone = !sessions.length && step.tool === "run_agent" && Array.isArray(detail.writes)
          ? [{look: "running", capabilities: detail.writes.filter(id => typeof id === "string"), round: null, work: detail.role || "implement"}] : [];
        for (const row of [...sessions, ...alone]) for (const id of row.capabilities) {
          const before = newest.get(id);
          if (!before || (row.round ?? 0) >= (before.round ?? 0)) newest.set(id, row);
        }
        // In a pair the mark says whose session it is: the draft job's authors write while the main job's designers do.
        for (const [id, row] of newest) found.set(id, [...(found.get(id) || []),
          {look: row.look, work: row.work, job, word: (job === "draft" ? T("Draft job") + " · " : "") + sessionWord(row)}]);
      }
    };
    add((view.flow || {}).steps, "main");
    add((view.draft || {}).steps, "draft");
    return found;
  }

  /* The condition a call ran on (run_flow.condition), in words: the earlier call of its answer and the outcome words it runs after. */
  function conditionText(when) {
    return when ? T("if call {n} ended {outcomes}", {n: when.call ?? "?", outcomes: (when.outcome || []).map(words).join(" / ") || "?"}) : "";
  }

  /* Why a round's delegation to the mainline stopped (run_flow.delegations: stopped), in words; "" while it goes on. */
  function stopText(stopped, until, name) {
    if (!stopped) return "";
    const tool = id => name ? name.tool(id).title : words(id);
    const stage = id => stageWords(name ? name.stage(id).title : words(id));
    switch (stopped.reason) {
      case "cut": return T("its batch did not run to its end ({tool}: {word})", {tool: tool(stopped.tool), word: enumWords(stopped.word)});
      case "owner": return T("the owner acted");
      case "resumed": return T("the job was resumed, and a resumed job asks the controller again");
      case "steps": return T("it took {n} steps, as many as it may", {n: stopped.steps ?? "?"});
      case "outcome": return T("{tool} ended {word}, which the mainline does not go on from", {tool: tool(stopped.tool), word: enumWords(stopped.word)});
      case "stop": return T("the mainline stops here");
      case "stage": return T("the mainline's next step, {tool}, is past {stage}", {tool: tool(stopped.tool), stage: stage(until)});
      case "decision": return T("the advice decides {action}, which is the controller's to choose", {action: adviceWords(stopped.action)});
      case "asked": return T("the controller was asked again");
      case "not_asked": return T("the controller was not asked again ({outcome})", {outcome: enumWords(stopped.outcome)});
      case "ended": return T("the job ended ({status})", {status: enumWords(stopped.status)});
      case "paused": return T("the job waits for its owner");
      default: return words(stopped.reason);
    }
  }

  /* A round's delegation in a few words: how many steps it took of how many it may, and why it stopped. */
  function delegationNotes(follow, name) {
    if (!follow) return [];
    const why = stopText(follow.stopped, follow.until, name);
    return [T("{n} of at most {max} steps of the mainline", {n: follow.steps ?? 0, max: follow.max_steps ?? "?"}),
      why ? T("stopped: {why}", {why}) : T("still delegating")];
  }

  /* Why the run went back: read from the first step that moved it there (a parallel group by its authors' role;
     a draft job that ends after a comparison hands over what it holds). */
  function lapReason(steps, visit) {
    const first = visit.steps.map(position => steps[position]).find(step => step && step.kind === "tool" && step.moves);
    if (!first) return null;
    const role = (first.detail || {}).role;
    if (first.tool === "run_agent") return role === "repair" ? "repair" : role === "optimize" ? "optimize" : role === "reviewer" ? "review" : "rewrite";
    if (first.tool === "run_parallel_agents") return role === "repair" ? "repair" : role === "optimize" ? "optimize" : "parallel authors";
    return {restore_candidate: "restore", merge_candidate_parts: "merge", run_workspace_agents: "parallel authors",
      create_implementation_workspace: "parallel authors", finish_draft: "hand-over"}[first.tool] || (first.stage === "freeze" ? "re-freeze" : null);
  }

  /* The tool calls each controller round chose, by round: those that ran and those that wait. The
     steps of the mainline a round delegated are no calls it chose (their `follow` says so). */
  function callsOfRounds(steps) {
    const chosen = new Map();
    for (const step of steps) if (step.kind === "tool" && step.by === "controller" && step.round != null && step.follow == null)
      chosen.set(step.round, [...(chosen.get(step.round) || []), step]);
    return chosen;
  }

  /* The flow as a grid: one column for each stage of the catalog (and any stage only the flow
     names), one row for each lap. A cell holds the visit of that stage in that lap: its steps in
     batches (the calls one controller round chose, the steps of the mainline a round delegated
     apart from them under that round, the fixed order's steps, the owner's), with lookups counted
     apart, and so the calls that had nothing to do because the job has that part switched off
     (`off`, run_flow.OFF). */
  function layout(flow, catalog, options = {}) {
    const name = names(catalog), steps = flow.steps || [], maxChips = options.maxChips ?? 12;
    const states = new Map((flow.stages || []).map(stage => [stage.id, stage]));
    const ids = [...new Set([...name.stages.map(stage => stage.id), ...(flow.stages || []).map(stage => stage.id),
      ...(flow.visits || []).map(visit => visit.stage)])];
    const columns = ids.map(id => ({...name.stage(id), state: (states.get(id) || {}).state || "pending", visits: (states.get(id) || {}).visits || 0}));
    const chosen = callsOfRounds(steps);
    const rows = [];
    for (const [number, visit] of (flow.visits || []).entries()) {
      let row = rows.find(item => item.lap === visit.lap);
      if (!row) {
        const previous = rows[rows.length - 1];
        row = {lap: visit.lap, cells: {}, first: visit.stage, last: visit.stage,
          reason: previous ? lapReason(steps, visit) : null, from: previous ? previous.last : null};
        rows.push(row);
      }
      row.last = visit.stage;
      const batches = [], lookups = [], idle = [];
      for (const position of visit.steps) {
        const step = steps[position];
        if (!step || step.kind === "session") continue;
        if (step.kind === "round") continue;  // a round is the heading of the batch it chose
        if (step.kind === "tool" && name.tool(step.tool).query) { lookups.push(position); continue; }
        if (step.off) { idle.push(position); continue; }
        const round = step.kind === "tool" && step.by === "controller" ? step.round ?? null : null;
        const follow = round != null && step.follow != null;  // a step of the mainline the round delegated
        const key = step.kind === "tool" ? step.by + ":" + (round ?? "") + (follow ? ":follow" : "") : step.by;
        // A round that chose one call, after another that did: both stand under one heading (R1–2), so
        // a controller that calls one tool a round does not put a heading over every step.
        const alone = round != null && !follow && (chosen.get(round) || []).length === 1;
        let batch = batches[batches.length - 1];
        if (batch && batch.key !== key && batch.alone && alone) { batch.key = key; batch.through = round; }
        else if (!batch || batch.key !== key) { batch = {key, by: step.by, round, through: round, alone, follow, steps: []}; batches.push(batch); }
        batch.steps.push(position);
      }
      const shown = batches.reduce((total, batch) => total + batch.steps.length, 0);
      row.cells[visit.stage] = {visit: number, state: visit.state, batches, lookups, idle, hidden: Math.max(0, shown - maxChips)};
    }
    const focus = flow.focus || {};
    return {columns, rows, focusStep: focus.step ?? null, focusStage: focus.stage ?? null,
      omitted: flow.omitted_steps || 0, hiddenVisits: flow.omitted_visits || 0};
  }

  /* A message's first sentence and the rest of it: a headline says one thing, in either language. */
  function firstSentence(text) {
    const found = /^([\s\S]*?(?:[.!?](?=\s|$)|[。！？]))\s*([\s\S]*)$/.exec(String(text ?? "").trim());
    return found ? [found[1], found[2]] : [String(text ?? "").trim(), ""];
  }

  /* The one sentence that says where the run is, and the line under it (who chose it, how far the step
     has come, what comes next; of a job that waits for its owner, the rest of what the job says about the
     wait). ``stepProgress``: the page's words for how far a long step has come (view -> text), if it has any;
     ``stepLimit``: its words for what bounds the step that runs; ``endedText``: its words for the end of a job
     that has no result (job -> text), where the job's own error is said otherwise. */
  function sentence(view, flow, catalog, pauseText, stepProgress, stepLimit, endedText) {
    const focus = flow.focus || {}, steps = flow.steps || [], name = names(catalog);
    const step = focus.step != null ? steps[focus.step] : null;
    const out = {state: focus.state || "idle", actor: focus.actor || null, stage: focus.stage || null, since: focus.since || null, text: "", sub: ""};
    const job = view.job;
    if (focus.state === "ended") {
      out.text = T("The run has ended: {status}", {status: enumWords(focus.what)});
      out.sub = (job && job.result && job.result.summary) || (job && (endedText ? endedText(job) : job.error)) || "";
      return out;
    }
    if (focus.state === "attention" && focus.what === "submit") {
      out.text = T("Waiting for you: choose the scope below, then press Submit & start");
      return out;
    }
    if (focus.state === "attention") {
      [out.text, out.sub] = firstSentence(pauseText && job ? pauseText(job) : T("The job waits for its owner: {reason}", {reason: words(focus.what)}));
      return out;
    }
    if (focus.what === "queued") { out.text = T("The job is queued"); return out; }
    if (focus.state === "waiting" && job) { out.text = T("The job's record cannot be read right now ({status})", {status: enumWords(focus.what)}); return out; }
    if (!job) {
      // After the repository is mapped the host agent's steps are of the scope: the review it serves, and in an
      // unattended run the Submit it makes itself.
      out.text = focus.state === "active" ? (step && step.stage === "scope" ? T("The host agent is working: {step}", {step: stepLabel(step, name)})
        : step ? T("The host agent is mapping the repository: {step}", {step: stepLabel(step, name)})
        : T("The host agent is mapping the repository")) : T("Waiting for the host agent");
      return out;
    }
    if (focus.what === "choosing") {
      out.text = T("The controller is choosing the calls of round {n}", {n: focus.round ?? "?"});
    } else if (step && step.kind === "tool") {
      const tool = name.tool(step.tool).title, detail = step.detail || {};
      out.text = focus.actor === "author" && step.tool === "run_parallel_agents" ? groupLine(flow, detail)
        : focus.actor === "author" && step.tool === "run_workspace_agents" && detail.requests > 1
        ? T("{n} authors are writing in parallel, each in a workspace of its own", {n: detail.requests})
        : focus.actor === "author" ? T("The author is writing: {what}", {what: T(words(detail.role || detail.mode || step.tool))})
        : focus.actor === "verifier" ? T("The verifier is working: {tool}", {tool})
        : focus.actor === "test_agents" && designersNow(step) ? designersNow(step)
        : focus.actor === "test_agents" ? T("The test agents are working: {tool}", {tool})
        : T("The job worker is working: {tool}", {tool});
      const by = step.by === "controller" && step.round != null ? (step.follow != null
          ? T("the mainline's step, delegated by the controller in round {n}", {n: step.round})
          : T("chosen by the controller in round {n}", {n: step.round}))
        : step.by === "policy" ? (flow.strategy === "controller" ? T("the mainline's step") : T("the fixed order's step"))
        : step.by === "owner" ? T("called by the owner") : "";
      const next = steps.filter(item => item.state === "queued").map(item => name.tool(item.tool).title);
      // How far the step has come: the layer an implementation call writes, and what a long freeze step reports of itself.
      const far = stepProgress && ((job || {}).step_progress || {}).tool === step.tool ? stepProgress(view) : "";
      // What bounds it, where the job's records say (the page's words: view -> text).
      const bound = stepLimit ? stepLimit(view) : "";
      out.sub = [by, layerText(detail.layer), far, bound, next.length ? T("Next in this batch: {tools}", {tools: next.join(" → ")}) : ""].filter(Boolean).join(" · ");
    } else {
      // No step is known to run: a fixed job between two tools, or a job that has called none yet (it
      // tries its runners). Between two tools the newest event is still the one that announced the
      // tool that ended, so the line says what was recorded last; before any tool, the job's own words.
      const recorded = steps.filter(item => item.kind === "tool" && item.state !== "queued" && item.state !== "active");
      const before = recorded[recorded.length - 1];
      const events = (job && job.events) || [], newest = events.length ? events[events.length - 1].message || "" : "";
      out.text = T("The job worker is working");
      out.sub = before ? T("Last recorded step: {step}", {step: [stepLabel(before, name), before.outcome ? enumWords(before.outcome) : ""].filter(Boolean).join(" · ")})
        : firstSentence(newest)[0];
    }
    return out;
  }

  /* What a pair's draft job is doing (view.draft), for the line under the run's own: the two jobs work
     at the same time. Its running step, with a group's authors counted and the layer they write; that
     its first implementation waits for the main job's seal; or that it stopped, and what follows.
     In parallel mode a draft job does not end with its first implementation (strategies.advice.planned):
     once it has compared what it wrote (draftCompared) the line says that it compares and repairs, and
     whether the main job still freezes or has sealed and waits for it.
     null for a single job, and once the main job took the draft's files or ended: the flow then says it. */
  function draftSentence(view, catalog, stepProgress) {
    const draft = view.draft, flow = view.flow || {};
    const taken = (flow.steps || []).some(step => step.tool === "import_draft" && !["queued", "active"].includes(step.state));
    if (!draft || taken || (flow.focus || {}).state === "ended") return null;
    if (draft.status === "draft_ready") return {state: "done", text: T("The draft job's first implementation is ready"),
      sub: T("The main job imports it once its contract is sealed")};
    if (draft.status === "queued") return {state: "waiting", text: T("The draft job is queued"), sub: ""};
    if (draft.status === "unavailable") return {state: "waiting", text: T("The draft job's record cannot be read right now"), sub: ""};
    if (draft.status !== "running") return {state: "stopped", text: T("The draft job has stopped: {status}", {status: enumWords(draft.status)}),
      sub: T("Without its files the main job writes the first implementation itself")};
    const step = draft.focus != null ? (draft.steps || [])[draft.focus] : null, authors = groupAuthors(step);
    const repairs = draftCompared(draft);
    const sealed = (flow.steps || []).some(item => item.tool === "seal_contract" && item.state === "done");
    const label = step ? stepLabel(step, names(catalog)) : null;
    // How far its step has come, in the page's words for the run's own job (a comparison's checks, a design's round).
    const far = stepProgress && step && (draft.step_progress || {}).tool === step.tool ? stepProgress({job: draft}) : "";
    return {state: "active", since: step ? step.at || null : null,
      text: repairs ? (step ? T("The draft job is comparing and repairing its first implementation: {step}", {step: label})
          : T("The draft job is comparing and repairing its first implementation"))
        : step ? T("The draft job is writing the first implementation: {step}", {step: label}) : T("The draft job is writing the first implementation"),
      sub: [authors.length ? T("{active} of {total} authors writing", {active: authors.filter(author => author.look === "running").length, total: authors.length}) : "",
        step ? layerText((step.detail || {}).layer) : "", far,
        !repairs ? "" : sealed ? T("the main job has sealed its contract and waits for the draft job to end") : T("until the main job seals its contract")]
        .filter(Boolean).join(" · ")};
  }

  /* Whether a pair's draft job (view.draft) has gone on from its first implementation: one of its steps is a
     comparison that ran or runs. Only a draft job in parallel mode compares (strategies.advice.planned): it
     then repairs what fails until its main job seals, and nothing it compared is evidence. */
  function draftCompared(draft) {
    return ((draft && draft.steps) || []).some(step => step.tool === "compare_behavior" && !["queued", "pending", "skipped"].includes(step.state));
  }

  /* What a test design is doing while its designers work: how many of its sessions write tests at once. ""
     where the step names no session, or none runs (the design is then in a trial or a review, which the
     step's own progress says). */
  function designersNow(step) {
    const all = stepSessions(step).filter(row => row.work === "design"), newest = Math.max(0, ...all.map(row => row.round ?? 0));
    const rows = all.filter(row => (row.round ?? 0) === newest), active = rows.filter(row => row.look === "running").length;
    return active ? T("{active} of {total} designers are writing tests at once, one a leaf", {active, total: rows.length}) : "";
  }

  /* What a parallel group that runs is doing, from its author sessions as the author's lane counts them
     (run_flow._sessions): how many write at once and how many have not started; before any started, that
     its authors are about to start (the group makes every workspace first); once every author ended, that
     their drafts are being saved (and a split's merged); before the page knows its sessions, how many. */
  function groupLine(flow, detail) {
    const lane = (flow.lanes || []).find(item => item.actor === "author"), live = lane && lane.sessions;
    if (!live) return T("A parallel group of {n} authors is writing, each in a workspace of its own", {n: detail.requests ?? "?"});
    if (!live.active && live.ended >= live.total) return detail.group === "split"
      ? T("The parallel group's authors have ended: their drafts are saved and merged") : T("The parallel group's authors have ended: their drafts are saved");
    if (!live.active) return T("A parallel group of {n} authors is starting, each in a workspace of its own", {n: live.total});
    return T("{active} of {total} authors of a parallel group are writing at once, each in a workspace of its own", {active: live.active, total: live.total})
      + (live.waiting ? "; " + T("{n} not started yet", {n: live.waiting}) : "");
  }

  /* Each actor with its state and the step it is on (or took last). While a parallel group runs, the
     author's lane says how many of its sessions are at work at once (`sessions`, run_flow._sessions). */
  function lanes(flow, catalog) {
    const name = names(catalog), steps = flow.steps || [];
    return (flow.lanes || []).map(lane => {
      const actor = name.actor(lane.actor), step = lane.last != null ? steps[lane.last] : null, many = lane.sessions || null;
      const title = lane.actor === "policy" && flow.strategy === "controller" ? T("Mainline") : T(actor.title);
      return {id: lane.actor, title, kind: actor.kind, does: actor.does ? T(actor.does) : "", state: lane.state,
        stateLabel: many ? T("{active} of {total} working", {active: many.active, total: many.total}) : T(LANE_STATE[lane.state] || lane.state),
        last: lane.last ?? null, now: step ? stepLabel(step, name) : "",
        count: lane.steps ? count(lane.steps, "1 step", "{n} steps") : T("no step yet"), sessions: many};
    });
  }

  /* The actors in their layers, top to bottom, and the line into each layer from the one above:
     how work passes down it (the catalog's words) and whether the hand-over in flight (flow.path)
     runs through it, with the call it carries. An actor whose layer the catalog does not name
     stands in a last layer of its own; a catalog without layers gives one layer of every actor. */
  function hierarchy(flow, catalog) {
    const name = names(catalog), steps = flow.steps || [], focus = flow.focus || {}, path = flow.path || {};
    const onPath = new Set(path.actors || []);
    const named = name.layers.map(layer => ({id: layer.id, title: T(layer.title || words(layer.id)), does: layer.does ? T(layer.does) : "",
      arrives: layer.arrives ? T(layer.arrives) : "", nodes: []}));
    const byId = new Map(named.map(tier => [tier.id, tier])), rest = {id: null, title: "", does: "", arrives: "", nodes: []};
    for (const row of lanes(flow, catalog)) (byId.get(name.actor(row.id).layer) || rest).nodes.push({...row, onPath: onPath.has(row.id)});
    const tiers = [...named.filter(tier => tier.nodes.length), ...(rest.nodes.length ? [rest] : [])];
    // The hand-over runs through every line between the first and the last layer it touches.
    const touched = tiers.flatMap((tier, index) => tier.nodes.some(node => node.onPath) ? [index] : []);
    const from = touched.length ? touched[0] : -1, to = touched.length ? touched[touched.length - 1] : -1;
    const direction = to > from ? path.direction || null : null;
    const step = focus.step != null ? steps[focus.step] : null;
    tiers.forEach((tier, index) => {
      const live = direction && index > from && index <= to ? direction : null;
      let call = "";
      // Down: the line into the layer that has the work names the step; a line it passes on the way, who chose it.
      if (live === "down" && step && tier.nodes.some(node => node.onPath))
        call = index < to ? chosenBy(step, flow.strategy)
          : to - from === 1 && step.kind === "tool" ? chosenBy(step, flow.strategy) + " · " + stepLabel(step, name) : stepLabel(step, name);
      if (live === "up" && index === from + 1) call = focus.what === "submit" ? T("waits for Submit") : T("waits for the owner");
      tier.link = index ? {label: tier.arrives, live, call} : null;
    });
    return {tiers, direction};
  }

  /* Who is in the hand-over right now, in the order work passes between them, and what it is: the
     actors of flow.path, or the one actor that works by itself, with the step in a few words. The
     short form of the hierarchy, for a page that draws the layers only when it is asked to.
     others: the actors of the catalog that are not in it. */
  function chain(flow, catalog) {
    const focus = flow.focus || {}, path = flow.path || {}, steps = flow.steps || [], name = names(catalog);
    const rows = new Map(lanes(flow, catalog).map(row => [row.id, row]));
    const ids = (path.actors || []).length ? path.actors : focus.actor && focus.state !== "ended" ? [focus.actor] : [];
    const step = focus.step != null ? steps[focus.step] : null;
    const note = path.direction === "up" ? (focus.what === "submit" ? T("waits for Submit") : T("waits for the owner"))
      : step && step.kind === "tool" ? [step.by === "controller" && step.round != null ? chosenBy(step) : "", stepLabel(step, name)].filter(Boolean).join(" · ")
      : step ? stepLabel(step, name) : "";
    const nodes = ids.map(id => rows.get(id)).filter(Boolean);
    return {direction: path.direction || null, nodes, note, others: Math.max(0, rows.size - nodes.length)};
  }

  /* The steps as a list, newest first. filter: all, decisions (rounds and the fixed order's choices
     are not steps of their own, so: rounds), tools, people (the owner and the host agent). */
  function feed(flow, catalog, filter = "all") {
    const name = names(catalog), steps = flow.steps || [], chosen = callsOfRounds(steps);
    // A round that chose one call has no line of its own: the call's line says what the round was
    // (its advice, its tokens). A round of several calls, one that delegated to the mainline, and one
    // without a usable answer keep their line.
    const folded = new Map(steps.filter(step => step.kind === "round" && step.outcome === "applied" && !step.follow
      && (chosen.get(step.round) || []).length === 1).map(step => [step.round, step]));
    const round = step => step.kind === "tool" && step.by === "controller" && step.follow == null ? folded.get(step.round) || null : null;
    const own = step => !(step.kind === "round" && folded.has(step.round));
    const keep = step => filter === "decisions" ? step.kind === "round" && own(step) || Boolean(round(step)) : filter === "tools" ? step.kind === "tool"
      : filter === "people" ? ["owner", "host"].includes(step.actor) || step.by === "owner" : own(step);
    const decided = (step, notes) => {
      if (step.advice) notes.push(T("advice: {action}", {action: adviceWords(step.advice)}) + (step.followed === true ? " · " + T("followed") : step.followed === false ? " · " + T("not followed") : ""));
      if (step.corrected) notes.push(T("corrected once"));
      if (step.tokens != null) notes.push(T("{n} tokens", {n: step.tokens.toLocaleString("en-US")}));
    };
    return steps.filter(keep).map(step => {
      const notes = [];
      if (step.kind === "tool") {
        notes.push(chosenBy(step, flow.strategy));
        if (step.when) notes.push(conditionText(step.when));
        if (step.background) notes.push(T("background"));
        if (step.inferred) notes.push(T("inferred from the job's phase"));
        if (step.candidate) notes.push(step.candidate);
        if (step.made) notes.push("→ " + step.made);
        const held = heldText(step);
        if (held) notes.push(held);
        notes.push(...factsText(step));
        if (round(step)) decided(round(step), notes);
      }
      if (step.kind === "round") {
        decided(step, notes);
        notes.push(...delegationNotes(step.follow, name));
      }
      return {n: step.n, kind: step.kind, state: step.state, tone: step.tone || "neutral", look: stepLook(step), at: step.at || null,
        actor: step.actor, actorTitle: T(name.actor(step.actor).title), stage: step.stage || null,
        stageTitle: step.stage ? name.stage(step.stage).title : "", label: stepLabel(step, name),
        id: step.kind === "tool" ? step.tool : step.kind === "progress" ? step.name || "" : "",
        outcome: step.kind === "tool" && step.outcome && step.state !== "active" && step.state !== "queued" ? outcomeText(step) : "",
        seconds: step.seconds ?? null, notes};
    }).reverse();
  }

  /* A call's outcome in words, with why one did not run where its result says (design_leaf_tests' reason),
     and for a screen that cleared that the checks it named passed (its outcome stays unverified: a screen is no acceptance). */
  function outcomeText(step) {
    const detail = step.detail || {};
    return enumWords(step.outcome) + (step.outcome === "not_run" && detail.reason ? " (" + words(detail.reason) + ")"
      : detail.cleared ? " (" + T("the named checks passed") + ")" : "");
  }

  /* What a delivery that its require held back would have been (deliver's blocked result names the status). */
  function heldText(step) {
    const detail = step.detail || {};
    return step.tool === "deliver" && step.state === "blocked" && detail.require && detail.status
      ? T("would be {status}", {status: enumWords(detail.status)}) : "";
  }

  /* The dependency layers an implementation call's scopes are in (run_flow._layer), in words. */
  function layerText(layer) {
    const numbers = (layer && layer.numbers) || [];
    if (!numbers.length) return "";
    return numbers.length === 1 ? T("layer {n} of {of}", {n: numbers[0], of: layer.of ?? "?"})
      : T("layers {list} of {of}", {list: numbers.join(", "), of: layer.of ?? "?"});
  }

  /* What a controller job's call returned beyond its outcome (run_flow._facts), in a few words each: a
     comparison's measured size and the checks it left unverified, a timed run's seconds, a freeze step's
     (or a parallel group's) agent sessions, the files a design committed and the capture it owes, a
     baseline's usability and what its capture dropped or could not measure, a seal's caps;
     a parallel group's base, the paths its split's merge settled and the requests to write
     again, a speculating group's versions; an author call that wrote such a request again; the layer of
     the scopes an implementation call writes. */
  function factsText(step) {
    const detail = step.detail || {}, out = [], number = value => Number(value).toLocaleString("en-US");
    const size = detail.size;
    if (size && size.total_tokens != null)
      out.push(T("{tokens} tokens", {tokens: number(size.total_tokens)}) + (size.retained_percent != null
        ? " · " + T("{percent}% of the original", {percent: Math.round(size.retained_percent * 10) / 10}) : "")
        + (size.status ? " · " + T("size target {status}", {status: enumWords(size.status)}) : ""));
    for (const [why, n] of Object.entries(detail.unverified || {})) out.push(T("{n} unverified: {why}", {n, why: words(why)}));
    const timed = Object.entries(detail.seconds || {});
    if (timed.length) out.push(T("timed: {checks}", {checks: timed.map(([id, value]) => id + " " + seconds(value)).join(", ")}));
    const sessions = detail.sessions;
    if (sessions) out.push(count(sessions.started, "1 session", "{n} sessions") + (Object.keys(sessions.failed || {}).length
      ? " · " + T("not completed: {how}", {how: Object.entries(sessions.failed).map(([how, n]) => enumWords(how) + " " + n).join(", ")}) : ""));
    if (detail.usable === false) out.push(T("no usable oracle"));
    if (detail.usable === true) out.push(T("a usable oracle"));
    if (detail.missing_leaves) out.push(count(detail.missing_leaves, "1 leaf without a valid test", "{n} leaves without a valid test"));
    // A design ends at its commit and owes the baseline a capture; that capture may take designed files out again:
    // how many went, why where the capture says it (dropped_why, its own words for each cause), and how many
    // designed tests stay where some do.
    if (detail.committed) out.push(count(detail.committed, "1 file committed", "{n} files committed"));
    if (detail.recapture_owed) out.push(T("baseline to be captured again"));
    if (detail.dropped) {
      const why = (detail.dropped_why || []).map(code => code === "original_changed_in_baseline" ? T("the original changed")
        : code === "breaks_retained_check" ? T("they broke a check of the project")
        : code === "designed_tests_fail_baseline" ? T("their own checks did not pass in the capture, or not the same way in every run") : "").filter(Boolean).join(T("; "));
      const what = count(detail.dropped, "1 designed file dropped", "{n} designed files dropped");
      // (The marks between the parts are the language's: a translation has its own colon and its own semicolon.)
      out.push((why ? T("{what}: {why}", {what, why}) : what)
        + (detail.kept ? " · " + T("designed tests that stay: {n}", {n: detail.kept}) : ""));
    }
    if (detail.unmeasured) out.push(count(detail.unmeasured, "1 file not measured into the fingerprint", "{n} files not measured into the fingerprint"));
    if (detail.caps != null) out.push(count(detail.caps, "1 cap on the delivery", "{n} caps on the delivery"));
    if (detail.base) out.push(T("from {id}", {id: detail.base}));
    if (detail.conflicts) out.push(count(detail.conflicts, "1 conflict", "{n} conflicts"));
    if ((detail.rerun || []).length) out.push(T("rerun: request {list}", {list: detail.rerun.join(", ")}));
    if (detail.deleted) out.push(count(detail.deleted, "1 removed file kept", "{n} removed files kept"));
    if (detail.versions) out.push(T("versions: {ids}", {ids: detail.versions.join(", ") || "—"}));
    if (detail.counted === false) out.push(T("given back: no session counted"));
    if (detail.redoes) out.push(T("redone after a conflict: request {n} of {group}", {n: detail.redoes.request ?? "?", group: detail.redoes.group || "?"}));
    if (detail.layer) out.push(layerText(detail.layer));
    return out;
  }

  /* What the run used of what its owner allows. now: seconds since the epoch. A controller job's
     author calls and optimization rounds also say how many the owner's limits still allow, as its
     controller reads them (run_flow._budgets). While its owner's parallel
     mode is on: its settings and the groups that ran, as the controller's context shows them, and the
     concurrency settings of the job's configuration (run_flow._parallel). ``draft``: the draft job of a
     pair (view.draft), whose rounds, author calls and tokens are a row of their own. */
  function budgets(flow, now, draft) {
    const b = flow.budgets || {}, rows = [], ended = (flow.focus || {}).state === "ended";
    const used = (label, item) => {
      if (!item || item.used == null) return;
      rows.push({label: T(label), value: (item.limit != null ? T("{used} of {limit}", {used: item.used.toLocaleString("en-US"), limit: item.limit.toLocaleString("en-US")})
        : T("{used} · no limit", {used: item.used.toLocaleString("en-US")}))
        // An optimization that could only make the code smaller is not made (run_flow._budgets): no "0 left" beside an unused limit.
        + (item.left != null && !ended ? " · " + (item.withheld === "size_only" ? T("none is made for size alone") : T("{n} left", {n: item.left.toLocaleString("en-US")})) : ""),
        ratio: item.limit ? Math.min(1, item.used / item.limit) : null});
    };
    used("Controller rounds", b.rounds);
    used("Author calls", b.author_calls);
    used("Optimization rounds", b.optimizations);
    used("Tokens", b.tokens);
    // What most readers look for stands by itself (``main``): the tokens and the time. The rest opens at a click.
    if (rows.length && b.tokens && b.tokens.used != null) rows[rows.length - 1].main = true;
    if (b.tool_calls) rows.push({label: T("Tool calls"), value: String(b.tool_calls), ratio: null});
    // What a pair's draft job used, in a row of its own (run_flow.draft_flow: used): in parallel mode it holds
    // controller rounds and repairs of its own. Its tokens, its authors' and its controller's, are part of Tokens
    // above, as the owner's limit counts them: the row says whose they are.
    const spent = (draft && draft.used) || {};
    const beside = [spent.rounds ? count(spent.rounds, "1 round", "{n} rounds") : "", spent.author_calls ? count(spent.author_calls, "1 author call", "{n} author calls") : "",
      spent.author_tokens ? T("{tokens} author tokens", {tokens: spent.author_tokens.toLocaleString("en-US")}) : "",
      spent.controller_tokens ? T("{tokens} controller tokens", {tokens: spent.controller_tokens.toLocaleString("en-US")}) : ""].filter(Boolean);
    if (beside.length) rows.push({label: T("Draft job"), value: beside.join(" · "), ratio: null});
    const time = b.seconds || {};
    if (time.limit != null) {
      const left = time.deadline_epoch != null && now != null && !ended ? Math.max(0, time.deadline_epoch - now) : null;
      rows.push({label: T("Run time"), value: ended ? T("limit {limit}", {limit: seconds(time.limit)}) + " · " + T("ended")
        : left != null ? T("{time} left of {limit}", {time: seconds(left), limit: seconds(time.limit)}) : T("limit {limit}", {limit: seconds(time.limit)}),
        ratio: left != null ? Math.min(1, Math.max(0, 1 - left / time.limit)) : null, main: true});
    }
    // With the parallel mode off a controller job still writes a first implementation of several scopes
    // layer by layer: how many authors a layer runs at once and the groups that ran.
    const layers = b.layers;
    if (layers) rows.push({label: T("First implementation by layers"), value: [
      layers.max_agents != null ? T("{n} authors at once", {n: layers.max_agents}) : "",
      count(layers.groups ?? 0, "1 group", "{n} groups")].filter(Boolean).join(" · "), ratio: null});
    const parallel = b.parallel;
    if (parallel) {
      rows.push({label: T("Parallel mode"), value: [parallel.max_agents != null ? T("{n} authors at once", {n: parallel.max_agents}) : "",
        parallel.speculation != null ? T("speculate ≤ {n}", {n: parallel.speculation}) : "",
        count(parallel.groups ?? 0, "1 group", "{n} groups") + (parallel.speculate_groups ? " (" + T("{n} speculating", {n: parallel.speculate_groups}) + ")" : "")]
        .filter(Boolean).join(" · "), ratio: null});
      const c = parallel.concurrency || {};
      const set = [c.max_workers != null ? T("{n} knockouts", {n: c.max_workers}) : "",
        c.check_workers != null ? T("{n} checks", {n: c.check_workers}) : ""].filter(Boolean);
      if (set.length) rows.push({label: T("Concurrency"), value: set.join(" · ") + (parallel.widen ? " · " + T("unset ones widened") : ""), ratio: null});
    }
    return rows;
  }

  /* ------------------------------ browser ------------------------------ */
  const SVG = "http://www.w3.org/2000/svg";
  // One small mark for each kind of actor: a person, a model session, deterministic code.
  const KIND_PATHS = {
    human: [["circle", {cx: "8", cy: "5.2", r: "2.6"}], ["path", {d: "M2.8 14c.5-3 2.5-4.6 5.2-4.6s4.7 1.6 5.2 4.6"}]],
    agent: [["path", {d: "M8 1.8l1.7 4.5 4.5 1.7-4.5 1.7L8 14.2 6.3 9.7 1.8 8l4.5-1.7z"}]],
    code: [["path", {d: "M5.5 4.5L2 8l3.5 3.5M10.5 4.5L14 8l-3.5 3.5"}]],
  };

  function mount(win, hooks = {}) {
    const doc = win.document;
    setLocale(doc.documentElement.lang);
    if (hooks.stageTitle) stageWords = hooks.stageTitle;  // stage titles in the page's language, also inside sentences
    adviceWords = hooks.adviceName || words;  // an advice by the name the page's tables give it
    // An enum value by the page's word for it; in words where the page has none (its hook then gives the value back, or nothing).
    enumWords = hooks.enumWord ? value => { const said = hooks.enumWord(value); return said && said !== value ? said : T(words(value)); } : words;
    const $ = id => doc.getElementById(id);
    function h(tag, cls, ...children) {
      const node = doc.createElement(tag);
      if (cls) node.className = cls;
      for (const child of children) if (child !== null && child !== undefined && child !== false)
        node.append(typeof child === "string" ? doc.createTextNode(child) : child);
      return node;
    }
    function mark(kind) {
      const svg = doc.createElementNS(SVG, "svg");
      svg.setAttribute("viewBox", "0 0 16 16"); svg.setAttribute("class", "kind"); svg.setAttribute("aria-hidden", "true");
      for (const [tag, attrs] of KIND_PATHS[kind] || KIND_PATHS.code) {
        const node = doc.createElementNS(SVG, tag);
        for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
        svg.append(node);
      }
      return svg;
    }
    // A call whose condition was not met has a dot of its own (stepLook: untriggered).
    const dot = (state, tone, look) => h("i", "fdot s-" + state + " t-" + (tone || "neutral") + (look === "untriggered" ? " s-untriggered" : ""));
    // A parallel group's author sessions, one mark each, in the author's lane: at work, waiting for one of them to end, ended.
    const sessionMarks = many => {
      const node = h("span", "agent-sessions", ...["active", "waiting", "ended"].flatMap(kind =>
        Array.from({length: Math.min(20, many[kind] || 0)}, () => h("i", "sess-" + kind))));
      node.setAttribute("aria-hidden", "true");
      return node;
    };
    const button = (cls, label, run) => {
      const node = h("button", cls); node.type = "button"; node.setAttribute("aria-label", label); node.title = label;
      node.addEventListener("click", run); return node;
    };
    let filter = "all", open = new Set(), earlier = false, picked = null, last = null;
    // Whether the Agents panel draws every layer or only the hand-over in flight (the default). A
    // viewer's choice is kept in the browser where that is possible; the page works without it.
    // So is whether the list of every step is shown (Activity): closed until the viewer opens it.
    const LAYERS_KEY = "nanolize.run.layers", ACTIVITY_KEY = "nanolize.run.activity";
    const remembered = key => { try { return win.localStorage ? win.localStorage.getItem(key) : null; } catch { return null; } };
    const remember = (key, value) => { try { if (win.localStorage) win.localStorage.setItem(key, value); } catch { /* not kept */ } };
    let layers = remembered(LAYERS_KEY) === "open", listed = remembered(ACTIVITY_KEY) === "open";
    const jump = id => { const node = $(id); if (node && typeof node.scrollIntoView === "function") node.scrollIntoView({behavior: "smooth", block: "start"}); };
    // The time "now" is measured against: the clock, or the one a replayed run supplies (NANOLIZE_CLOCK, ms).
    const nowMs = () => typeof win.NANOLIZE_CLOCK === "function" ? win.NANOLIZE_CLOCK() : Date.now();
    const clock = value => { const parsed = Date.parse(value); return Number.isFinite(parsed) ? new Date(parsed).toLocaleTimeString("en-GB", {hour12: false}) : ""; };

    const CHIP_SESSIONS = 6;  // sessions a step lists in the flow; the rest are counted
    // How an author session of a group looks (groupAuthors), as a dot of the flow's own kinds.
    const LOOK_DOT = {running: ["active", "neutral"], planned: ["queued", "neutral"], good: ["done", "good"], bad: ["failed", "bad"], skipped: ["skipped", "neutral"]};
    /* One step. ``pick``: what tells it apart once clicked (a step of the run: its number; one of the draft job: its own). */
    function chip(step, position, name, focusStep, pick = step.n, progress = null) {
      const tool = step.kind === "tool" ? name.tool(step.tool) : null, look = stepLook(step);
      const label = stepLabel(step, name), id = step.kind === "tool" ? step.tool : step.kind === "progress" ? step.name : null;
      const title = [label + (id && id !== label ? " (" + id + ")" : ""),
        look === "untriggered" ? T("not triggered") : T(step.state === "active" ? "running" : step.state),
        // A call that runs has no outcome yet; one whose condition was not met has none but its receipt.
        step.outcome && step.state !== "active" && step.state !== "queued" && look !== "untriggered" ? outcomeText(step) : "",
        conditionText(step.when), heldText(step), ...factsText(step), step.kind === "tool" && step.candidate ? T("on {id}", {id: step.candidate}) : "",
        step.kind === "tool" && step.by === "controller" && step.round != null ? chosenBy(step) : "",
        step.seconds != null ? seconds(step.seconds) : "", step.kind === "progress" && step.label && step.label !== label ? step.label : "",
        tool && tool.summary ? tool.summary : ""].filter(Boolean).join(" · ");
      // The sessions that work at the same time inside the step (a group's authors, a design's designers of its
      // newest round), one under the other; and under a comparison that runs, how far its checks are.
      const listed = listedSessions(step, CHIP_SESSIONS), far = progress ? checksProgress(progress, step) : null;
      const node = button("chip2 s-" + step.state + " t-" + (step.tone || "neutral") + " a-" + step.actor + (look === "untriggered" ? " s-untriggered" : "")
        + (listed.rows.length || far ? " group" : "") + (position === focusStep ? " focus" : "") + (pick === picked ? " picked" : ""), title,
        () => { picked = pick; hooks.onStep && hooks.onStep(step); render(last); });
      node.append(dot(step.state, step.tone, look),h("span", "chip2-t", label.replaceAll("_", "_\u200b")));
      if (listed.rows.length) node.append(h("span", "chip2-authors", listed.round != null ? h("span", "chip2-round", T("round {n}", {n: listed.round})) : null,
        ...listed.rows.map(row => h("span", "chip2-author l-" + row.look, dot(...LOOK_DOT[row.look]), h("span", "chip2-an", row.label))),
        listed.more ? h("span", "chip2-author more", T("+{n} more sessions", {n: listed.more})) : null));
      if (far) {
        const bar = h("span", "chip2-bar", h("i"));
        if (far.ratio != null) bar.firstChild.style.width = Math.round(far.ratio * 100) + "%"; else bar.className += " unknown";
        node.append(h("span", "chip2-progress", bar, h("span", "chip2-pt", far.text)));
      }
      return node;
    }

    /* One row of the flow: a lap of the run, or the draft job of a pair beside the run's first lap. Each
       cell holds the visit of its stage: the steps in batches under who chose them, and what is counted apart. */
    function lapRow(row, grid, steps, name, gutter, options = {}) {
      const line = h("div", "frow flap" + (options.draft ? " fdraft" : "") + (options.pair ? " fpair" : ""), gutter);
      let reached = false;
      for (const column of grid.columns) {
        const cell = row.cells[column.id];
        const through = reached && column.id !== row.last && !cell;  // the path passes a stage it did not stop at
        if (!cell) { line.append(h("div", "fcell" + (through ? " through" : ""))); continue; }
        reached = column.id !== row.last;
        const card = h("div", "fvisit s-" + cell.state + (column.id === row.first && row.lap > 0 ? " returns" : "")
          + (column.id !== row.last ? " goes-on" : ""));
        const key = (options.draft ? "draft:" : "") + row.lap + ":" + column.id;
        let budget = open.has(key) ? Infinity : 12;
        // The host agent's steps of a stage it is through, each done or skipped (a run without behavior knowledge
        // skips that step) and none failed, blocked or warned: one line that opens at a click. They were the
        // tallest cell of the flow for the rest of the run, hours after the last of them ended.
        const listed = cell.batches.flatMap(batch => batch.steps);
        const looks = listed.map(position => stepLook(steps[position]));
        const settled = cell.state === "done" && listed.length >= HOST_FOLD && cell.batches.every(batch => batch.by === "host")
          && looks.every(look => look === "good" || look === "neutral" || look === "skipped");
        if (settled && !open.has(key)) {
          const left = looks.filter(look => look === "skipped").length;
          const done = count(listed.length - left, "1 step done", "{n} steps done") + (left ? " · " + T("{n} skipped", {n: left}) : "");
          const all = button("chip2 fsum", done, () => { open.add(key); render(last); });
          all.append(dot("done", "good"), h("span", "chip2-t", done));
          all.title = listed.map(position => stepLabel(steps[position], name)).join(", ");
          all.setAttribute("aria-expanded", "false");
          card.append(h("div", "fbatch by-host", h("span", "ftag", T("host agent")), all));
          line.append(h("div", "fcell", card));
          continue;
        }
        for (const batch of cell.batches) {
          if (budget <= 0) break;
          // The steps of the mainline a round delegated stand under that round, marked as the mainline's.
          const group = h("div", "fbatch by-" + batch.by + (batch.follow ? " follow" : ""));
          const tag = h("span", "ftag", batch.by === "controller" && batch.round != null
            ? "R" + batch.round + (batch.through !== batch.round ? "–" + batch.through : "") + (batch.follow ? " · " + T("mainline") : "")
            : batch.by === "policy" ? policyWord(options.strategy) : batch.by === "owner" ? T("owner") : batch.by === "host" ? T("host agent") : words(batch.by));
          if (batch.follow) tag.title = T("Steps of the mainline that round {n} delegated to it (follow)", {n: batch.round});
          group.append(tag);
          for (const position of batch.steps.slice(0, budget))
            group.append(chip(steps[position], position, name, grid.focusStep, options.draft ? "draft:" + position : steps[position].n,
              options.progress));
          budget -= batch.steps.length;
          card.append(group);
        }
        const extra = [];
        if (settled) { const fewer = button("text-button", T("Show fewer"), () => { open.delete(key); render(last); }); fewer.textContent = T("Show fewer"); extra.push(fewer); }
        if (cell.hidden && !open.has(key)) extra.push(button("text-button", T("+{n} more", {n: cell.hidden}), () => { open.add(key); render(last); }));
        if (cell.lookups.length) extra.push(h("span", "flook", count(cell.lookups.length, "1 lookup", "{n} lookups")));
        if (cell.idle.length) {
          const note = h("span", "flook", count(cell.idle.length, "1 step not configured", "{n} steps not configured"));
          note.title = cell.idle.map(position => stepLabel(steps[position], name)).join(", ");
          extra.push(note);
        }
        if (cell.state === "queued") extra.push(h("span", "flook", T("planned")));
        if (extra.length) card.append(h("div", "fextra", ...extra));
        line.append(h("div", "fcell", card));
      }
      return line;
    }

    function renderFlow(view, flow, catalog) {
      const name = names(catalog), grid = layout(flow, catalog), steps = flow.steps || [];
      const box = $("flow");
      const stageTitle = hooks.stageTitle || (title => title);
      box.style.setProperty("--cols", String(grid.columns.length));
      const head = h("div", "frow fhead");
      head.append(h("div", "fgutter"));
      for (const [index, column] of grid.columns.entries()) {
        const label = String(index + 1).padStart(2, "0") + " " + stageTitle(column.title) + ": " + T(column.state)
          + (column.does ? " · " + T(column.does) : "");
        const node = button("fstage role-" + column.role + " s-" + column.state + (column.id === grid.focusStage ? " here" : "")
          + (column.id === hooks.selectedStage?.() ? " selected" : ""), label, () => hooks.onStage && hooks.onStage(column.id));
        node.append(h("span", "fnum", String(index + 1).padStart(2, "0")), h("span", "fname", stageTitle(column.title)),
          h("span", "fstate", dot(column.state, column.state === "done" ? "good" : "neutral"), T(column.state)
            + (column.visits > 1 ? " · " + T("{n} visits", {n: column.visits}) : "")));
        head.append(node);
      }
      const rows = [head];
      const hide = !earlier && grid.rows.length > 6 ? grid.rows.length - 6 : 0;
      if (hide) rows.push(h("div", "frow fmore", h("div", "fgutter"), button("text-button", T("Show {n} earlier laps", {n: hide}), () => { earlier = true; render(last); })));
      // A pair's draft job writes the first implementation while the run's first lap freezes the contract:
      // its steps stand under that lap, in the same columns. One row, and in parallel mode, where it goes on
      // to compare and repair, one more for each time it went back, which says why as a lap of the run does.
      const draft = view.draft && (view.draft.visits || []).length ? view.draft : null;
      const beside = draft ? layout({steps: draft.steps, visits: draft.visits, focus: {step: draft.focus}}, catalog) : null;
      for (const row of grid.rows.slice(hide)) {
        const gutter = h("div", "fgutter", h("b", "", T("Lap {n}", {n: row.lap + 1})));
        if (row.lap > 0) gutter.append(h("span", "fback", "↩ " + (row.reason ? T(row.reason) : T("back to {stage}", {stage: stageTitle(name.stage(row.first).title)}))));
        // In a pair the first lap is two jobs' at once: the run's own row says which it is, and a rail joins the rows.
        const paired = row.lap === 0 && Boolean(beside);
        if (paired) gutter.append(h("span", "fjob", T("Main job")));
        // What the step that runs reports of itself (job.step_progress): a comparison's checks, under its step.
        rows.push(lapRow(row, grid, steps, name, gutter, {strategy: flow.strategy, pair: paired, progress: (view.job || {}).step_progress || null}));
        if (row.lap === 0 && beside) for (const [index, other] of beside.rows.entries()) {
          // Its first row needs no word for it: the rail that joins the two rows says that they work at the same time.
          const label = h("div", "fgutter", h("b", "", T("Draft job")), index === 0 ? null
            : h("span", "fback", "↩ " + (other.reason ? T(other.reason) : T("back to {stage}", {stage: stageTitle(name.stage(other.first).title)}))));
          label.title = draftCompared(draft)
            ? T("Writes the first implementation while the main job freezes the contract, then compares and repairs it until the main job seals (parallel mode); the main job compares what it imports itself")
            : T("Writes the first implementation while the main job freezes the contract");
          rows.push(lapRow(other, {...beside, columns: grid.columns}, draft.steps, name, label,
            {strategy: "controller", draft: true, pair: true, progress: draft.step_progress || null}));
        }
      }
      if (!grid.rows.length) rows.push(h("p", "fempty", T("Nothing has happened yet.")));
      // The legend explains what this run's flow shows and nothing else: the dots its steps have (a
      // flow without a failure explains no red dot), and rounds only for a job with a controller.
      const drawn = (rows, list) => rows.flatMap(row => Object.values(row.cells)).flatMap(cell => cell.batches)
        .flatMap(batch => batch.steps).map(position => list[position]);
      const shown = [...drawn(grid.rows, steps), ...(beside ? drawn(beside.rows, draft.steps) : [])];
      const looks = new Set(shown.map(stepLook));
      for (const look of ["good", "bad", "warn", "running", "neutral", "skipped", "planned"]) $("legend-" + look).hidden = !looks.has(look);
      $("legend-rounds").hidden = !steps.some(step => step.by === "controller" && step.round != null);
      // A condition that was not met, and steps a round delegated to the mainline (a page served before them has no entry).
      const shows = (id, shown) => { const node = $(id); if (node) node.hidden = !shown; };
      shows("legend-untriggered", looks.has("untriggered"));
      shows("legend-follow", steps.some(step => step.kind === "tool" && step.follow != null));
      shows("legend-together", Boolean(beside) || shown.some(step => groupAuthors(step).length));
      $("legend-steps").hidden = !looks.size;
      if (grid.omitted) rows.push(h("p", "fempty", T("{n} earlier steps are not shown", {n: grid.omitted})));
      box.replaceChildren(...rows);
    }

    /* Where the owner answers a question the job waits for: a box and a button under the question. What was typed
       is kept while the page is drawn again (it is, with every answer of the server), and is gone once sent. */
    const drafts = new Map();
    function answerBox(ask) {
      const box = doc.createElement("textarea");
      box.className = "now-answer-t"; box.rows = 2; box.value = drafts.get(ask.id) || "";
      box.setAttribute("aria-label", T("Your answer")); box.placeholder = T("Your answer");
      box.addEventListener("input", () => drafts.set(ask.id, box.value));
      const send = button("button now-answer-b", T("Send the answer"), async () => {
        const text = (box.value || "").trim();
        if (!text || send.disabled) return;
        send.disabled = true;
        if (await hooks.onAnswer(ask, text)) drafts.delete(ask.id); else send.disabled = false;
      });
      send.textContent = T("Send the answer");
      return h("div", "now-answer", box, send);
    }

    function renderNow(view, flow, catalog) {
      const name = names(catalog), line = sentence(view, flow, catalog, hooks.pauseText, hooks.stepProgress, hooks.stepLimit, hooks.endedText), actor = line.actor ? name.actor(line.actor) : null;
      const focus = flow.focus || {};
      const who = actor ? h("span", "who a-" + actor.id + " k-" + actor.kind, mark(actor.kind), T(actor.title)) : null;
      const timer = h("span", "since"); timer.id = "since"; timer.dataset.since = line.since || "";
      // What a job that waits needs from its owner (the open question itself, what stopped the job), from the page's own records.
      const needs = line.state === "attention" && hooks.pauseNeeds ? hooks.pauseNeeds(view) : [];
      const asked = needs.length ? h("ul", "now-needs", ...needs.map(need => h("li", "", h("b", "", need.label), " ", need.text,
        need.ask && hooks.onAnswer ? answerBox(need.ask) : null))) : null;
      // What the owner can do about it stands here too (the job's resume), not only under the stage's detail.
      const can = line.state === "attention" && hooks.nowActions ? hooks.nowActions(view) : [];
      const acts = can.length ? h("div", "now-acts", ...can) : null;
      // A run that has ended says what it delivered where its owner looks first; the page's own records hold the numbers.
      const facts = line.state === "ended" && hooks.resultFacts ? hooks.resultFacts(view) : [];
      // A fact may be a way on (the report of the delivery, opened beside the page) and may say one thing more of its value.
      const said = fact => {
        if (!fact.href) return fact.value;
        const a = h("a", "now-fact-link", fact.value);
        a.href = fact.href; a.target = "_blank"; a.rel = "noopener noreferrer";
        return a;
      };
      const result = facts.length ? h("dl", "now-facts", ...facts.map(fact => h("div", "", h("dt", "", fact.label),
        h("dd", "", said(fact), fact.note ? h("span", "now-fact-note", fact.note) : null)))) : null;
      // Of a delivery that leaves capabilities out because nothing on this machine can verify them: which, and what
      // to type to keep them. It stands first under the status, before the job's own summary: code that is not in
      // the edition is what its owner has to know before any number.
      const dropped = line.state === "ended" && hooks.droppedNote ? hooks.droppedNote(view) : null;
      const left = dropped ? h("p", "now-sub now-dropped", h("b", "", dropped.text), " ", dropped.how) : null;
      // Of a delivery with gaps: whether anything failed, or the gaps are only checks nobody configured.
      const note = line.state === "ended" && hooks.endNote ? hooks.endNote(view) : null;
      const noted = note && note.text ? h("p", "now-sub now-note" + (note.quiet ? " quiet" : ""), note.text) : null;
      // The stage's detail holds what the sentence points at: the selection page, or the delivery.
      const goes = line.state === "attention" && focus.what === "submit" ? T("Go to the selection ↓") : facts.length ? T("Delivery details ↓") : "";
      const way = goes ? button("text-button now-jump", goes, () => jump("detail")) : null;
      if (way) way.textContent = goes;
      const main = h("div", "now-main s-" + line.state, who,
        h("div", "now-text", h("p", "now-line", line.text, " ", timer), left, line.sub ? h("p", "now-sub", line.sub) : null, noted, asked, acts, result, way));
      // A pair's draft job works at the same time as the run's own job: what it does stands under the run's line.
      const other = draftSentence(view, catalog, hooks.stepProgress);
      // How long its step has run, as the run's own line says of its step.
      const also = h("span", "since"); also.id = "since-draft"; also.dataset.since = (other && other.since) || "";
      since = [timer, ...(other && other.since ? [also] : [])];
      const beside = other ? h("div", "now-beside s-" + other.state, h("span", "who a-author", T("Draft job")),
        h("div", "now-text", h("p", "now-line2", other.text, ...(other.since ? [" ", also] : [])),
          other.sub ? h("p", "now-sub", other.sub) : null)) : null;
      const track = h("ol", "miles");
      // The first milestone not reached is the one the run works toward, until the run has ended: it is marked.
      let toward = line.state !== "ended";
      for (const milestone of flow.milestones || []) {
        const state = milestone.reached ? (milestone.state || "done") : "pending";
        const next = toward && !milestone.reached;
        if (next) toward = false;
        track.append(h("li", "mile s-" + state + (next ? " next" : ""), dot(state, state === "done" ? "good" : "neutral"), h("span", "", T(milestone.title))));
      }
      $("now").replaceChildren(...[main, beside, track].filter(Boolean));
      tick();
    }
    let since = [];  // the timers drawn last: the run's own step, and that of a pair's draft job
    function tick() {
      for (const node of since) {
        const started = Date.parse(node.dataset.since);
        node.textContent = Number.isFinite(started) ? "· " + seconds(Math.max(0, (nowMs() - started) / 1000)) : "";
      }
    }

    /* The actors as a hierarchy: one row for each layer, a line between two rows that says how work
       passes down it, and the hand-over in flight drawn as a moving line through the actors it joins.
       An actor that has no part in this run keeps its place, dimmed. Clicking one opens its last step. */
    function renderAgents(flow, catalog) {
      const tree = hierarchy(flow, catalog), steps = flow.steps || [];
      const openStep = row => { const step = row.last != null ? steps[row.last] : null; if (step) { picked = step.n; hooks.onStep && hooks.onStep(step); render(last); } };
      const total = tree.tiers.reduce((sum, tier) => sum + tier.nodes.length, 0);
      const toggle = button("text-button agents-toggle", layers ? T("Show only who is working") : T("Show all {n} agents in their layers", {n: total}),
        () => { layers = !layers; remember(LAYERS_KEY, layers ? "open" : "closed"); render(last); });
      toggle.textContent = layers ? T("Show only who is working") : T("Show all {n} agents in their layers", {n: total});
      toggle.setAttribute("aria-expanded", String(layers));
      $("agents").className = "agents" + (layers ? "" : " compact");
      if (!layers) {
        // The short form: who hands work to whom right now, and what it is.
        const now = chain(flow, catalog), line = h("div", "chain" + (now.direction ? " d-" + now.direction : ""));
        now.nodes.forEach((row, index) => {
          if (index) line.append(h("span", "chain-arrow", "→"));
          const node = button("chain-node st-" + row.state + " a-" + row.id + " k-" + row.kind, [row.title + ": " + row.stateLabel, row.does].filter(Boolean).join(" · "), () => openStep(row));
          node.append(mark(row.kind), h("b", "", row.title), h("span", "agent-st", row.state === "active" ? h("span", "spin") : null, row.stateLabel));
          if (row.sessions) node.append(sessionMarks(row.sessions));
          line.append(node);
        });
        if (!now.nodes.length) line.append(h("span", "chain-none", T("Nobody is working now")));
        if (now.note) line.append(h("b", "chain-note", now.note));
        $("agents").replaceChildren(h("div", "agents-head", h("h2", "sub", T("Agents")), line, toggle));
        return;
      }
      const box = h("div", "tiers" + (tree.direction ? " d-" + tree.direction : ""));
      for (const [index, tier] of tree.tiers.entries()) {
        const next = tree.tiers[index + 1], link = tier.link;
        // A line says how work passes down it. While the run waits for someone above, the line it reaches
        // them by says so instead, and the lines on the way say nothing.
        if (link) box.append(h("div", "tlink" + (link.live ? " moving d-" + link.live : ""), h("span", "tlink-pad"),
          h("div", "tlink-in", h("i", "tline"), link.live === "up" ? (link.call ? h("span", "tlabel", "↑ ", h("b", "tcall", link.call)) : null)
            : h("span", "tlabel", "↓ " + link.label, link.call ? h("b", "tcall", link.call) : null))));
        // Several actors in a layer: each joins the line above and the line below through a short stub.
        const many = tier.nodes.length > 1, fanUp = many && Boolean(link), fanDown = many && Boolean(next);
        const list = h("ul", "tier-nodes");
        for (const row of tier.nodes) {
          const card = button("agent st-" + row.state + " a-" + row.id + " k-" + row.kind + (row.onPath ? " on-path" : ""),
            [row.title + ": " + row.stateLabel, row.count, row.does].filter(Boolean).join(" · "), () => openStep(row));
          card.append(h("span", "agent-h", mark(row.kind), h("b", "", row.title),
            h("span", "agent-st", row.state === "active" ? h("span", "spin") : null, row.stateLabel)),
            h("span", "agent-now", row.now || row.does));
          if (row.sessions) card.append(sessionMarks(row.sessions));
          list.append(h("li", "tnode",
            fanUp ? h("i", "tstub" + (row.onPath && link.live ? " moving d-" + link.live : "")) : null, card,
            fanDown ? h("i", "tstub" + (row.onPath && next.link.live ? " moving d-" + next.link.live : "")) : null));
        }
        box.append(h("div", "tier" + (fanUp ? " fan-up" : "") + (fanDown ? " fan-down" : "") + (tier.title ? "" : " plain"),
          tier.title ? h("div", "tier-h", h("span", "tier-k", T("Layer {n}", {n: index + 1})), h("b", "", tier.title),
            tier.does ? h("span", "tier-d", tier.does) : null) : null, list));
      }
      $("agents").replaceChildren(h("div", "agents-head", h("h2", "sub", T("Agents")),
        h("p", "agents-note", T("Work passes down from layer to layer; the moving line is the hand-over in flight.")), toggle), box);
    }

    let moreBudgets = false;  // whether the reader opened the rest of the counts (kept while the page is drawn again)
    function renderProgress(view, flow) {
      const found = budgets(flow, nowMs() / 1000, view.draft);
      const drawn = row => {
        const item = h("li", "bud", h("span", "bud-l", row.label), h("span", "bud-v", row.value));
        if (row.ratio != null) { const bar = h("span", "bud-bar", h("i")); bar.firstChild.style.width = Math.round(row.ratio * 100) + "%"; item.append(bar); }
        return item;
      };
      // The tokens and the time stand; the rounds, the calls and the job's settings are one line that opens.
      // (A job whose records count neither shows all it has, as before.)
      const first = found.filter(row => row.main), rest = first.length ? found.filter(row => !row.main) : [];
      const rows = (first.length ? first : found).map(drawn);
      let more = null;
      if (rest.length) {
        more = doc.createElement("details");
        more.className = "bud-more"; more.open = moreBudgets;
        more.addEventListener("toggle", () => { moreBudgets = more.open; });
        more.append(h("summary", "", T("More counts and settings") + " · " + rest.length), h("ul", "bud-list", ...rest.map(drawn)));
      }
      // Said once, where the job's settings are, and not under every sentence of the run.
      const away = (flow.lanes || []).some(lane => lane.actor === "owner" && lane.state === "away");
      $("progress").hidden = !rows.length;  // before a job there is nothing to count
      $("progress").replaceChildren(...[h("h2", "sub", T("Progress")), h("ul", "bud-list", ...rows), more,
        away ? h("p", "bud-none", T("The controller's questions do not pause this job: they are recorded and it goes on")) : null].filter(Boolean));
    }

    /* Every step, newest first. Closed as the page opens: one line says how many steps there are and
       which is the newest; the flow above already draws them. */
    function renderActivity(flow, catalog) {
      const every = feed(flow, catalog, "all"), newest = every.find(row => row.state !== "queued");  // a call that waits has not happened
      const label = listed ? T("Hide the steps") : T("Show every step");
      const toggle = button("text-button act-toggle", label, () => { listed = !listed; remember(ACTIVITY_KEY, listed ? "open" : "closed"); render(last); });
      toggle.textContent = label;
      toggle.setAttribute("aria-expanded", String(listed));
      $("activity").className = "activity" + (listed ? "" : " compact");
      if (!listed) {
        const summary = newest ? count(every.length, "1 step", "{n} steps") + " · " + [clock(newest.at), newest.actorTitle, newest.label].filter(Boolean).join(" ")
          : T("Nothing has happened yet.");
        $("activity").replaceChildren(h("div", "act-head", h("h2", "sub", T("Activity")), h("span", "act-sum", summary), toggle));
        return;
      }
      const tabs = h("div", "seg");
      // The last tab is the run's events as they were recorded (the page's hook has them): the words of the host
      // agent and of the job, which the steps before it are read from.
      const said = hooks.events ? hooks.events(last.view) : null;
      if (!said && filter === "events") filter = "all";
      for (const [key, label] of [["all", "All"], ["decisions", "Decisions"], ["tools", "Tools"], ["people", "People"], ...(said ? [["events", "Events"]] : [])]) {
        const node = button("seg-b", T(label), () => { filter = key; render(last); });
        node.textContent = T(label); node.setAttribute("aria-pressed", String(filter === key));
        tabs.append(node);
      }
      if (filter === "events") {
        const lines = said.slice(0, 200).map(row => h("li", "act k-event", h("time", "", row.time), h("span", "act-n", row.stage || "—"),
          h("span", "act-main", h("span", "act-said", row.message), row.phase ? h("span", "act-note", row.phase) : null)));
        $("activity").replaceChildren(h("div", "act-head", h("h2", "sub", T("Activity")), tabs, toggle),
          h("ol", "act-list", ...(lines.length ? lines : [h("li", "empty", T("No events yet."))])));
        return;
      }
      const stageTitle = hooks.stageTitle || (title => title);
      const rows = feed(flow, catalog, filter).slice(0, 200).map(row => {
        const item = h("li", "act k-" + row.kind + " s-" + row.state + (row.n === picked ? " picked" : ""));
        item.append(h("time", "", clock(row.at)), dot(row.state, row.tone, row.look), h("span", "act-who a-" + row.actor, row.actorTitle),
          h("span", "act-main", h("b", row.kind === "tool" ? "mono" : "", row.label),
            row.outcome ? h("span", "act-out t-" + row.tone, row.outcome) : null,
            row.seconds != null ? h("span", "act-note", seconds(row.seconds)) : null,
            ...row.notes.map(note => h("span", "act-note", note))),
          h("span", "act-stage", row.stageTitle ? stageTitle(row.stageTitle) : ""));
        if (row.id) item.title = row.id;  // the handle the records and the tools' documentation use
        return item;
      });
      $("activity").replaceChildren(h("div", "act-head", h("h2", "sub", T("Activity")), tabs, toggle),
        h("ol", "act-list", ...(rows.length ? rows : [h("li", "empty", T("Nothing has happened yet."))])));
    }

    function render(state) {
      if (!state) return;
      last = state;
      const {view, catalog} = state, flow = view.flow;
      if (!flow) return;
      renderNow(view, flow, catalog);
      renderFlow(view, flow, catalog);
      renderAgents(flow, catalog);
      renderProgress(view, flow);
      renderActivity(flow, catalog);
    }
    return {render: (view, catalog) => render({view, catalog}), tick};
  }

  return {LOCALES, ZH, LANE_STATE, setLocale, T, names, stepLabel, chosenBy, lapReason, stepLook, conditionText, stopText, delegationNotes,
    layout, firstSentence, sentence, draftSentence, draftCompared, groupAuthors, stepSessions, listedSessions, sessionWord, checksProgress,
    liveLeaves, designersNow, groupLine, layerText, factsText, lanes, hierarchy, chain, feed, budgets, mount};
});
