// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* The trajectory page: draws what nanolize.trajectory recorded of one run or of several.
   The data stands in the page (script#trajectory-data) or is read from trajectory files the reader
   opens in the browser; nothing is loaded from a network and nothing is sent.
   Nothing here knows which stages, actors or tools exist: each trajectory's catalog names them.
   The page shows the run at a moment chosen on its timeline: what ran then (momentAt), who worked
   on which capability (marksAt) and the function graph as it stood (graphAt). The graph is drawn by
   the run page's own panel (run-graph.js, which stands in the page beside this script): the page
   answers the panel's one request with the graph of the moment and asks it to read again.
   Pure functions (timeScale, pack, lanes, blocks, callLine, tiles, matches, momentAt, graphAt,
   marksAt, boundaries, timeAt, facts and the formats) are exported for tests; the browser part
   builds DOM nodes with textContent only, since every text of a trajectory (a reason, an
   instruction, a check's name) is untrusted. */
(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.NanolizeTrajectory = api;
  if (typeof document !== "undefined" && document.getElementById("trajectory-data")) api.start(document);
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  const LOCALES = ["en", "zh-CN"];
  const ZH = {
    "Trajectory": "轨迹", "Compare": "对比", "Main job": "主作业", "Draft job": "草稿作业",
    "Summary": "概览", "Timeline": "时间线", "Steps": "逐步记录", "Candidates": "候选版本", "Model sessions": "模型会话",
    "Before the job": "提交之前", "Events": "事件", "Owner": "Owner",
    // stages, actors and tools (run_flow's names)
    "Discover": "发现", "Select scope": "选择范围", "Freeze contract": "冻结契约", "Rewrite": "重写", "Verify & repair": "验证与修复", "Deliver": "交付",
    "Host agent": "Host agent", "Controller": "Controller", "Fixed order": "固定顺序", "Job worker": "Job worker", "Author": "Author",
    "Test agents": "测试 agent", "Verifier": "验证方",
    "Create the workspace": "创建工作区", "Prepare the environment": "准备环境", "Capture the original baseline": "采集原版基线",
    "Design missing tests": "设计缺少的测试", "Seal the contract": "封存契约", "Save a diagnostic contract": "保存诊断契约",
    "Settle what cannot be verified": "处理本机没法验证的功能",
    "Request a revision": "请求修订", "Author call": "调用 author", "Save the candidate": "保存候选版本",
    "Restore a candidate": "恢复候选版本", "Merge candidate parts": "合并候选版本的部分文件",
    "Select the candidate to deliver": "选定要交付的候选版本", "List a candidate's files": "列出候选版本的文件",
    "Compare two candidates": "比较两个候选版本", "Create an implementation workspace": "创建实现工作区",
    "Call authors in parallel": "并行调用 author", "Run a parallel group": "运行并行组", "Read the workspaces": "读取工作区状态",
    "Save a workspace's candidate": "保存工作区的候选版本", "Run the checks": "运行检查", "Compare with the original": "与原版比较",
    "Import the draft job's code": "导入草稿作业的代码", "End the draft job": "结束草稿作业", "Check installation": "检查安装",
    "Compare performance": "与原版比较性能", "Time the checks": "测量检查耗时", "Read the coverage audit": "读取覆盖审计",
    "Measure the code": "测量代码规模", "Evaluate acceptance": "评估验收", "Record an open question": "记录未决问题",
    "Ask the owner": "向 owner 提问", "Flag a check": "标记一项检查", "Read the run state": "读取运行状态",
    "Read an operation": "读取一次操作", "Read the operation history": "读取操作历史", "Read the feedback history": "读取反馈历史",
    "Read the knowledge": "读取知识", "Cancel an operation": "取消一次操作",
    "Test environment": "测试环境", "Static evidence": "静态证据", "Structure index": "结构索引", "Capability map": "能力图",
    "Behavior knowledge": "行为知识", "Bind to the index": "绑定到索引", "Scope plan": "范围规划", "Readiness audit": "就绪审计", "Prerequisites": "前置条件",
    // header and tiles
    "job {id}": "作业 {id}", "parallel mode": "并行模式", "controller": "controller", "fixed order": "固定顺序", "not submitted": "尚未提交",
    "recorded while the job was still running": "记录时作业还在运行", "public detail": "公开级别",
    "Run time": "运行时间", "{n} active": "其中活跃 {n}", "Controller rounds": "Controller 轮数", "{n} deciding": "决策用时 {n}",
    "Tool calls": "工具调用", "{n} did not end ok": "{n} 次没有正常结束", "all ended ok": "全部正常结束",
    "Model sessions ": "模型会话", "{n} of model time": "模型用时合计 {n}", "Tokens": "Tokens", "{n} output": "输出 {n}",
    "Cost": "花费", "as the runners reported": "按 runner 报告的金额", "a lower bound": "下限：有会话没有报告金额",
    "Size": "体积", "of the original": "相对原版", "{n} tokens, target {t}": "{n} tokens，目标 {t}",
    "{n} comparisons": "{n} 次比较", "Checks passed": "检查通过", "in the last full comparison": "最近一次全量比较",
    "record too large ({bytes} bytes)": "记录过大（{bytes} 字节）",
    // result
    "Result": "结果", "Status": "状态", "Delivered candidate": "交付的候选版本", "Gaps": "缺口", "no gap": "没有缺口",
    "Behavior": "行为", "Installation": "安装", "Author calls": "Author 调用", "Repairs": "修复", "Optimizations": "优化",
    "Restores": "恢复", "Refused saves": "被拒的保存", "Branch": "分支", "No result yet": "还没有结果",
    "The job has not delivered.": "作业尚未交付。", "{n} of {total} tokens": "{n} / {total} tokens", "target {n}": "目标 {n}",
    "Size against the original": "相对原版的体积", "Settings": "设置", "Retain target": "体积目标", "Checks": "检查",
    "{b} behavior, {d} delivery, {i} installation": "行为 {b}，交付 {d}，安装 {i}", "Capabilities": "能力节点", "{n} declared, {x} excluded": "共 {n} 个，排除 {x} 个",
    "Runners": "Runner", "Limits": "上限", "{n} rounds": "{n} 轮", "on": "开", "off": "关", "up to {n} authors": "最多 {n} 个 author",
    "Parallel mode": "并行模式", "nanolize": "nanolize",
    // timeline
    "Zoom": "缩放", "Fit": "适应宽度", "Fold idle time": "折叠空闲时间", "Time (UTC)": "时间（UTC）",
    "Function graph": "功能图", "At this moment": "这一刻", "Play": "播放", "Pause": "暂停", "Speed": "速度", "whole run in a minute": "一分钟放完整次运行",
    "To the start": "到开头", "To the end": "到结尾", "To the step before": "到上一步", "To the next step": "到下一步",
    "the end of the record": "记录的结尾", "{time} after the job began": "作业开始后 {time}", "before the job": "作业开始之前",
    "Status": "状态", "Stage": "阶段", "Running": "正在运行", "nothing": "没有", "none": "没有", "How far": "进度",
    "the controller chooses round {n}": "controller 正在选第 {n} 轮的调用", "{done} of {total} checks done": "{total} 项检查完成 {done} 项",
    "knockouts: {done} of {total} leaves": "knockout：{total} 个叶子完成 {done} 个", "round {n}": "第 {n} 轮",
    "Model sessions at work": "正在工作的模型会话", "Used so far": "到这一刻的用量", "{sessions} sessions ended · {tokens} tokens": "{sessions} 个会话已结束 · {tokens} token",
    "Newest comparison": "最近一次对比", "{passed} of {total} checks passed": "{total} 项检查通过 {passed} 项", "Last event": "最近的事件",
    "designing tests": "正在设计测试", "repairing": "正在修复", "writing": "正在编写", "optimizing": "正在优化", "reviewing": "正在审查", "completed": "已完成", "not completed": "未完成",
    "Open trajectory files": "打开 trajectory 文件", "No nanolize trajectory: {names}": "不是 nanolize trajectory：{names}",
    "This page holds no trajectory. Open one that nanolize trajectory record wrote, or drop it here: it is read in this browser and sent nowhere.":
      "这个页面里还没有 trajectory。请打开一个由 nanolize trajectory record 写出的文件，或把它拖到这里：它只在这个浏览器里读取，不会发送到任何地方。",
    "Job records": "作业记录", "The frozen contract": "冻结的契约", "Counters": "计数", "Quality": "质量", "The delivered copy": "交付的副本",
    "Scope check": "范围检查", "Unresolved": "未解决", "Entries": "条目", "{n} entries": "{n} 条",
    "What the job recorded of the contract it froze, its limits and its counters, as they stood when this was recorded. Each line is a record under its own name.":
      "作业对它冻结的契约、它的上限和计数所做的记录，是录制这份 trajectory 时的状态。每一行是一条记录，用的是记录自己的名字。",
    "What ran when. A bar is as long as its step took; its color says how it ended. Click a bar to open the step. The line is the moment the page shows: click the time axis or drag along it to move it, or let it play.":
      "什么时候跑了什么。条的长度是这一步的用时，颜色表示它怎么结束；点一条可以打开对应的步骤。竖线是页面当前显示的那一刻：点时间轴或沿着它拖动可以移动，也可以让它自己播放。",
    "The repository's capabilities and their tests as they stood at the moment chosen above: the original's results once the baseline was captured, then each round's. A frame says who works on a capability then. Click a capability for its checks and every test.":
      "仓库的各个能力和它们的测试在上面选定的那一刻的情况：采集基线之后是原版的结果，之后是每一轮的结果。带框的能力表示那一刻有人在处理它。点一个能力可以看到它的检查和每一个测试。", "Stage": "阶段",
    "Owner & worker": "Owner 与 worker", "Tool calls ": "工具调用", "sessions": "会话", "{n} idle": "空闲 {n}",
    "How it ended": "怎么结束的", "done": "完成", "failed or regressed": "失败或回归", "gaps, blocked or not run": "有缺口、被拒或未运行",
    "no verdict": "没有结论", "running": "运行中", "Stages": "阶段", "lap {n}": "第 {n} 圈",
    "Worker started": "worker 启动", "Worker resumed": "worker 续跑", "Owner: {name}": "Owner：{name}",
    "The controller asked the owner": "controller 向 owner 提问", "The owner answered": "owner 回答了",
    "Round {n}": "第 {n} 轮", "decided in {n}": "决策用时 {n}", "no time recorded": "没有记录时间",
    "No step has a recorded time yet.": "还没有带时间记录的步骤。",
    // steps
    "Every round and every call, in order. A round shows why the controller chose its calls; open a call for its parameters, its result and what its records say.":
      "按顺序列出每一轮和每一次调用。每一轮写明 controller 为什么这样选；点开一次调用可以看它的参数、结果和记录摘要。",
    "Search steps, reasons, instructions…": "搜索步骤、理由、指令…", "All": "全部", "Problems": "有问题的", "Authors": "Author", "Comparisons": "比较",
    "Open all": "全部展开", "Close all": "全部收起", "{n} of {total} calls shown": "显示 {n} / {total} 次调用",
    "Mainline": "主线", "Called by the owner": "Owner 手动调用", "steps no round chose": "不是某一轮选的步骤",
    "advised: {tool}": "建议：{tool}", "followed": "已采纳", "not followed": "未采纳", "corrected once": "纠正过一次",
    "{n} tokens": "{n} tokens", "{n} cached": "缓存 {n}", "no usable answer ({outcome})": "没有可用的回答（{outcome}）",
    "then the mainline up to {stage}": "之后交给主线，直到 {stage}", "then the mainline": "之后交给主线",
    "The controller's reason": "Controller 的理由", "Before this round a delivery would be": "这一轮之前，如果交付会是",
    "best reachable": "尽力可达", "not triggered": "未触发", "pending": "等待中", "dropped": "被丢弃",
    "if call {n} ended {outcomes}": "仅当第 {n} 个调用的结果是 {outcomes}", "background": "后台",
    "screen": "筛查", "full comparison": "全量比较", "{p} of {t} checks passed": "{t} 项检查通过 {p} 项", "{n} checks failed": "{n} 项检查没过",
    "{n} of the original": "原版的 {n}", "{n} requests": "{n} 个请求", "{n} checks named": "点名 {n} 项检查",
    "+{a} ~{m} −{r} files": "文件 +{a} ~{m} −{r}", "requires {word}": "要求 {word}", "{n} leaves": "{n} 个叶子", "{n} parts": "{n} 个部分",
    "{n} capabilities": "{n} 个能力节点", "{n} issues": "{n} 个问题", "ran on {id}": "运行在 {id} 上", "made {id}": "产生 {id}",
    "Call": "调用", "Tool": "工具", "Chosen by": "由谁选择", "the controller, round {n}": "controller，第 {n} 轮",
    "the mainline, after round {n}": "主线，承接第 {n} 轮", "the mainline": "主线", "the fixed order": "固定顺序", "the owner": "owner",
    "Started": "开始", "Took": "用时", "Outcome": "结果", "Ran on": "运行在", "Made": "产生", "Condition": "条件", "Artifacts": "记录",
    "Instructions to the author": "给 author 的指令", "Parameters": "参数", "Result ": "结果", "What its records say": "记录摘要",
    "Sessions": "会话", "Error": "错误", "Detail": "摘要字段", "no parameters": "没有参数",
    "Not passed": "没过的检查", "Check": "检查", "Files": "文件", "added": "新增", "modified": "修改", "removed": "删除",
    "Same as the original": "与原版相同的比例", "this call {a}, all drafts {b} (limit {l})": "这次调用 {a}，全部草稿 {b}（限制 {l}）",
    "and {n} more": "还有 {n} 个",
    // candidates and comparisons
    "Every candidate the job saved, and every comparison with the original.": "作业保存过的每个候选版本，以及每一次与原版的比较。",
    "Checks passed in each comparison": "每次比较通过的检查", "Full comparisons in blue, screens of named checks in gray.": "蓝色是全量比较，灰色是只跑点名检查的筛查。",
    "Size at each comparison": "每次比较时的体积", "Tokens of source and configuration; the line marks the target.": "源码加配置的 token 数；横线是目标。",
    "Candidate": "候选版本", "Saved": "保存时间", "How it was made": "怎么来的", "From": "来源", "Comparison": "比较", "Accepted": "验收",
    "Why": "说明", "current": "当前", "selected": "已选定", "delivered": "已交付", "yes": "是", "no": "否",
    "Record": "记录", "Time": "时间", "Scope": "范围", "full": "全量", "targeted": "筛查", "Passed": "通过", "Not passed ": "没过",
    "Tokens ": "Tokens", "Target": "目标", "No candidate yet.": "还没有候选版本。", "No comparison yet.": "还没有比较。",
    "restored from {id}": "从 {id} 恢复", "parts of {ids}": "合并 {ids} 的部分", "group {id}": "并行组 {id}", "request {n}": "请求 {n}",
    // sessions
    "Every model session the job started, by role. Time is the sessions' own time added up; sessions that ran at once count each.":
      "作业启动的每个模型会话，按角色汇总。用时是各会话自己的用时相加，同时运行的会话各算各的。",
    "Role": "角色", "Sessions ": "会话数", "Time ": "用时", "Input tokens": "输入 tokens", "of which cached": "其中缓存", "Output tokens": "输出 tokens",
    "Total": "合计", "All {n} sessions": "全部 {n} 个会话", "Start": "开始", "Model": "模型", "Step": "步骤", "Turns": "轮次", "Exit": "退出码",
    "No model session was recorded.": "没有记录到模型会话。", "–": "–",
    // host and events
    "What the host agent reported before the job existed: discovery and the selection.": "作业创建之前 host agent 报告的内容：发现阶段和范围选择。",
    "Reported steps": "报告的步骤", "Reported numbers": "报告的数字", "No run page record: this job was recorded by its directory.": "没有运行页面的记录：这个作业是按目录记录的。",
    "Questions, flagged checks and open questions": "提问、被标记的检查和未决问题", "Question": "问题", "Answer": "回答", "not answered": "未回答",
    "Flagged check": "被标记的检查", "Open question": "未决问题",
    "The job's own events, oldest first.": "作业自己的事件，从早到晚。", "All {n} events": "全部 {n} 条事件", "Phase": "阶段", "Message": "内容",
    "The host agent's events": "Host agent 的事件",
    // compare
    "The trajectories of this page side by side. Click a row to open it.": "这个页面里的几条轨迹并排对比。点一行可以打开它。",
    "Run": "运行", "Strategy": "策略", "Rounds": "轮数", "Calls": "调用", "Final checks": "最终检查", "Final size": "最终体积",
    // footer
    "Recorded {when} by nanolize {version}, {n} time(s); detail: {detail}.": "由 nanolize {version} 于 {when} 记录，共记录 {n} 次；级别：{detail}。",
    "Records read": "读取的记录", "Limits of this record": "这份记录的局限",
    "A trajectory records what a run did; it is no evidence of preserved behavior beyond what its comparisons observed.":
      "轨迹记录的是一次运行做了什么；除了其中各次比较实际观察到的内容之外，它不是行为得以保留的证据。",
    "Passing checks is evidence for the exercised cases, not proof of semantic equivalence.": "检查通过只说明被执行到的用例，不是语义等价的证明。",
    "Times of role sessions without a recorded clock are read from their record's file time.": "没有记录时钟的角色会话，时间取自其记录文件的修改时间。",
    "rebuilt from a Markdown trajectory": "由 Markdown 轨迹重建",
    "Rebuilt from a trajectory written as Markdown, not recorded from the run's state: calls have no parameters or records, and the function graph holds the leaves and the failing checks the document names.":
      "由一份 Markdown 写成的轨迹重建，不是从这次运行的状态录制的：调用没有参数和记录，功能图只有文档里提到的叶节点和未通过的检查。",
    "The function graph of an earlier moment is the recorded graph with the results known by then; what a plan changed later is shown as recorded.":
      "较早时刻的功能图，是录制下来的那张图加上到那时为止已知的结果；计划之后发生的改动，按录制时的样子显示。",
    "How far a long step was is known only for the moments a recording was made while it ran.":
      "一个耗时较长的步骤进行到哪里，只在它运行期间做过录制的那些时刻才知道。",
    "This trajectory holds no function graph: the job had no plan when it was recorded, or an earlier nanolize recorded it.":
      "这份 trajectory 里没有功能图：录制时作业还没有计划，或者它是由较早版本的 nanolize 录制的。",
    "A cost is what a runner reported; a session that was stopped reports none, so a total is a lower bound.":
      "花费是 runner 报告的金额；被中止的会话不会报告金额，所以合计是下限。",
    "{n} s": "{n} 秒", "{n} min": "{n} 分钟", "{h} h {m} min": "{h} 小时 {m} 分钟",
  };
  let LANG = "en";
  function T(text, values) {
    let out = LANG === "zh-CN" && Object.prototype.hasOwnProperty.call(ZH, text) ? ZH[text] : text;
    if (values) for (const key of Object.keys(values)) out = out.split("{" + key + "}").join(String(values[key]));
    return out.replace(/ $/, "");  // a trailing space only tells two uses of one English word apart
  }
  function setLanguage(value) { LANG = LOCALES.includes(value) ? value : "en"; return LANG; }

  // ---------------------------------------------------------------- formats
  const isNumber = (value) => typeof value === "number" && isFinite(value);
  const two = (value) => String(value).padStart(2, "0");
  function count(value) { return isNumber(value) ? Math.round(value).toLocaleString("en-US") : "–"; }
  function compact(value) {
    if (!isNumber(value)) return "–";
    const size = Math.abs(value);
    if (size >= 1e9) return (value / 1e9).toFixed(2) + "B";
    if (size >= 1e6) return (value / 1e6).toFixed(size >= 1e8 ? 0 : 1) + "M";
    if (size >= 1e4) return (value / 1e3).toFixed(size >= 1e5 ? 0 : 1) + "K";
    return count(value);
  }
  function duration(seconds) {
    if (!isNumber(seconds)) return "–";
    if (seconds < 0.95) return T("{n} s", {n: seconds < 0.05 ? "0" : seconds.toFixed(1)});
    if (seconds < 99.5) return T("{n} s", {n: Math.round(seconds)});
    if (seconds < 5970) return T("{n} min", {n: (seconds / 60).toFixed(seconds < 600 ? 1 : 0)});
    const hours = Math.floor(Math.round(seconds / 60) / 60), minutes = Math.round(seconds / 60) - hours * 60;
    return T("{h} h {m} min", {h: hours, m: minutes});
  }
  /* A duration in a few characters, for a tile or a folded stretch: 45s, 12m, 6h 28m. */
  function brief(seconds) {
    if (!isNumber(seconds)) return "–";
    if (seconds < 59.5) return (seconds < 9.95 && seconds > 0 ? seconds.toFixed(1) : Math.round(seconds)) + "s";
    const minutes = Math.round(seconds / 60);
    if (minutes < 60) return (seconds < 600 ? (seconds / 60).toFixed(1) : minutes) + "m";
    return Math.floor(minutes / 60) + "h " + two(minutes % 60) + "m";
  }
  /* How wide a text of the page's small labels is drawn, about: a Han character takes twice a Latin one. */
  function textWidth(text, latin) {
    let wide = 0;
    for (const letter of String(text)) wide += letter.codePointAt(0) > 0x2e7f ? 2 : 1;
    return wide * (latin || 6.6);
  }
  function ms(iso) { const value = typeof iso === "string" ? Date.parse(iso) : NaN; return isNaN(value) ? null : value; }
  function clock(value, seconds) {
    const at = typeof value === "number" ? value : ms(value);
    if (at === null) return "–";
    const date = new Date(at);
    return two(date.getUTCHours()) + ":" + two(date.getUTCMinutes()) + (seconds === false ? "" : ":" + two(date.getUTCSeconds()));
  }
  function day(value) {
    const at = typeof value === "number" ? value : ms(value);
    if (at === null) return "–";
    const date = new Date(at);
    return date.getUTCFullYear() + "-" + two(date.getUTCMonth() + 1) + "-" + two(date.getUTCDate());
  }
  function money(value) { return isNumber(value) ? "$" + value.toFixed(value < 10 ? 2 : value < 1000 ? 2 : 0) : "–"; }
  function percent(value, digits) { return isNumber(value) ? value.toFixed(digits === undefined ? 1 : digits) + "%" : "–"; }
  function words(value) { return typeof value === "string" ? value.replace(/_/g, " ") : value === null || value === undefined ? "–" : String(value); }

  // ---------------------------------------------------------------- the time scale
  const TICKS = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400];
  /* Where a time stands on a line ``width`` px long. ``intervals``: [start, end] in ms of everything
     drawn. A stretch in which nothing was drawn for longer than ten minutes and a fifth of the busy
     time is folded to ``fold`` px (options.compress false: none is), so that a run its owner held for
     hours still shows its work. Returns x(ms), the ticks, the folded stretches and the width. */
  function timeScale(intervals, width, options) {
    const fold = (options && options.fold) || 64, compress = !(options && options.compress === false);
    const spans = intervals.filter((span) => isNumber(span[0])).map((span) => [span[0], Math.max(span[0], isNumber(span[1]) ? span[1] : span[0])])
      .sort((a, b) => a[0] - b[0]);
    if (!spans.length) return null;
    const busy = [];
    for (const span of spans) {
      const last = busy[busy.length - 1];
      if (last && span[0] <= last[1]) last[1] = Math.max(last[1], span[1]); else busy.push(span.slice());
    }
    const worked = busy.reduce((sum, span) => sum + span[1] - span[0], 0);
    const longest = compress ? Math.max(600000, worked / 5) : Infinity;
    const parts = [];
    for (const span of busy) {
      const last = parts[parts.length - 1];
      if (last && span[0] - last[1] <= longest) last[1] = span[1]; else parts.push(span.slice());
    }
    const shown = Math.max(1000, parts.reduce((sum, span) => sum + span[1] - span[0], 0));
    const rate = Math.max(40, width - fold * (parts.length - 1)) / shown;
    let left = 0;
    const placed = parts.map((span) => { const item = {from: span[0], to: span[1], x: left, width: (span[1] - span[0]) * rate}; left += item.width + fold; return item; });
    const total = left - fold;
    function x(at) {
      if (at <= placed[0].from) return 0;
      for (let index = 0; index < placed.length; index++) {
        const part = placed[index], next = placed[index + 1];
        if (at <= part.to) return part.x + (at - part.from) * rate;
        if (!next) return part.x + part.width;
        if (at < next.from) return part.x + part.width + fold * (at - part.to) / (next.from - part.to);
      }
      return total;
    }
    const step = (TICKS.find((seconds) => seconds * 1000 * rate >= 84) || TICKS[TICKS.length - 1]) * 1000;
    const ticks = [];
    let previous = -Infinity, shownDay = null;
    for (const part of placed) {
      for (let at = Math.ceil(part.from / step) * step; at <= part.to; at += step) {
        const position = x(at);
        if (position - previous < 58 || total - position < 30 || part.x + part.width - position < 40 && part !== placed[placed.length - 1]) continue;
        const date = day(at);
        ticks.push({at, x: position, label: (shownDay !== null && date !== shownDay ? date.slice(5) + " " : "") + clock(at, step < 60000)});
        previous = position; shownDay = date;
      }
    }
    const folds = placed.slice(0, -1).map((part, index) => ({x: part.x + part.width, width: fold, from: part.to, to: placed[index + 1].from}));
    return {x, ticks, folds, width: total, start: placed[0].from, end: placed[placed.length - 1].to, rate};
  }

  /* Rows for bars that share a lane: each bar ({t0, t1} in ms) takes the first row whose last bar had
     ended when it began, so one row holds what ran one after the other and a further row what ran at
     the same time. Returns the number of rows; at most ``most``, the last one takes the rest. */
  function pack(bars, most) {
    const ends = [];
    for (const bar of bars.slice().sort((a, b) => a.t0 - b.t0 || a.t1 - b.t1)) {
      let row = ends.findIndex((end) => end <= bar.t0 + 50);
      if (row < 0) row = ends.length < (most || 24) ? ends.push(0) - 1 : ends.length - 1;
      ends[row] = Math.max(ends[row], bar.t1);
      bar.row = row;
    }
    return Math.max(1, ends.length);
  }

  // ---------------------------------------------------------------- what the timeline draws
  function sessionTone(session) {
    if (session.exit_code === 0 || session.status === "completed" && session.exit_code == null) return "good";
    if (isNumber(session.exit_code) && session.exit_code !== 0) return "bad";
    return session.status === "reported" ? "good" : "neutral";
  }
  function stageTitle(catalog, id) {
    const stage = ((catalog || {}).stages || []).find((item) => item.id === id);
    return stage ? T(stage.title) : id ? words(id) : "–";
  }
  function toolTitle(catalog, name) {
    const tool = ((catalog || {}).tools || {})[name];
    return tool && tool.title ? T(tool.title) : words(name);
  }
  function roleTitle(role) { return words(role).replace(/^./, (letter) => letter.toUpperCase()); }

  /* The lanes of the timeline for one job's parts: the host agent's two stages, the owner and the
     worker (marks), the controller's rounds, the tool calls, and one lane for each role of model
     session but the controller's (a round is its session). Each bar: t0, t1 (ms), tone, title, lines
     (its tooltip) and step (the id of the step a click opens). */
  /* When the record of a run that still goes was last written: what runs then has run until then. null for a run
     that has ended, whose steps all have their ends. */
  function recordEnd(document_) {
    const recorder = (document_ && document_.recorder) || {};
    return recorder.complete === false ? ms(recorder.recorded_at) : null;
  }

  /* ``until``: the end of the record of a run that still goes (recordEnd): a call or a session without an end is
     drawn up to it. Before, what was running when a run was recorded had no length on the timeline. */
  function lanes(parts, run, catalog, until) {
    const out = [], job = parts.job || {};
    if (run) {
      const bars = [], stages = run.stages || {}, begun = ms(run.created_at);
      const mapped = ms((stages.discover || {}).updated_at), submitted = ms(job.created_at) !== null ? ms(job.created_at) : ms((stages.scope || {}).updated_at);
      const tone = (stage) => ({done: "good", failed: "bad", active: "run"})[(stage || {}).status] || "neutral";
      if (begun !== null && mapped !== null && mapped >= begun)
        bars.push({t0: begun, t1: mapped, tone: tone(stages.discover), title: stageTitle(catalog, "discover"), lines: [(stages.discover || {}).summary || ""], step: "host"});
      const from = mapped !== null ? mapped : begun;
      if (from !== null && submitted !== null && submitted > from)
        bars.push({t0: from, t1: submitted, tone: job.job_id ? "good" : tone(stages.scope), title: stageTitle(catalog, "scope"), lines: [(stages.scope || {}).summary || ""], step: "host"});
      if (bars.length) out.push({id: "host", title: T("Host agent"), bars, marks: [], labels: true});
    }
    const marks = [];
    for (const step of parts.steps || []) {
      if (step.kind === "session" && ms(step.at) !== null)
        marks.push({t: ms(step.at), tone: "neutral", title: step.reason === "resume" ? T("Worker resumed") : T("Worker started"), lines: [clock(step.at)], step: step.id});
      if (step.kind === "owner" && ms(step.at) !== null)
        marks.push({t: ms(step.at), tone: "run", title: T("Owner: {name}", {name: words(step.name)}), lines: [clock(step.at)], step: step.id});
    }
    for (const question of ((parts.owner || {}).questions || [])) {
      if (ms(question.asked_at) !== null) marks.push({t: ms(question.asked_at), tone: "warn", title: T("The controller asked the owner"), lines: [question.question || ""], step: "owner"});
      if (ms(question.answered_at) !== null) marks.push({t: ms(question.answered_at), tone: "good", title: T("The owner answered"), lines: [question.answer || ""], step: "owner"});
    }
    if (marks.length) out.push({id: "owner", title: T("Owner & worker"), bars: [], marks});
    const rounds = [], calls = [];
    for (const step of parts.steps || []) {
      const t0 = ms(step.started_at);
      if (t0 === null) continue;
      const t1 = isNumber(step.seconds) ? t0 + step.seconds * 1000 : ms(step.ended_at) !== null ? ms(step.ended_at)
        : step.status === "running" && isNumber(until) ? Math.max(t0, until) : t0;
      if (step.kind === "round")
        rounds.push({t0, t1, tone: step.outcome === "applied" ? "neutral" : "warn", title: T("Round {n}", {n: step.round}),
          lines: [clock(step.started_at) + " · " + T("decided in {n}", {n: duration(step.seconds)}),
            (step.calls || []).map((call) => call.tool).join(", ")], step: step.id});
      if (step.kind === "call")
        calls.push({t0, t1, tone: step.status === "running" ? "run" : step.tone || "neutral", title: toolTitle(catalog, step.tool),
          lines: [clock(step.started_at) + " · " + duration(step.seconds) + " · " + words(step.outcome || step.status), callLine(step)], step: step.id});
    }
    if (rounds.length) out.push({id: "controller", title: T("Controller"), note: T("{n} rounds", {n: rounds.length}), bars: rounds, marks: []});
    if (calls.length) out.push({id: "tools", title: T("Tool calls "), note: String(calls.length), bars: calls, marks: [], labels: true});
    const roles = new Map();
    for (const session of parts.sessions || []) {
      if (session.role === "controller") continue;
      const t0 = ms(session.started_at) !== null ? ms(session.started_at) : ms(session.ended_at);
      if (t0 === null) continue;
      const t1 = ms(session.ended_at) !== null ? Math.max(t0, ms(session.ended_at)) : isNumber(session.seconds) ? t0 + session.seconds * 1000
        : isNumber(until) ? Math.max(t0, until) : t0;
      const tokens = session.tokens || {};
      if (!roles.has(session.role)) roles.set(session.role, []);
      roles.get(session.role).push({t0, t1, tone: sessionTone(session), title: roleTitle(session.role) + " · " + session.id,
        lines: [clock(t0) + " · " + duration(session.seconds), [isNumber(tokens.output) ? T("{n} output", {n: compact(tokens.output)}) : "",
          isNumber(session.cost_usd) ? money(session.cost_usd) : "", session.model || ""].filter(Boolean).join(" · ")], step: session.step || null});
    }
    const order = [...roles.keys()].sort((a, b) => (a === "author" ? -1 : b === "author" ? 1 : 0));
    for (const role of order)
      out.push({id: "role-" + role, title: roleTitle(role), note: roles.get(role).length + " " + T("sessions"), bars: roles.get(role), marks: []});
    return out;
  }

  // ---------------------------------------------------------------- the steps
  /* The steps as the blocks the page lists: a round with the calls it chose (and those the mainline took
     for it), the calls no round chose (the mainline's, the fixed order's, the owner's), and the markers
     between them (a worker launch, an owner's write). */
  function blocks(steps) {
    const out = [], rounds = new Map();
    let current = null;
    for (const step of steps || []) {
      if (step.kind === "session" || step.kind === "owner") { out.push({kind: "marker", step}); current = null; continue; }
      if (step.kind === "round") {
        current = {kind: "round", round: step, number: step.round, calls: []};
        rounds.set(step.round, current);
        out.push(current);
        continue;
      }
      if (step.kind !== "call") continue;
      if (step.round !== null && step.round !== undefined) {
        if (!current || current.kind !== "round" || current.number !== step.round) {
          current = rounds.get(step.round);
          if (!current) { current = {kind: "round", round: null, number: step.round, calls: []}; rounds.set(step.round, current); out.push(current); }
        }
      } else if (!current || current.kind !== "plain" || current.by !== step.by) {
        current = {kind: "plain", by: step.by, calls: []};
        out.push(current);
      }
      current.calls.push(step);
    }
    return out;
  }

  function record(step, kind) {
    const records = step.records || {};
    for (const id of Object.keys(records)) if (records[id].kind === kind) return records[id];
    return null;
  }

  /* What a call was about and what came of it, in one line: its role, scope and mode, a comparison's
     counts and size, an author's changed files, what it ran on and what it made. */
  function callLine(step) {
    const detail = step.detail || {}, out = [];
    const verification = record(step, "verification");
    const agents = Object.keys(step.records || {}).map((id) => step.records[id]).filter((item) => item.kind === "agent" && item.changes && Object.keys(item.changes).length);
    const changed = (key) => agents.reduce((sum, item) => sum + (item.changes[key] || 0), 0);
    if (detail.role) out.push(words(detail.role));
    if (step.tool === "compare_behavior") {
      out.push(detail.scope === "targeted" ? T("screen") : T("full comparison"));
      if (verification && verification.checks) out.push(T("{p} of {t} checks passed", {p: verification.checks.passed, t: verification.checks.total}));
      else if (isNumber(detail.failed_checks_total)) out.push(T("{n} checks failed", {n: detail.failed_checks_total}));
      const size = (verification && verification.size) || detail.size || {};
      if (isNumber(size.total_tokens)) out.push(T("{n} tokens", {n: count(size.total_tokens)})
        + (isNumber(size.retained_percent) ? " (" + T("{n} of the original", {n: percent(size.retained_percent)}) + ")" : ""));
    } else if (detail.scope) out.push(detail.scope);
    if (detail.mode && detail.mode !== detail.role) out.push(words(detail.mode));
    if (detail.group) out.push(detail.group);
    if (isNumber(detail.requests)) out.push(T("{n} requests", {n: detail.requests}));
    if (isNumber(detail.parts)) out.push(T("{n} parts", {n: detail.parts}));
    if (isNumber(detail.check_names)) out.push(T("{n} checks named", {n: detail.check_names}));
    if (isNumber(detail.leaves)) out.push(T("{n} leaves", {n: detail.leaves}));
    if (isNumber(detail.capabilities) && step.tool !== "create_workspace") out.push(T("{n} capabilities", {n: detail.capabilities}));
    if (isNumber(detail.issue_ids)) out.push(T("{n} issues", {n: detail.issue_ids}));
    if (detail.candidate_id && detail.candidate_id !== step.made) out.push(detail.candidate_id);
    if (detail.a && detail.b) out.push(detail.a + " ↔ " + detail.b);
    if (detail.require) out.push(T("requires {word}", {word: words(detail.require)}));
    if (detail.check) out.push(detail.check);
    if (agents.length) out.push(T("+{a} ~{m} −{r} files", {a: changed("added"), m: changed("modified"), r: changed("removed")}));
    if (detail.reason && step.tone !== "good") out.push(words(detail.reason));
    if (step.made) out.push(T("made {id}", {id: step.made}));
    if (step.when) out.push(T("if call {n} ended {outcomes}", {n: step.when.call, outcomes: (step.when.outcome || []).join(" / ")}));
    if (step.background) out.push(T("background"));
    return out.join(" · ");
  }

  /* Whether a call is shown under a filter (all, problems, authors, comparisons) and a search text,
     which is looked for in what the call names and in every text it holds. */
  function matches(step, filter, query) {
    if (filter === "problems" && !(step.tone === "bad" || step.tone === "warn")) return false;
    if (filter === "authors" && step.actor !== "author") return false;
    if (filter === "comparisons" && !record(step, "verification")) return false;
    const text = (query || "").trim().toLowerCase();
    if (!text) return true;
    const held = [step.id, step.tool, step.outcome, step.status, step.candidate, step.made, callLine(step),
      JSON.stringify(step.params || ""), JSON.stringify(step.result || ""), JSON.stringify(step.records || "")].join("\n").toLowerCase();
    return text.split(/\s+/).every((word) => held.includes(word));
  }

  // ---------------------------------------------------------------- the numbers at the top
  /* What stands for the counts of a comparison whose record was too large to read (trajectory._unread_comparison). */
  const unread = (row) => T("record too large ({bytes} bytes)", {bytes: count(row.unreadable.bytes)});
  function lastFull(parts) {
    const full = (parts.comparisons || []).filter((item) => item.scope === "full");
    return full.length ? full[full.length - 1] : null;
  }
  /* The stat tiles of one job's parts: label, value, note. */
  function tiles(parts) {
    const totals = parts.totals || {}, sessions = totals.sessions || {}, rounds = totals.rounds || {}, calls = totals.calls || {};
    const roles = sessions.by_role || {}, out = [], size = totals.size || {}, full = lastFull(parts);
    out.push({label: T("Run time"), value: brief(totals.wall_seconds), note: isNumber(totals.active_seconds) ? T("{n} active", {n: duration(totals.active_seconds)}) : ""});
    if ((parts.job || {}).strategy === "controller")
      out.push({label: T("Controller rounds"), value: count(rounds.recorded), note: T("{n} deciding", {n: duration(rounds.seconds)})});
    const troubled = Object.keys(calls.by_status || {}).filter((key) => key !== "ok").reduce((sum, key) => sum + calls.by_status[key], 0);
    out.push({label: T("Tool calls"), value: count(calls.recorded), note: troubled ? T("{n} did not end ok", {n: troubled}) : T("all ended ok")});
    out.push({label: T("Model sessions "), value: count(sessions.recorded), note: T("{n} of model time", {n: duration(sessions.seconds)})});
    const output = Object.keys(roles).reduce((sum, key) => sum + (roles[key].output_tokens || 0), 0);
    if (sessions.tokens) out.push({label: T("Tokens"), value: compact(sessions.tokens), note: T("{n} output", {n: compact(output)})});
    if (isNumber(sessions.cost_usd))
      out.push({label: T("Cost"), value: money(sessions.cost_usd), note: sessions.cost_complete ? T("as the runners reported") : T("a lower bound")});
    out.push({label: T("Candidates"), value: count(totals.candidates), note: T("{n} comparisons", {n: (totals.comparisons || {}).recorded || 0})});
    if (full && full.checks) out.push({label: T("Checks passed"), value: full.checks.passed + " / " + full.checks.total, note: T("in the last full comparison")});
    // The last full comparison's record was too large to read: the tile says so, and shows no earlier comparison's numbers.
    else if (full && full.unreadable) out.push({label: T("Checks passed"), value: "–", note: unread(full)});
    if (isNumber(size.retained_percent))
      out.push({label: T("Size"), value: percent(size.retained_percent), note: T("{n} tokens, target {t}", {n: compact(size.total_tokens), t: compact(size.target_tokens)})});
    return out;
  }
  function statusTone(status) {
    return status === "succeeded" || status === "draft_ready" ? "good" : status === "completed_with_gaps" || status === "paused" || status === "blocked" ? "warn"
      : status === "failed" || status === "cancelled" || status === "delivered_with_failures" ? "bad" : status ? "run" : "neutral";
  }

  // ================================================================ the browser part
  /* ------------------------------------------------------------ the run at a moment
     A trajectory says when everything began and ended, so the run can be shown as it stood at any moment: what
     ran then, who worked on which capability, and what the function graph said of each check. */

  // A job's status after an event of this phase; after any other phase the job is at work.
  const PHASE_STATUS = {queued: "queued", paused: "paused", cancelled: "cancelled", failed: "failed", draft_ready: "draft_ready"};
  const running = (from, until, over, at) => from !== null && from <= at && (until === null ? over === null || at < over : at < until);

  /* What a job did and held at ``at`` (milliseconds): its status, the stage it was in, the calls and the model
     sessions that ran, what its sessions had used by then, its candidate, its newest comparison, and how far its
     long step was where a sample of that time says so. */
  function momentAt(parts, at) {
    const job = parts.job || {}, steps = parts.steps || [], sessions = parts.sessions || [];
    const over = job.ended_at ? ms(job.ended_at) : null, began = ms((parts.totals || {}).started_at);
    // A call whose condition was not met has the time it was passed over and no end: it never ran. One without an
    // end runs only where the record says so (a run recorded while it went).
    const never = ["not_triggered", "skipped", "invalid", "pending"];
    const calls = steps.filter((step) => step.kind === "call" && !never.includes(step.status) && (ms(step.ended_at) !== null || step.status === "running")
      && running(ms(step.started_at), ms(step.ended_at), over, at));
    const rounds = steps.filter((step) => step.kind === "round" && ms(step.ended_at) !== null && running(ms(step.started_at), ms(step.ended_at), over, at));
    const working = sessions.filter((item) => running(ms(item.started_at), ms(item.ended_at), over, at));
    const ended = sessions.filter((item) => ms(item.ended_at) !== null && ms(item.ended_at) <= at);
    const events = (parts.events || []).filter((event) => ms(event.time) !== null && ms(event.time) <= at);
    const last = events.length ? events[events.length - 1] : null;
    let status = null;
    if (job.job_id && (began === null || at >= began || events.length)) {
      // A job that was queued or paused went on once a call began after that event, whether the call still runs or not.
      const since = last ? ms(last.time) : null;
      const wentOn = steps.some((step) => step.kind === "call" && ms(step.started_at) !== null && ms(step.started_at) >= since && ms(step.started_at) <= at);
      status = over !== null && at >= over ? job.status : last && PHASE_STATUS[last.phase] && !wentOn ? PHASE_STATUS[last.phase] : "running";
    }
    const visit = (parts.visits || []).filter((item) => ms(item.started_at) !== null && ms(item.started_at) <= at).pop() || null;
    const candidate = (parts.candidates || []).filter((item) => ms(item.saved_at) !== null && ms(item.saved_at) <= at).pop() || null;
    const comparison = (parts.comparisons || []).filter((item) => ms(item.at) !== null && ms(item.at) + (item.seconds || 0) * 1000 <= at).pop() || null;
    // A sample says how far a long step was: the newest one taken by then, while the call it speaks of still ran.
    const sample = (parts.samples || []).filter((item) => ms(item.at) !== null && ms(item.at) <= at).pop() || null;
    const far = sample && sample.step_progress && calls.some((step) => step.tool === sample.step_progress.tool) ? sample.step_progress : null;
    const sum = (key) => ended.reduce((total, item) => total + (key(item) || 0), 0);
    return {at, status, phase: last ? last.phase : null, stage: visit ? visit.stage : null, lap: visit ? visit.lap : null, calls, rounds, sessions: working,
      ended: ended.length, tokens: sum((item) => (item.tokens || {}).total), cost: sum((item) => item.cost_usd), candidate: candidate ? candidate.id : null,
      comparison, progress: far, event: last};
  }

  /* The function graph at ``at``, as the run page's graph panel takes one (/api/graph). A trajectory holds the
     graph the job ended with and what places it in time: before the plan there is none; the original's results
     come with the first baseline; the checks the test design added are part of the plan once it ended; a round's
     results come when its comparison ended, and the round after the newest one is running while a job works. */
  function graphAt(document_, at, status) {
    const graph = document_.graph, job = document_.job || {};
    const none = {schema_version: 1, available: false, version: "none"};
    if (!graph || !Array.isArray(graph.nodes) || !graph.nodes.length) return none;
    const planned = ms(graph.planned_at), baselined = ms(graph.baselined_at), designed = ms(graph.designed_at);
    if (planned === null || at < planned) return none;
    const based = baselined !== null && at >= baselined, added = designed !== null && at >= designed;
    // The designed checks' results on the original come with the baseline captured again after the design.
    const again = ms(graph.rebaselined_at), rebased = again === null ? based : at >= again;
    const checks = (graph.checks || []).filter((check) => added || !check.designed)
      .map((check) => (check.designed ? rebased : based) ? check : Object.assign({}, check, {baseline: null, baseline_status: null, baseline_failed_tests: []}));
    // Which leaves have no valid test of their own, as it was known then: a run that was followed has the state of
    // each recording (history); one recorded once has its last, which holds from the last capture of the baseline on.
    const history = (graph.history || []).filter((entry) => ms(entry.at) !== null), followed = history.length > 1;
    const entry = history.filter((item) => ms(item.at) <= at).pop() || null;
    const settled = again !== null ? at >= again : based;
    const leafTest = (node) => followed ? (entry && entry.leaf_test[node.id]) || null : settled ? node.leaf_test || null : null;
    const nodes = graph.nodes.map((node) => (node.leaf_test || null) === leafTest(node) ? node
      : Object.assign({}, node, {leaf_test: leafTest(node), leaf_test_problems: leafTest(node) ? node.leaf_test_problems || [] : []}));
    const all = graph.rounds || [], known = all.filter((round) => ms(round.at) !== null && ms(round.at) <= at);
    const upTo = known.length ? all.indexOf(known[known.length - 1]) : -1;
    const rounds = all.slice(0, upTo + 1);
    const next = all[upTo + 1], over = job.ended_at ? ms(job.ended_at) : null;
    // The round that follows has no result yet: it is the one at work, once the contract is sealed and the job goes on.
    if (next && status === "running" && (over === null || at < over) && (upTo >= 0 || (document_.steps || []).some((step) => step.kind === "call"
        && step.tool === "seal_contract" && ms(step.ended_at) !== null && ms(step.ended_at) <= at)))
      rounds.push(Object.assign({}, next, {complete: false, status: null, decision: null, rejected: false, checks: {}}));
    // As the run page: the tests assigned while the contract is frozen, the results by round once it is sealed
    // (before any round has its results the first one is at work).
    const results = rounds.some((round) => Object.keys(round.checks || {}).length);
    const sealed = ms(graph.sealed_at) !== null ? at >= ms(graph.sealed_at) : results;
    return {schema_version: 1, available: true, job_id: job.job_id || "", stage: sealed || results ? "verify" : "freeze",
      version: [String(job.job_id || "").slice(0, 8), based ? "b" : "", added ? "d" : "", rebased ? "r" : "", sealed ? "s" : "", followed ? history.indexOf(entry) : settled ? "l" : "",
        rounds.map((round) => round.n + ":" + (round.status || "")).join(","), status || ""].join("|"),
      job: {status: status || "running", phase: job.phase || null, attempt: rounds.length}, nodes, checks, rounds,
      truncated: graph.truncated === true, provisional: graph.provisional === true};
  }

  /* Who works on which capability at ``at``: [capability, marks] for the graph panel's frames (run-graph.js live).
     A session that runs marks the capabilities it works on; one that ended marks them as done, or as not
     completed, for as long as the call it belongs to still runs. ``which``: "main" or "draft". */
  function marksAt(parts, at, which) {
    const job = parts.job || {}, over = job.ended_at ? ms(job.ended_at) : null, found = new Map();
    const steps = new Map((parts.steps || []).map((step) => [step.id, step]));
    for (const session of parts.sessions || []) {
      if (!Array.isArray(session.capabilities) || !session.capabilities.length) continue;
      const from = ms(session.started_at), until = ms(session.ended_at), step = steps.get(session.step);
      const active = running(from, until, over, at);
      const within = step && running(ms(step.started_at), ms(step.ended_at), over, at);
      if (!active && !(within && until !== null && until <= at)) continue;
      // What an author's session does is its call's role: it writes, repairs, optimizes, or only reviews.
      const role = (step && step.detail && step.detail.role) || "implement";
      const work = session.role === "test_designer" ? "design" : ["repair", "optimize", "reviewer"].includes(role) ? role : "implement";
      const look = active ? "running" : ["completed", "reported", "ok"].includes(session.status) ? "good" : "bad";
      const word = (which === "draft" ? T("Draft job") + " · " : "") + (look === "running"
        ? (work === "design" ? T("designing tests") : work === "repair" ? T("repairing") : work === "optimize" ? T("optimizing") : work === "reviewer" ? T("reviewing") : T("writing"))
        : look === "good" ? T("completed") : T("not completed"));
      for (const id of session.capabilities) {
        const marks = found.get(id) || [];
        // A leaf's newest session of a design says how it stands: an earlier round's is past.
        const same = marks.findIndex((mark) => mark.job === which && mark.work === work);
        if (same >= 0 && look !== "running" && marks[same].look === "running") continue;
        if (same >= 0) marks.splice(same, 1);
        marks.push({look, work, job: which, word});
        found.set(id, marks);
      }
    }
    return [...found];
  }

  /* A record of the job as one line: each name with its number or its state, a record inside it in brackets. The
     page knows none of the names: it writes what the record holds. A list of records is no line (null): a table. */
  function facts(value, key, depth) {
    if (value === null || value === undefined) return "–";
    if (typeof value === "boolean") return value ? T("yes") : T("no");
    if (typeof value === "number") return /(timeout|seconds)$/.test(key || "") ? duration(value) : Number.isInteger(value) ? count(value) : String(Math.round(value * 100) / 100);
    if (typeof value === "string") return /_at$/.test(key || "") && ms(value) !== null ? day(value) + " " + clock(value, true) : words(value);
    if (Array.isArray(value)) return value.some((item) => item !== null && typeof item === "object") ? null : value.map((item) => words(String(item))).join(", ") || "–";
    const keys = Object.keys(value).filter((name) => value[name] !== null && value[name] !== undefined);
    if ((depth || 0) >= 3) return T("{n} entries", {n: count(keys.length)});
    return keys.map((name) => {
      const inner = value[name], shown = facts(inner, name, (depth || 0) + 1);
      if (shown === null) return words(name) + " " + T("{n} entries", {n: count(inner.length)});
      return words(name) + " " + (inner !== null && typeof inner === "object" && !Array.isArray(inner) ? "(" + shown + ")" : shown);
    }).join(" · ") || "–";
  }

  /* The moments something of the run begins or ends, in order: where the cursor steps to. */
  function boundaries(parts, run) {
    const times = new Set();
    const add = (value) => { const at = ms(value); if (at !== null) times.add(at); };
    for (const step of parts.steps || []) { add(step.started_at); add(step.ended_at); add(step.at); }
    // A session begins a moment after its call and ends before it: who works changes then.
    for (const session of parts.sessions || []) { add(session.started_at); add(session.ended_at); }
    for (const event of (run && run.events) || []) add(event.time);
    for (const round of (parts.graph && parts.graph.rounds) || []) add(round.at);
    // A sample is a moment a long step was found further; and a run that still goes ends, for now, where its record does.
    for (const sample of parts.samples || []) add(sample.at);
    if (recordEnd(parts) !== null) times.add(recordEnd(parts));
    return [...times].sort((a, b) => a - b);
  }

  /* The time a place on the timeline stands for: the inverse of a time scale's x, which folds idle hours. */
  function timeAt(scale, x) {
    let low = scale.start, high = scale.end;
    for (let turn = 0; turn < 40 && high - low > 500; turn += 1) {
      const middle = (low + high) / 2;
      if (scale.x(middle) < x) low = middle; else high = middle;
    }
    return Math.round((low + high) / 2);
  }

  function start(document) {
    const holder = document.getElementById("trajectory-data"), app = document.getElementById("app"), tipBox = document.getElementById("tip");
    let data;
    try { data = JSON.parse(holder.textContent); } catch (error) { data = null; }
    if (!data || !Array.isArray(data.trajectories)) data = {schema_version: 1, title: null, language: "en", trajectories: []};
    // now: the moment the page shows (null: the run's end); playing: the timer that moves it on.
    const state = {index: 0, part: "main", zoom: 1, compress: true, filter: "all", query: "", compare: data.trajectories.length > 1,
      now: null, playing: null, speed: 0};
    const graphHost = document.getElementById("graph-host"), graphPanel = () => (window.NanolizeRunGraph || {}).panel || null;
    setLanguage(data.language);
    try { const kept = window.localStorage.getItem("nanolize-trajectory-language"); if (kept) setLanguage(kept); } catch (error) { /* a page from a file may have no storage */ }
    // A link to the page may say in which language and on which of its runs it opens: ?lang=zh-CN&run=2.
    let asked = {};
    try { const query = new URLSearchParams(window.location.search); asked = {lang: query.get("lang"), run: Number(query.get("run"))}; } catch (error) { asked = {}; }
    if (LOCALES.includes(asked.lang)) setLanguage(asked.lang);
    if (Number.isInteger(asked.run) && asked.run >= 1 && asked.run <= data.trajectories.length) { state.index = asked.run - 1; state.compare = false; }
    const tips = new WeakMap();

    function el(tag, attributes) {
      const node = document.createElement(tag);
      for (const key of Object.keys(attributes || {})) {
        const value = attributes[key];
        if (value === null || value === undefined || value === false) continue;
        if (key === "class") node.className = value;
        else if (key === "text") node.textContent = value;
        else if (key === "on") for (const name of Object.keys(value)) node.addEventListener(name, value[name]);
        else node.setAttribute(key, value === true ? "" : String(value));
      }
      const add = (child) => {
        if (child === null || child === undefined || child === false) return;
        if (Array.isArray(child)) child.forEach(add);
        else node.appendChild(typeof child === "object" ? child : document.createTextNode(String(child)));
      };
      for (let index = 2; index < arguments.length; index++) add(arguments[index]);
      return node;
    }
    const svgEl = (tag, attributes, text) => {
      const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
      for (const key of Object.keys(attributes || {})) node.setAttribute(key, String(attributes[key]));
      if (text !== undefined) node.textContent = text;
      return node;
    };
    function tip(node, title, lines) { tips.set(node, {title, lines: (lines || []).filter(Boolean)}); return node; }
    function showTip(target, x, y) {
      const held = tips.get(target);
      if (!held) { tipBox.hidden = true; return; }
      tipBox.replaceChildren(el("b", {text: held.title}), ...held.lines.map((line) => el("div", {text: String(line).slice(0, 400)})));
      tipBox.hidden = false;
      const box = tipBox.getBoundingClientRect();
      tipBox.style.left = Math.max(8, Math.min(x + 14, window.innerWidth - box.width - 8)) + "px";
      tipBox.style.top = (y + 18 + box.height > window.innerHeight ? Math.max(8, y - box.height - 12) : y + 18) + "px";
    }
    const tipped = (node) => { while (node && node !== app) { if (tips.has(node)) return node; node = node.parentNode; } return null; };
    app.addEventListener("pointermove", (event) => showTip(tipped(event.target), event.clientX, event.clientY));
    app.addEventListener("pointerleave", () => { tipBox.hidden = true; });
    app.addEventListener("focusin", (event) => { const node = tipped(event.target); if (node) { const box = node.getBoundingClientRect(); showTip(node, box.left, box.bottom - 12); } });
    app.addEventListener("focusout", () => { tipBox.hidden = true; });

    const current = () => data.trajectories[state.index];
    const partsOf = (document_) => (state.part === "draft" && document_.draft ? document_.draft : document_);
    const pill = (text, tone) => el("span", {class: "pill " + (tone || ""), text});
    const chip = (text, tone) => el("span", {class: "chip " + (tone || ""), text});
    const seg = (options, value, change) => el("span", {class: "seg", role: "group"}, options.map((option) =>
      el("button", {type: "button", "aria-pressed": String(option[0] === value), text: option[1], on: {click: () => change(option[0])}})));
    const kv = (rows) => el("dl", {class: "kv"}, rows.filter((row) => row && row[1] !== null && row[1] !== undefined && row[1] !== "")
      .map((row) => [el("dt", {text: row[0]}), el("dd", {}, row[1])]));
    const table = (heads, rows) => el("div", {class: "scroll"}, el("table", {},
      el("thead", {}, el("tr", {}, heads.map((head) => el("th", {class: head[1] || "", text: head[0]})))), el("tbody", {}, rows)));
    const cell = (value, cls) => el("td", {class: cls || ""}, value === null || value === undefined ? "–" : value);
    const stepLink = (id, text) => id ? el("button", {type: "button", class: "linkish", text: text || id, on: {click: () => openStep(id)}}) : "–";

    function openStep(id) {
      if (id === "host" || id === "owner") { const section = document.getElementById(id === "host" ? "before" : "owner"); if (section) section.scrollIntoView({behavior: "smooth"}); return; }
      let node = document.getElementById("step-" + id);
      if (!node && (state.filter !== "all" || state.query)) { state.filter = "all"; state.query = ""; renderSteps(); node = document.getElementById("step-" + id); }
      if (!node) return;
      for (const lit of app.querySelectorAll(".hit")) lit.classList.remove("hit");
      if (node.tagName === "DETAILS") node.open = true;
      node.classList.add("hit");
      node.scrollIntoView({behavior: "smooth", block: "center"});
    }

    // ------------------------------------------------------------ the page
    /* Trajectory files chosen in the browser, or dropped on the page, take the page: they are read here and sent
       nowhere. A file that is no trajectory is named and left out. */
    let loads = 0;  // how often files took the page: what was drawn of an earlier load is not kept for the next
    function openFiles(list) {
      const files = [...(list || [])];
      if (!files.length) return;
      const read = (file) => new Promise((resolve) => {
        const reader = new window.FileReader();
        reader.onerror = () => resolve(null);
        reader.onload = () => {
          let found = null;
          try { found = JSON.parse(String(reader.result)); } catch (error) { found = null; }
          resolve(found && found.kind === "nanolize.trajectory" && Array.isArray(found.steps) && found.catalog ? found : null);
        };
        reader.readAsText(file);
      });
      Promise.all(files.map(read)).then((found) => {
        const refused = files.filter((file, index) => !found[index]).map((file) => file.name);
        const kept = found.filter(Boolean);
        if (kept.length) {
          data.trajectories = kept;
          data.title = null;
          loads += 1;
          shownIndex = null;
          Object.assign(state, {index: 0, part: "main", compare: kept.length > 1, filter: "all", query: ""});
        }
        notice = refused.length ? T("No nanolize trajectory: {names}", {names: refused.join(", ")}) : null;
        render();
      });
    }
    let notice = null;
    const opener = () => {
      const input = el("input", {type: "file", accept: ".json,application/json", multiple: true, hidden: true, on: {change: (event) => openFiles(event.target.files)}});
      return el("span", {}, input, el("button", {type: "button", class: "linkish", text: T("Open trajectory files"), on: {click: () => input.click()}}));
    };
    window.addEventListener("dragover", (event) => { event.preventDefault(); });
    window.addEventListener("drop", (event) => { event.preventDefault(); if (event.dataTransfer) openFiles(event.dataTransfer.files); });

    // The mark and what this page is (theme.css draws the mark; the name is not translated).
    const brand = () => el("div", {class: "masthead"}, el("span", {class: "nz-mark"}, el("i", {class: "nz-sym", "aria-hidden": "true"}), el("i", {class: "nz-word"}, "nanolize")),
      el("span", {class: "masthead-tag", text: T("Trajectory")}));
    function render() {
      document.documentElement.lang = LANG;
      if (graphHost) { graphHost.hidden = true; document.body.appendChild(graphHost); }  // kept while the page is drawn again
      if (!data.trajectories.length) {
        app.replaceChildren(...[el("header", {class: "top"}, el("div", {}, brand(), el("h1", {text: T("Trajectory")})),
          el("div", {class: "tools"}, seg([["en", "EN"], ["zh-CN", "中文"]], LANG, (value) => { setLanguage(value); render(); }))),
          el("p", {class: "sub", text: T("This page holds no trajectory. Open one that nanolize trajectory record wrote, or drop it here: it is read in this browser and sent nowhere.")}),
          notice ? el("p", {class: "notice", text: notice}) : null, opener()].filter(Boolean));
        return;
      }
      // Another trajectory begins at its own end: the moment of the one shown before says nothing of it.
      if (shownIndex !== state.index) { shownIndex = state.index; state.now = null; stop(); shownStage = null; shownVersion = null; }
      const document_ = current(), parts = partsOf(document_), job = parts.job || {}, catalog = document_.catalog;
      const many = data.trajectories.length > 1;
      const header = el("header", {class: "top"},
        el("div", {},
          brand(),
          el("h1", {}, many && state.compare ? (data.title || T("Trajectory")) : (document_.project || T("Trajectory")),
            document_.label && !state.compare ? el("small", {text: document_.label}) : null),
          state.compare ? null : el("div", {class: "meta"},
            pill(job.status ? words(job.status) : T("not submitted"), statusTone(job.status)),
            job.job_id ? el("span", {class: "mono", text: T("job {id}", {id: String(job.job_id).slice(0, 8)})}) : null,
            job.strategy ? chip(job.strategy === "controller" ? T("controller") : T("fixed order")) : null,
            (((job.settings || {}).strategy || {}).parallel || {}).enabled ? chip(T("parallel mode")) : null,
            (parts.totals || {}).started_at ? el("span", {class: "num", text: day(parts.totals.started_at) + " " + clock(parts.totals.started_at, false) + " – " + clock(parts.totals.ended_at, false) + " UTC"}) : null,
            document_.recorder.complete ? null : chip(T("recorded while the job was still running"), "warn"),
            document_.recorder.detail === "public" ? chip(T("public detail")) : null,
            // A run whose state is gone, rebuilt from a trajectory written as Markdown: it holds less than a recorded one.
            document_.recorder.rebuilt ? chip(T("rebuilt from a Markdown trajectory"), "warn") : null)),
        el("div", {class: "tools"},
          document_.draft && !state.compare ? seg([["main", T("Main job")], ["draft", T("Draft job")]], state.part, (value) => { state.part = value; render(); }) : null,
          opener(),
          seg([["en", "EN"], ["zh-CN", "中文"]], LANG, (value) => { setLanguage(value); try { window.localStorage.setItem("nanolize-trajectory-language", LANG); } catch (error) { /* no storage */ } render(); })));
      const picker = many ? el("div", {class: "runs"},
        el("button", {type: "button", "aria-pressed": String(state.compare), on: {click: () => { state.compare = true; render(); }}}, el("b", {text: T("Compare")}), el("span", {text: data.trajectories.length + ""})),
        data.trajectories.map((item, index) => el("button", {type: "button", "aria-pressed": String(!state.compare && index === state.index),
          on: {click: () => { state.index = index; state.compare = false; state.part = "main"; state.filter = "all"; state.query = ""; render(); }}},
          el("b", {text: item.label || item.project || T("Trajectory")}), el("span", {text: words(((item.job || {}).status) || T("not submitted")) + " · " + String((item.job || {}).job_id || "").slice(0, 8)})))) : null;
      const show = (...parts) => app.replaceChildren(...parts.filter((part) => part !== null && part !== undefined && part !== false));
      if (state.compare) { show(header, picker, compareSection(), footer(document_, true)); return; }
      const sections = [["summary", T("Summary")], ["timeline", T("Timeline")], ["graph", T("Function graph")], ["records", T("Job records")], ["steps", T("Steps")], ["candidates", T("Candidates")],
        ["sessions", T("Model sessions")], ["owner", T("Owner")], ["before", T("Before the job")], ["events", T("Events")]];
      const nav = el("nav", {class: "jump"}, sections.map((item) => el("a", {href: "#" + item[0], text: item[1]})));
      show(header, picker, nav, notice ? el("p", {class: "notice", text: notice}) : null,
        el("section", {id: "summary"}, el("div", {class: "tiles"}, tiles(parts).map((tile) => el("div", {class: "tile"},
          el("div", {class: "label", text: tile.label}), el("div", {class: "value", text: tile.value}), tile.note ? el("div", {class: "note", text: tile.note}) : null))),
          resultSection(parts)),
        el("section", {id: "timeline"}, el("h2", {text: T("Timeline")}),
          el("p", {class: "sub", text: T("What ran when. A bar is as long as its step took; its color says how it ended. Click a bar to open the step. The line is the moment the page shows: click the time axis or drag along it to move it, or let it play.")}),
          el("div", {id: "moment-tools"}), el("div", {id: "timeline-body"}), el("div", {id: "moment-body"})),
        el("section", {id: "graph"}, el("h2", {text: T("Function graph")}),
          el("p", {class: "sub", text: T("The repository's capabilities and their tests as they stood at the moment chosen above: the original's results once the baseline was captured, then each round's. A frame says who works on a capability then. Click a capability for its checks and every test.")}),
          el("div", {id: "graph-body"})),
        recordsSection(parts),
        el("section", {id: "steps"}, el("h2", {text: T("Steps")}),
          el("p", {class: "sub", text: T("Every round and every call, in order. A round shows why the controller chose its calls; open a call for its parameters, its result and what its records say.")}),
          el("div", {id: "steps-body"})),
        candidatesSection(parts, catalog), sessionsSection(parts), ownerSection(parts), beforeSection(document_, catalog), eventsSection(document_, parts),
        footer(document_, false));
      renderTimeline();
      renderSteps();
      mountGraph();
      renderMomentTools();
      renderMoment();
      if (window.location.hash.startsWith("#step-")) openStep(decodeURIComponent(window.location.hash.slice(6)));
    }

    // ------------------------------------------------------------ the moment the page shows
    let scaleNow = null, cursorBase = 0;  // the timeline's scale as it is drawn and where its tracks begin, for the line of the moment
    let shownIndex = null;  // the trajectory the moment belongs to
    // Where the moment may stand and step to: every beginning and end of the job shown, of its run, and of the other job of a pair.
    const marks = () => {
      const document_ = current(), own = boundaries(partsOf(document_), document_.run);
      const other = state.part === "draft" ? boundaries(document_, null) : document_.draft ? boundaries(document_.draft, null) : [];
      return [...new Set([...own, ...other])].sort((a, b) => a - b);
    };
    const span = () => { const all = marks(); return all.length ? [all[0], all[all.length - 1]] : [0, 0]; };
    const nowAt = () => { const [first, last] = span(); return state.now === null ? last : Math.min(last, Math.max(first, state.now)); };
    function stop() { if (state.playing) { window.clearInterval(state.playing); state.playing = null; } }
    function setNow(at, keep) {
      const [first, last] = span();
      state.now = at >= last ? null : Math.max(first, at);
      if (!keep) stop();
      renderMoment();
    }
    function play() {
      if (state.playing) { stop(); renderMomentTools(); renderMoment(); return; }
      const [first, last] = span();
      if (state.now === null) state.now = first;
      // A run of hours plays in about a minute unless a speed is chosen: so many seconds of the run each second.
      const rate = state.speed || Math.max(1, (last - first) / 60000);
      state.playing = window.setInterval(() => {
        const next = nowAt() + rate * 200;
        if (next >= last) { setNow(last); renderMomentTools(); return; }
        setNow(next, true);
      }, 200);
      renderMomentTools();
      renderMoment();
    }
    function step(direction) {
      const all = marks(), at = nowAt();
      const next = direction > 0 ? all.find((value) => value > at) : all.slice().reverse().find((value) => value < at);
      if (next !== undefined) { const was = Boolean(state.playing); setNow(next); if (was) renderMomentTools(); }
    }

    /* The function graph is the run page's panel: it is moved into its section, told the stage whose graph it draws
       (the assigned tests until a round has results, then the results by round) and asked to read again. */
    function mountGraph() {
      const body = document.getElementById("graph-body");
      if (!body || !graphHost) return;
      if (!current().graph) {
        body.replaceChildren(el("p", {class: "muted", text: T("This trajectory holds no function graph: the job had no plan when it was recorded, or an earlier nanolize recorded it.")}));
        return;
      }
      body.appendChild(graphHost);
      graphHost.hidden = false;
      const api = window.NanolizeRunGraph;
      if (api && api.setLocale) api.setLocale(LANG);
      if (graphPanel()) graphPanel().redraw();
    }
    let shownStage = null, shownVersion = null;
    function feedGraph(document_, moment) {
      const api = window.NanolizeRunGraph, panel = graphPanel(), main = document.getElementById("detail-main");
      if (!api || !panel || !main) return;
      const graph = graphAt(document_, moment.at, moment.status);
      graph.version = loads + "." + state.index + "|" + graph.version;  // the same job recorded twice is two graphs
      window.NANOLIZE_TRAJECTORY_GRAPH = () => graph;
      const stage = graph.available ? graph.stage : "freeze";
      if (stage !== shownStage) {
        shownStage = stage;
        main.replaceChildren(el("div", {class: "detail-h", "data-stage": stage}, el("span", {class: "n", text: stage === "verify" ? "05" : "03"})));
      }
      if (graph.version !== shownVersion) { shownVersion = graph.version; panel.refresh(); }
      const marks = new Map(marksAt(document_, moment.at, "main"));
      for (const [id, more] of document_.draft ? marksAt(document_.draft, moment.at, "draft") : []) marks.set(id, [...(marks.get(id) || []), ...more]);
      api.live(marks);
    }

    /* The controls of the moment. They are built when the page is drawn and when playing begins or ends, not at
       every move of the moment: a button replaced under the pointer would lose its click. */
    let clockText = null;
    function renderMomentTools() {
      const tools = document.getElementById("moment-tools");
      if (!tools) return;
      const button = (label, title, run, pressed) => el("button", {type: "button", title, "aria-label": title, "aria-pressed": pressed === undefined ? null : String(pressed), on: {click: run}}, label);
      clockText = {time: el("b", {class: "num moment-clock"}), since: el("span", {class: "muted"}), end: chip(T("the end of the record"))};
      tools.replaceChildren(el("div", {class: "moment-tools"},
        button("«", T("To the start"), () => { const was = Boolean(state.playing); setNow(span()[0]); if (was) renderMomentTools(); }),
        button("‹", T("To the step before"), () => step(-1)),
        button(state.playing ? T("Pause") : T("Play"), state.playing ? T("Pause") : T("Play"), play, Boolean(state.playing)),
        button("›", T("To the next step"), () => step(1)),
        button("»", T("To the end"), () => { const was = Boolean(state.playing); setNow(span()[1]); if (was) renderMomentTools(); }),
        el("span", {class: "muted", text: T("Speed")}),
        seg([[0, T("whole run in a minute")], [60, "1 min/s"], [600, "10 min/s"]], state.speed, (value) => {
          state.speed = value;
          const on = Boolean(state.playing);
          stop();
          if (on) play(); else renderMomentTools();
          renderMoment();
        }),
        clockText.time, clockText.since, clockText.end));
    }

    function renderMoment() {
      const body = document.getElementById("moment-body");
      if (!body) return;
      const document_ = current(), parts = partsOf(document_), catalog = document_.catalog, at = nowAt();
      const moment = momentAt(parts, at), started = ms((parts.totals || {}).started_at);
      if (clockText) {
        clockText.time.textContent = day(at) + " " + clock(at, true) + " UTC";
        clockText.since.textContent = started !== null && at >= started ? T("{time} after the job began", {time: duration((at - started) / 1000)}) : "";
        clockText.end.hidden = state.now !== null;
      }
      const cursor = document.getElementById("tl-cursor"), future = document.getElementById("tl-future");
      const x = scaleNow ? (cursorBase + scaleNow.x(Math.min(scaleNow.end, Math.max(scaleNow.start, at)))).toFixed(1) + "px" : null;
      if (cursor && x) cursor.style.left = x;
      if (future && x) future.style.left = x;
      const tool = (name) => toolTitle(catalog, name);
      const roles = {};
      for (const session of moment.sessions) roles[session.role] = (roles[session.role] || 0) + 1;
      const far = moment.progress, checks = far && far.checks, knocked = far && far.knockouts;
      const rows = [
        [T("Status"), moment.status ? pill(words(moment.status), statusTone(moment.status)) : T("before the job")],
        [T("Stage"), moment.stage ? stageTitle(catalog, moment.stage) + (moment.lap ? " · " + T("lap {n}", {n: moment.lap + 1}) : "") : null],
        [T("Running"), moment.calls.length ? el("span", {}, moment.calls.map((call, index) => [index ? ", " : null,
          el("button", {type: "button", class: "linkish", text: tool(call.tool), on: {click: () => openStep(call.id)}}),
          " (" + brief((at - ms(call.started_at)) / 1000) + ")"])) : moment.rounds.length ? T("the controller chooses round {n}", {n: moment.rounds[0].round}) : T("nothing")],
        [T("How far"), checks && isNumber(checks.total) ? T("{done} of {total} checks done", {done: count(checks.done || 0), total: count(checks.total)})
          : knocked && isNumber(knocked.leaves) ? T("knockouts: {done} of {total} leaves", {done: count(knocked.leaves_done || 0), total: count(knocked.leaves)})
          : far && far.stage ? words(far.stage) + (isNumber(far.round) ? " · " + T("round {n}", {n: far.round}) : "") : null],
        [T("Model sessions at work"), moment.sessions.length ? Object.keys(roles).map((role) => roles[role] + " × " + roleTitle(role)).join(" · ") : T("none")],
        [T("Used so far"), moment.ended ? T("{sessions} sessions ended · {tokens} tokens", {sessions: count(moment.ended), tokens: compact(moment.tokens)})
          + (moment.cost ? " · " + money(moment.cost) : "") : null],
        [T("Candidate"), moment.candidate],
        [T("Newest comparison"), moment.comparison ? words(moment.comparison.status || moment.comparison.outcome) + (moment.comparison.checks && isNumber(moment.comparison.checks.passed)
          ? " · " + T("{passed} of {total} checks passed", {passed: count(moment.comparison.checks.passed), total: count(moment.comparison.checks.total)}) : "") : null],
        [T("Last event"), moment.event ? clock(moment.event.time, true) + " · " + String(moment.event.message || "").slice(0, 220) : null]];
      body.replaceChildren(el("div", {class: "card pad moment"}, el("h3", {text: T("At this moment")}), kv(rows)));
      // The graph is the main job's, whichever job of a pair the rest of the page shows.
      feedGraph(document_, parts === document_ ? moment : momentAt(document_, at));
    }

    /* What the job recorded of its freeze, its limits and its counters, record by record as it stands at the end. */
    function recordsSection(parts) {
      const progress = (parts.job || {}).progress || {};
      const groups = [["freeze", T("The frozen contract")], ["limits", T("Limits")], ["counters", T("Counters")], ["quality", T("Quality")],
        ["export", T("The delivered copy")], ["scope_check", T("Scope check")], ["unresolved", T("Unresolved")]].filter((group) => progress[group[0]] && typeof progress[group[0]] === "object");
      if (!groups.length) return el("section", {id: "records", hidden: true});
      const listed = (rows) => {
        const heads = [...new Set(rows.flatMap((row) => row && typeof row === "object" ? Object.keys(row) : []))];
        return el("details", {}, el("summary", {text: T("{n} entries", {n: count(rows.length)})}),
          table(heads.map(words), rows.map((row) => el("tr", {}, heads.map((head) => {
            const shown = row && typeof row === "object" ? facts(row[head], head, 1) : null;
            return cell(shown === null ? T("{n} entries", {n: count((row[head] || []).length)}) : shown);
          })))));
      };
      const rowsOf = (record) => Array.isArray(record) ? [[T("Entries"), listed(record)]]
        : Object.keys(record).filter((key) => record[key] !== null && record[key] !== undefined).map((key) => {
          const shown = facts(record[key], key, 0);
          return [words(key), shown === null ? listed(record[key]) : shown];
        });
      return el("section", {id: "records"}, el("h2", {text: T("Job records")}),
        el("p", {class: "sub", text: T("What the job recorded of the contract it froze, its limits and its counters, as they stood when this was recorded. Each line is a record under its own name.")}),
        el("div", {class: "records"}, groups.map((group) => el("div", {class: "card pad"}, el("h3", {style: "margin-top:0", text: group[1]}), kv(rowsOf(progress[group[0]]))))));
    }

    // ------------------------------------------------------------ result and settings
    function resultSection(parts) {
      const job = parts.job || {}, result = job.result || {}, settings = job.settings || {}, acceptance = result.acceptance || {};
      const progress = result.rewrite_progress || {}, size = result.size || (parts.totals || {}).size || {}, strategy = settings.strategy || {};
      const gaps = acceptance.gaps || [], installation = result.installation || {}, runners = settings.runners || {}, checks = settings.checks || {};
      const left = el("div", {class: "card pad"}, el("h3", {style: "margin-top:0", text: T("Result")}),
        job.result ? [
          el("p", {text: result.summary || T("Status") + ": " + words(job.status)}),
          kv([[T("Status"), pill(words(job.status), statusTone(job.status))],
            [T("Delivered candidate"), result.candidate ? stepLinkForCandidate(parts, result.candidate) : null],
            [T("Gaps"), gaps.length ? el("div", {class: "chips"}, gaps.map((gap) => chip(words(gap), acceptance.failed ? "bad" : "warn"))) : chip(T("no gap"), "good")],
            [T("Behavior"), progress.behavior_acceptance ? words(progress.behavior_acceptance) : null],
            [T("Installation"), installation.status ? words(installation.status) + (installation.checks_total ? " (" + installation.checks_passed + " / " + installation.checks_total + ")" : "") : null],
            [T("Author calls"), isNumber(progress.author_attempts) ? count(progress.author_attempts) : null],
            [T("Repairs"), isNumber(progress.repair_attempts) ? count(progress.repair_attempts) : null],
            [T("Optimizations"), isNumber(progress.optimization_attempts) ? progress.optimization_attempts + (isNumber(progress.max_optimization_attempts) ? " / " + progress.max_optimization_attempts : "") : null],
            [T("Restores"), progress.restorations ? count(progress.restorations) : null],
            [T("Refused saves"), progress.rejected_attempts ? count(progress.rejected_attempts) : null],
            [T("Branch"), job.branch ? el("code", {text: job.branch}) : null]]),
          isNumber(size.total_tokens) && isNumber(size.baseline_tokens) && size.baseline_tokens > 0 ? el("div", {class: "meter"},
            el("div", {class: "muted", text: T("Size against the original")}),
            el("div", {class: "track", style: "margin-top:6px"},
              el("div", {class: "fill", style: "width:" + Math.min(100, 100 * size.total_tokens / size.baseline_tokens).toFixed(2) + "%"}),
              isNumber(size.target_tokens) ? el("div", {class: "target", style: "left:" + Math.min(100, 100 * size.target_tokens / size.baseline_tokens).toFixed(2) + "%"}) : null),
            el("div", {class: "legend"},
              el("span", {class: "num", text: T("{n} of {total} tokens", {n: count(size.total_tokens), total: count(size.baseline_tokens)}) + " · " + percent(size.retained_percent)}),
              isNumber(size.target_tokens) ? el("span", {class: "num", text: T("target {n}", {n: count(size.target_tokens)}) + " (" + percent(size.target_percent, 0) + ")"}) : null)) : null,
        ] : [el("p", {class: "muted", text: job.job_id ? T("The job has not delivered.") : T("No result yet")}),
          job.error ? el("pre", {class: "text", text: typeof job.error === "string" ? job.error : JSON.stringify(job.error, null, 2)}) : null,
          job.pause ? el("pre", {class: "json", text: JSON.stringify(job.pause, null, 2)}) : null]);
      const parallel = strategy.parallel || {};
      const right = el("div", {class: "card pad"}, el("h3", {style: "margin-top:0", text: T("Settings")}),
        kv([[T("Strategy"), job.strategy ? (job.strategy === "controller" ? T("controller") : T("fixed order")) : null],
          [T("Parallel mode"), job.strategy === "controller" ? (parallel.enabled ? T("on") + " · " + T("up to {n} authors", {n: parallel.max_agents}) : T("off")) : null],
          [T("Retain target"), isNumber(settings.retain_percent) ? percent(settings.retain_percent, 0) + (settings.size_target_policy ? " (" + words(settings.size_target_policy) + ")" : "") : null],
          [T("Checks"), settings.checks ? T("{b} behavior, {d} delivery, {i} installation", {b: checks.behavior, d: checks.delivery, i: checks.installation}) : null],
          [T("Capabilities"), settings.capabilities ? T("{n} declared, {x} excluded", {n: settings.capabilities.declared, x: settings.capabilities.excluded}) : null],
          [T("Runners"), Object.keys(runners).length ? el("div", {class: "chips"}, Object.keys(runners).map((key) => chip(words(key) + ": " + String(runners[key]).replace("nanolize.runners.", "")))) : null],
          [T("Limits"), [isNumber(strategy.max_rounds) ? T("{n} rounds", {n: strategy.max_rounds}) : "", isNumber(settings.job_timeout) ? duration(settings.job_timeout) : "",
            isNumber(strategy.total_tokens) ? T("{n} tokens", {n: compact(strategy.total_tokens)}) : ""].filter(Boolean).join(" · ")],
          [T("nanolize"), settings.runtime]]));
      return el("div", {class: "result", style: "margin-top:12px"}, left, right);
    }
    function stepLinkForCandidate(parts, id) {
      const found = (parts.candidates || []).find((item) => item.id === id);
      return found && found.step ? stepLink(found.step, id) : id;
    }

    // ------------------------------------------------------------ timeline
    function renderTimeline() {
      const host = document.getElementById("timeline-body");
      if (!host) return;
      scaleNow = null;  // no line of the moment until this timeline is drawn
      const document_ = current(), parts = partsOf(document_), catalog = document_.catalog;
      const rows = lanes(parts, state.part === "main" ? document_.run : null, catalog, recordEnd(document_));
      const visits = (parts.visits || []).filter((visit) => ms(visit.started_at) !== null);
      const spans = [];
      for (const lane of rows) { for (const bar of lane.bars) spans.push([bar.t0, bar.t1]); for (const mark of lane.marks) spans.push([mark.t, mark.t]); }
      if (!spans.length) { host.replaceChildren(el("p", {class: "muted", text: T("No step has a recorded time yet.")})); return; }
      const card = el("div", {class: "card"});
      const tools = el("div", {class: "tl-tools pad", style: "padding-bottom:0"},
        el("span", {class: "muted", text: T("Zoom")}),
        seg([[1, T("Fit")], [2, "2×"], [4, "4×"], [8, "8×"], [16, "16×"]], state.zoom, (value) => { state.zoom = value; renderTimeline(); }),
        el("label", {}, el("input", {type: "checkbox", checked: state.compress, on: {change: (event) => { state.compress = event.target.checked; renderTimeline(); }}}), T("Fold idle time")));
      const scroller = el("div", {class: "tl"});
      card.append(tools, scroller);
      host.replaceChildren(card);
      const width = Math.max(520, (scroller.clientWidth || 1100) - 150) * state.zoom;
      const scale = timeScale(spans, width, {compress: state.compress});
      const grid = el("div", {class: "tl-grid"});
      const track = (height, cls) => {
        const node = el("div", {class: "tl-track " + (cls || ""), style: "width:" + Math.ceil(scale.width + 2) + "px;height:" + height + "px"});
        for (const fold of scale.folds) node.appendChild(el("div", {class: "idle", style: "left:" + fold.x + "px;width:" + fold.width + "px"}));
        return node;
      };
      const axis = track(24, "tl-axis");
      scaleNow = scale;
      // The axis takes the moment: a click sets it, a drag along it moves it.
      const pointed = (event) => setNow(timeAt(scale, event.clientX - axis.getBoundingClientRect().left));
      axis.addEventListener("pointerdown", (event) => { axis.setPointerCapture && axis.setPointerCapture(event.pointerId); pointed(event); });
      axis.addEventListener("pointermove", (event) => { if (event.buttons & 1) pointed(event); });
      for (const tick of scale.ticks) axis.appendChild(el("div", {class: "tick", style: "left:" + tick.x + "px"}, el("span", {text: tick.label})));
      for (const fold of scale.folds) axis.lastChild && axis.appendChild(tip(el("div", {class: "idle", style: "left:" + fold.x + "px;width:" + fold.width + "px;pointer-events:auto"},
        el("span", {text: brief((fold.to - fold.from) / 1000)})), T("{n} idle", {n: duration((fold.to - fold.from) / 1000)}), [clock(fold.from) + " – " + clock(fold.to)]));
      grid.append(el("div", {class: "tl-label tl-head", text: T("Time (UTC)")}), el("div", {class: "tl-head"}, axis));
      if (visits.length) {
        const band = track(30);
        visits.forEach((visit, index) => {
          const from = scale.x(ms(visit.started_at)), next = visits[index + 1];
          const until = next ? scale.x(ms(next.started_at)) : scale.x(ms(visit.ended_at) !== null ? ms(visit.ended_at) : scale.end);
          const wide = Math.max(3, until - from), title = stageTitle(catalog, visit.stage);
          band.appendChild(tip(el("div", {class: "band s-" + (visit.stage || "other"), style: "left:" + from + "px;width:" + wide + "px"},
            wide > textWidth(title) + 8 ? el("span", {text: title}) : null, el("i", {})),
            title + (visit.lap ? " · " + T("lap {n}", {n: visit.lap + 1}) : ""), [clock(visit.started_at) + " – " + clock(visit.ended_at), (visit.steps || []).length + " " + T("Steps").toLowerCase()]));
        });
        grid.append(el("div", {class: "tl-label", text: T("Stage")}), band);
      }
      for (const lane of rows) {
        for (const bar of lane.bars) { bar.left = scale.x(bar.t0); bar.width = Math.max(2, scale.x(bar.t1) - bar.left); }
        const pitch = lane.labels ? 20 : 15, count_ = pack(lane.bars, 18), height = Math.max(22, count_ * pitch + 8);
        const line = track(height);
        for (const tick of scale.ticks) line.appendChild(el("div", {class: "gridline", style: "left:" + tick.x + "px"}));
        const weight = {neutral: 0, good: 1, run: 2, warn: 3, bad: 4};
        for (const bar of lane.bars.slice().sort((a, b) => (weight[a.tone] || 0) - (weight[b.tone] || 0)))
          line.appendChild(tip(el("button", {type: "button", class: "bar t-" + bar.tone + (lane.labels ? " tall" : ""), "aria-label": bar.title,
            style: "left:" + bar.left.toFixed(1) + "px;width:" + bar.width.toFixed(1) + "px;top:" + (5 + bar.row * pitch) + "px",
            on: {click: () => bar.step && openStep(bar.step)}}, lane.labels && bar.width > textWidth(bar.title, 6.2) + 10 ? bar.title : null), bar.title, bar.lines));
        for (const mark of lane.marks)
          line.appendChild(tip(el("button", {type: "button", class: "mark t-" + mark.tone, "aria-label": mark.title, style: "left:" + scale.x(mark.t).toFixed(1) + "px;top:6px",
            on: {click: () => mark.step && openStep(mark.step)}}), mark.title, mark.lines));
        grid.append(el("div", {class: "tl-label"}, el("div", {}, el("b", {text: lane.title}), lane.note ? el("span", {text: lane.note}) : null)), line);
      }
      // The line of the moment stands over every lane, and what comes after it is paler: placed by themselves,
      // they take no cell of the grid.
      grid.appendChild(el("div", {class: "tl-future", id: "tl-future"}));
      grid.appendChild(el("div", {class: "tl-cursor", id: "tl-cursor"}));
      scroller.appendChild(grid);
      cursorBase = axis.getBoundingClientRect().left - grid.getBoundingClientRect().left;
      const tones = [["good", T("done")], ["bad", T("failed or regressed")], ["warn", T("gaps, blocked or not run")], ["neutral", T("no verdict")], ["run", T("running")]];
      const used = new Set(rows.flatMap((lane) => [...lane.bars, ...lane.marks].map((item) => item.tone)));
      const stages = [...new Set(visits.map((visit) => visit.stage))];
      card.appendChild(el("div", {class: "legend"},
        el("div", {}, el("b", {text: T("How it ended")}), tones.filter((tone) => used.has(tone[0])).map((tone) => el("span", {}, el("i", {class: "key t-" + tone[0]}), tone[1]))),
        stages.length ? el("div", {}, el("b", {text: T("Stages")}), stages.map((stage) => el("span", {}, el("i", {class: "key line s-" + (stage || "other")}), stageTitle(catalog, stage)))) : null));
    }

    // ------------------------------------------------------------ steps
    function renderSteps() {
      const host = document.getElementById("steps-body");
      if (!host) return;
      const document_ = current(), parts = partsOf(document_), catalog = document_.catalog;
      const calls = (parts.steps || []).filter((step) => step.kind === "call");
      const shown = new Set(calls.filter((step) => matches(step, state.filter, state.query)).map((step) => step.id));
      const query = (state.query || "").trim().toLowerCase();
      const list = el("div", {});
      for (const block of blocks(parts.steps)) {
        if (block.kind === "marker") {
          if (state.filter !== "all" || query) continue;
          const step = block.step;
          list.appendChild(el("div", {class: "marker", id: "step-" + step.id, text: clock(step.at) + " · " + (step.kind === "owner" ? T("Owner: {name}", {name: words(step.name)})
            : step.reason === "resume" ? T("Worker resumed") : T("Worker started"))}));
          continue;
        }
        const visible = block.calls.filter((step) => shown.has(step.id));
        const reason = block.round && block.round.reason ? block.round.reason : "";
        const reasonHit = Boolean(query) && state.filter === "all" && query.split(/\s+/).every((word) => reason.toLowerCase().includes(word));
        if (!visible.length && !reasonHit && (state.filter !== "all" || query || block.kind !== "round")) continue;
        list.appendChild(blockNode(block, visible, catalog, parts));
      }
      const filters = el("div", {class: "filters"},
        el("input", {type: "search", placeholder: T("Search steps, reasons, instructions…"), value: state.query, "aria-label": T("Search steps, reasons, instructions…"),
          on: {input: (event) => { state.query = event.target.value; const at = event.target.selectionStart; renderSteps(); const again = document.querySelector("#steps-body input[type=search]"); again.focus(); again.setSelectionRange(at, at); }}}),
        seg([["all", T("All")], ["problems", T("Problems")], ["authors", T("Authors")], ["comparisons", T("Comparisons")]], state.filter, (value) => { state.filter = value; renderSteps(); }),
        el("button", {type: "button", class: "ghost", text: T("Open all"), on: {click: () => { for (const node of host.querySelectorAll("details.call")) node.open = true; }}}),
        el("button", {type: "button", class: "ghost", text: T("Close all"), on: {click: () => { for (const node of host.querySelectorAll("details.call")) node.open = false; }}}),
        el("span", {class: "count num", text: T("{n} of {total} calls shown", {n: shown.size, total: calls.length})}));
      host.replaceChildren(filters, list);
    }

    function blockNode(block, calls, catalog, parts) {
      const round = block.round, head = el("header", {});
      if (block.kind === "round") {
        head.append(el("span", {class: "badge", text: "R" + block.number}), el("b", {text: T("Round {n}", {n: block.number})}));
        if (round) {
          const facts = [clock(round.started_at), T("decided in {n}", {n: duration(round.seconds)})];
          if (isNumber(round.tokens)) facts.push(T("{n} tokens", {n: count(round.tokens)}) + (round.cached_input_tokens ? " (" + T("{n} cached", {n: count(round.cached_input_tokens)}) + ")" : ""));
          head.append(el("span", {class: "facts num", text: facts.join(" · ")}));
          if (round.outcome !== "applied") head.append(pill(T("no usable answer ({outcome})", {outcome: words(round.outcome)}), "warn"));
          if (round.default) head.append(chip(T("advised: {tool}", {tool: round.default}) + (round.followed === true ? " · " + T("followed") : round.followed === false ? " · " + T("not followed") : "")));
          if (round.corrected) head.append(chip(T("corrected once"), "warn"));
          if (round.follow) head.append(chip(round.follow.until ? T("then the mainline up to {stage}", {stage: stageTitle(catalog, round.follow.until)}) : T("then the mainline")));
        }
      } else {
        head.append(el("span", {class: "badge plain", text: block.by === "owner" ? "O" : "M"}),
          el("b", {text: block.by === "owner" ? T("Called by the owner") : (parts.job || {}).strategy === "controller" ? T("Mainline") : T("Fixed order")}),
          block.by === "owner" ? null : el("span", {class: "facts", text: T("steps no round chose")}));
      }
      const node = el("div", {class: "card block", id: round ? "step-" + round.id : null}, head);
      if (round && round.reason) node.append(el("div", {class: "reason"}, el("span", {class: "reason-label", text: T("The controller's reason")}), round.reason));
      if (round && round.errors && round.errors.length && Array.isArray(round.errors))
        node.append(el("div", {class: "reason"}, el("span", {class: "reason-label", text: T("Error")}), round.errors.join("\n")));
      if (round && round.acceptance) {
        const stood = round.acceptance;
        node.append(el("div", {class: "stood"}, T("Before this round a delivery would be") + ":", pill(words(stood.status), statusTone(stood.status)),
          stood.best_reachable ? chip(T("best reachable")) : null, (stood.gaps || []).map((gap) => chip(words(gap.gap), gap.failed ? "bad" : "warn"))));
      }
      const made = new Set(calls.map((step) => step.index));
      const dropped = round ? (round.calls || []).filter((call, index) => call.dropped && !made.has(index)) : [];
      node.append(el("div", {class: "calls"}, calls.map((step) => callNode(step, catalog, parts)),
        dropped.map((call) => el("details", {class: "call off"}, el("summary", {}, el("i", {class: "dot hollow t-neutral"}), el("span", {class: "n"}),
          el("span", {class: "what"}, el("b", {text: toolTitle(catalog, call.tool)}), el("code", {text: call.tool})), pill(T("dropped")), el("span", {}), el("span", {}))))));
      return node;
    }

    function callNode(step, catalog, parts) {
      const never = step.status === "not_triggered" || step.status === "pending" || step.status === "skipped";
      const outcome = step.status === "not_triggered" ? T("not triggered") : step.status === "pending" ? T("pending") : words(step.outcome || step.status);
      const tone = step.status === "running" ? "run" : step.tone || "neutral";
      const line = callLine(step);
      const node = el("details", {class: "call" + (never || step.off ? " off" : ""), id: "step-" + step.id},
        el("summary", {},
          el("i", {class: "dot t-" + tone + (never ? " hollow" : "")}),
          el("span", {class: "n num", text: String(step.n || "")}),
          el("span", {class: "what"}, el("b", {text: toolTitle(catalog, step.tool)}), el("code", {text: step.tool}), line ? el("span", {class: "line", text: line}) : null),
          pill(outcome, tone === "neutral" ? "" : tone),
          el("span", {class: "took num", text: isNumber(step.seconds) ? duration(step.seconds) : ""}),
          el("span", {class: "at num", text: step.started_at ? clock(step.started_at) : ""})));
      node.addEventListener("toggle", () => { if (node.open && node.children.length === 1) node.appendChild(callPanel(step, catalog, parts)); });
      return node;
    }

    function textBlocks(title, value, skip) {
      // Long texts each under their own name, the rest as one object: a reader reads an instruction, not its escapes.
      const out = [], rest = {};
      for (const key of Object.keys(value || {})) {
        if ((skip || []).includes(key)) continue;
        const item = value[key];
        if (typeof item === "string" && (item.length > 100 || item.includes("\n"))) out.push(el("div", {}, el("h4", {text: title + " · " + key}), el("pre", {class: "text", text: item})));
        else rest[key] = item;
      }
      if (Object.keys(rest).length) out.unshift(el("div", {}, el("h4", {text: title}), el("pre", {class: "json", text: JSON.stringify(rest, null, 2)})));
      return out;
    }

    function callPanel(step, catalog, parts) {
      const panel = el("div", {class: "panel"}), params = step.params || {};
      const by = step.by === "controller" ? T("the controller, round {n}", {n: step.round})
        : step.by === "owner" ? T("the owner") : isNumber(step.round) ? T("the mainline, after round {n}", {n: step.round})
        : (parts.job || {}).strategy === "controller" ? T("the mainline") : T("the fixed order");
      panel.append(kv([[T("Call"), el("code", {text: step.id})], [T("Tool"), el("span", {}, el("code", {text: step.tool}), " · " + stageTitle(catalog, step.stage))],
        [T("Chosen by"), by], [T("Started"), step.started_at ? day(step.started_at) + " " + clock(step.started_at) + " UTC" : null],
        [T("Took"), isNumber(step.seconds) ? duration(step.seconds) : null], [T("Outcome"), words(step.status) + (step.outcome && step.outcome !== step.status ? " · " + words(step.outcome) : "")],
        [T("Ran on"), step.candidate], [T("Made"), step.made],
        [T("Condition"), step.when ? T("if call {n} ended {outcomes}", {n: step.when.call, outcomes: (step.when.outcome || []).join(" / ")}) : null],
        [T("Artifacts"), (step.artifacts || []).length ? el("div", {class: "chips"}, step.artifacts.map((item) => chip(item.id))) : null]]));
      if (step.error) panel.append(el("div", {}, el("h4", {text: T("Error")}), el("pre", {class: "text", text: step.error})));
      if (typeof params.instructions === "string" && params.instructions)
        panel.append(el("div", {}, el("h4", {text: T("Instructions to the author")}), el("pre", {class: "text", text: params.instructions})));
      if (Array.isArray(params.requests))
        params.requests.forEach((request, index) => {
          if (request && typeof request.instructions === "string" && request.instructions)
            panel.append(el("div", {}, el("h4", {text: T("Instructions to the author") + " · " + T("request {n}", {n: index + 1}) + (request.scope ? " · " + request.scope : "")}), el("pre", {class: "text", text: request.instructions})));
        });
      if (step.params !== undefined) {
        const rest = Object.assign({}, params);
        delete rest.instructions;
        if (Array.isArray(rest.requests)) rest.requests = rest.requests.map((request) => { const copy = Object.assign({}, request); if (typeof copy.instructions === "string" && copy.instructions.length > 100) copy.instructions = "…"; return copy; });
        if (Object.keys(rest).length) panel.append(...textBlocks(T("Parameters"), rest));
      } else if (step.detail && Object.keys(step.detail).length) panel.append(el("div", {}, el("h4", {text: T("Detail")}), el("pre", {class: "json", text: JSON.stringify(step.detail, null, 2)})));
      for (const id of Object.keys(step.records || {})) panel.append(recordNode(id, step.records[id]));
      if (step.result && Object.keys(step.result).length) panel.append(...textBlocks(T("Result "), step.result));
      const sessions = (parts.sessions || []).filter((session) => session.step === step.id);
      if (sessions.length) panel.append(el("div", {}, el("h4", {text: T("Sessions")}), sessionTable(sessions, false)));
      return panel;
    }

    function recordNode(id, record_) {
      const body = el("div", {}, el("h4", {text: T("What its records say") + " · " + id}));
      if (record_.kind === "verification") {
        const checks = record_.checks || {}, size = record_.size || {};
        body.append(kv([[T("Scope"), record_.scope === "targeted" ? T("targeted") : T("full")], [T("Status"), words(record_.status)],
          [T("Checks"), isNumber(checks.total) ? T("{p} of {t} checks passed", {p: checks.passed, t: checks.total}) : null],
          [T("Size"), isNumber(size.total_tokens) ? T("{n} tokens", {n: count(size.total_tokens)}) + " · " + T("{n} of the original", {n: percent(size.retained_percent)}) + " · " + T("target {n}", {n: count(size.target_tokens)}) : null]]));
        if ((record_.not_passed || []).length)
          body.append(table([[T("Not passed")], [T("Status")], [T("Capabilities")]], record_.not_passed.map((check) =>
            el("tr", {}, cell(el("code", {text: check.name})), cell(words(check.status)), cell((check.capabilities || []).join(", "), "muted")))));
      } else if (record_.kind === "agent") {
        const overlap = record_.overlap || {}, files = record_.files || {};
        const share = (value) => value && isNumber(value.percent) ? value.percent + "%" : "–";
        body.append(kv([[T("Role"), [words(record_.role), words(record_.mode)].filter((item) => item && item !== "–").join(" · ")], [T("Status"), words(record_.status)],
          [T("Took"), isNumber(record_.seconds) ? duration(record_.seconds) : null],
          [T("Files"), record_.changes ? T("+{a} ~{m} −{r} files", {a: record_.changes.added || 0, m: record_.changes.modified || 0, r: record_.changes.removed || 0}) : null],
          [T("Same as the original"), overlap.call || overlap.drafts ? T("this call {a}, all drafts {b} (limit {l})", {a: share(overlap.call), b: share(overlap.drafts), l: (overlap.limit_percent || "–") + "%"}) : null]]));
        if (record_.instruction) body.append(el("pre", {class: "text", text: record_.instruction}));
        if (record_.problem) body.append(el("pre", {class: "text", text: record_.problem}));
        for (const key of ["added", "modified", "removed"])
          if ((files[key] || []).length) body.append(el("details", {class: "fold"}, el("summary", {text: T(key) + " · " + files[key].length}), el("pre", {class: "json", text: files[key].join("\n")})));
      } else body.append(el("pre", {class: "json", text: JSON.stringify(Object.assign({}, record_, {kind: undefined}), null, 2)}));
      return body;
    }

    // ------------------------------------------------------------ candidates and comparisons
    function candidatesSection(parts, catalog) {
      const candidates = parts.candidates || [], comparisons = parts.comparisons || [];
      const byId = new Map(comparisons.map((item) => [item.id, item]));
      const made = (row) => {
        const how = row.made || {}, out = [[words(how.by), words(how.mode)].filter((item) => item && item !== "–").join(" · ")];
        if (how.group) out.push(T("group {id}", {id: how.group.operation}) + (isNumber(how.group.request) ? " · " + T("request {n}", {n: how.group.request}) : ""));
        return out.join(" · ");
      };
      const from = (row) => {
        const how = row.made || {};
        if (how.restored_from) return T("restored from {id}", {id: how.restored_from});
        if ((how.parts || []).length) return T("parts of {ids}", {ids: how.parts.map((part) => part.id).join(", ")});
        return "";
      };
      const rows = candidates.map((row) => {
        const last = byId.get((row.comparisons || [])[row.comparisons.length - 1]), size = (last || {}).size || {};
        return el("tr", {}, cell(el("span", {}, stepLink(row.step, row.id), " ", row.delivered ? pill(T("delivered"), "good") : row.selected ? pill(T("selected"), "run") : row.current ? pill(T("current")) : null), "nw"),
          cell(row.saved_at ? clock(row.saved_at) : "–", "r"), cell(made(row), "nw"), cell(from(row), "muted"), cell(isNumber(row.files) ? count(row.files) : "–", "r"),
          cell(last && last.checks ? last.checks.passed + " / " + last.checks.total + (last.scope === "targeted" ? " (" + T("screen") + ")" : "")
            : last && last.unreadable ? unread(last) : "–", "r"),
          cell(isNumber(size.total_tokens) ? count(size.total_tokens) + " · " + percent(size.retained_percent) : "–", "r"),
          cell(row.accepted === true ? pill(T("yes"), "good") : row.accepted === false ? pill(T("no"), "bad") : "–"),
          cell((row.made || {}).reason || "", "wide muted"));
      });
      const compared = comparisons.map((row, index) => {
        const names = (row.not_passed || []).map((check) => check.name), size = row.size || {};
        return el("tr", {}, cell(stepLink(row.step, row.id), "nw"), cell(clock(row.at), "r"), cell(row.candidate, "nw"), cell(row.scope === "targeted" ? T("targeted") : T("full"), "nw"),
          cell(pill(words(row.outcome), row.outcome === "checks_passed" ? "good" : row.outcome === "regressed" ? "bad" : "warn")),
          cell(row.checks ? row.checks.passed + " / " + row.checks.total : row.unreadable ? unread(row) : "–", "r"),
          cell(names.length ? names.slice(0, 6).join(", ") + (names.length > 6 ? " " + T("and {n} more", {n: names.length - 6}) : "") : row.checks && row.checks.not_passed ? String(row.checks.not_passed) : "–", "wide muted"),
          cell(isNumber(size.total_tokens) ? count(size.total_tokens) : "–", "r"), cell(percent(size.retained_percent), "r"));
      });
      return el("section", {id: "candidates"}, el("h2", {text: T("Candidates")}),
        el("p", {class: "sub", text: T("Every candidate the job saved, and every comparison with the original.")}),
        comparisons.length > 1 ? el("div", {class: "charts"}, checksChart(comparisons), sizeChart(comparisons)) : null,
        el("div", {class: "card"}, candidates.length ? table([[T("Candidate")], [T("Saved"), "r"], [T("How it was made")], [T("From")], [T("Files"), "r"], [T("Comparison"), "r"],
          [T("Size"), "r"], [T("Accepted")], [T("Why")]], rows) : el("p", {class: "pad muted", text: T("No candidate yet.")})),
        el("h3", {text: T("Comparisons")}),
        el("div", {class: "card"}, comparisons.length ? table([[T("Record")], [T("Time"), "r"], [T("Candidate")], [T("Scope")], [T("Outcome")], [T("Passed"), "r"], [T("Not passed ")],
          [T("Tokens "), "r"], [T("of the original"), "r"]], compared) : el("p", {class: "pad muted", text: T("No comparison yet.")})));
    }

    function chartFrame(title, note, width, height) {
      const svg = svgEl("svg", {viewBox: "0 0 " + width + " " + height, role: "img", "aria-label": title});
      return {svg, card: el("div", {class: "card chart"}, el("h3", {text: title}), el("p", {text: note}), svg)};
    }
    const short = (id) => String(id || "").replace("candidate-", "c");

    function checksChart(comparisons) {
      const width = 520, height = 190, left = 34, right = 8, top = 16, bottom = 26, inner = width - left - right, tall = height - top - bottom;
      const frame = chartFrame(T("Checks passed in each comparison"), T("Full comparisons in blue, screens of named checks in gray."), width, height);
      const slot = inner / comparisons.length, thick = Math.max(3, Math.min(24, slot - 2));
      for (const share of [0, 0.5, 1]) {
        const y = top + tall * (1 - share);
        frame.svg.append(svgEl("line", {class: share ? "grid" : "axis", x1: left, x2: width - right, y1: y, y2: y}), svgEl("text", {x: left - 6, y: y + 4, "text-anchor": "end"}, share * 100 + "%"));
      }
      const every = Math.ceil(comparisons.length / 12);
      comparisons.forEach((row, index) => {
        const checks = row.checks || {}, share = checks.total ? checks.passed / checks.total : 0, x = left + slot * index + (slot - thick) / 2, tallness = Math.max(1, tall * share);
        const hit = svgEl("rect", {class: "hit", x: left + slot * index, y: top, width: slot, height: tall, tabindex: 0});
        tip(hit, row.id + " · " + (row.candidate || ""), [(row.scope === "targeted" ? T("screen") : T("full comparison")) + " · " + words(row.outcome),
          row.unreadable ? unread(row) : T("{p} of {t} checks passed", {p: checks.passed, t: checks.total}), clock(row.at)]);
        hit.addEventListener("click", () => openStep(row.step));
        frame.svg.append(hit, svgEl("path", {class: "col" + (row.scope === "targeted" ? " dim" : ""),
          d: "M" + x + "," + (top + tall) + "v" + (-(tallness - Math.min(4, tallness))) + "q0,-" + Math.min(4, tallness) + " " + Math.min(4, thick / 2) + ",-" + Math.min(4, tallness)
            + "h" + (thick - 2 * Math.min(4, thick / 2)) + "q" + Math.min(4, thick / 2) + ",0 " + Math.min(4, thick / 2) + "," + Math.min(4, tallness) + "v" + (tallness - Math.min(4, tallness)) + "z"}));
        if (index % every === 0) frame.svg.append(svgEl("text", {x: left + slot * index + slot / 2, y: height - 8, "text-anchor": "middle"}, short(row.candidate)));
        if (comparisons.length <= 10 && checks.total) frame.svg.append(svgEl("text", {class: "val", x: left + slot * index + slot / 2, y: top + tall - tallness - 4, "text-anchor": "middle"}, checks.passed + "/" + checks.total));
      });
      return frame.card;
    }

    function sizeChart(comparisons) {
      const rows = comparisons.filter((row) => isNumber((row.size || {}).total_tokens));
      if (rows.length < 2) return null;
      const width = 520, height = 190, left = 46, right = 70, top = 16, bottom = 26, inner = width - left - right, tall = height - top - bottom;
      const frame = chartFrame(T("Size at each comparison"), T("Tokens of source and configuration; the line marks the target."), width, height);
      const target = rows.map((row) => row.size.target_tokens).find(isNumber);
      const values = rows.map((row) => row.size.total_tokens).concat(isNumber(target) ? [target] : []);
      const low = Math.min(...values), high = Math.max(...values), pad = Math.max(1, (high - low) * 0.15), from = Math.max(0, low - pad), to = high + pad;
      const x = (index) => left + (rows.length === 1 ? inner / 2 : inner * index / (rows.length - 1)), y = (value) => top + tall * (1 - (value - from) / (to - from));
      for (const value of [from, (from + to) / 2, to]) frame.svg.append(svgEl("line", {class: "grid", x1: left, x2: width - right, y1: y(value), y2: y(value)}),
        svgEl("text", {x: left - 6, y: y(value) + 4, "text-anchor": "end"}, compact(Math.round(value))));
      if (isNumber(target)) frame.svg.append(svgEl("line", {class: "goal", x1: left, x2: width - right, y1: y(target), y2: y(target)}),
        svgEl("text", {class: "val", x: width - right + 6, y: y(target) + 4}, T("target {n}", {n: compact(target)})));
      frame.svg.append(svgEl("path", {class: "path", d: rows.map((row, index) => (index ? "L" : "M") + x(index).toFixed(1) + "," + y(row.size.total_tokens).toFixed(1)).join("")}));
      const every = Math.ceil(rows.length / 10);
      rows.forEach((row, index) => {
        const point = svgEl("circle", {class: "pt" + (row.scope === "targeted" ? " dim" : ""), cx: x(index), cy: y(row.size.total_tokens), r: 4});
        const hit = svgEl("circle", {class: "hit", cx: x(index), cy: y(row.size.total_tokens), r: 12, tabindex: 0});
        tip(hit, row.id + " · " + (row.candidate || ""), [T("{n} tokens", {n: count(row.size.total_tokens)}) + " · " + T("{n} of the original", {n: percent(row.size.retained_percent)}), clock(row.at)]);
        hit.addEventListener("click", () => openStep(row.step));
        frame.svg.append(point, hit);
        if (index % every === 0) frame.svg.append(svgEl("text", {x: x(index), y: height - 8, "text-anchor": "middle"}, short(row.candidate)));
      });
      const last = rows[rows.length - 1];
      frame.svg.append(svgEl("text", {class: "val", x: x(rows.length - 1) + 8, y: y(last.size.total_tokens) + (isNumber(target) && Math.abs(y(last.size.total_tokens) - y(target)) < 12 ? (last.size.total_tokens > target ? -8 : 16) : 4)}, compact(last.size.total_tokens)));
      return frame.card;
    }

    // ------------------------------------------------------------ sessions
    function sessionTable(sessions, withStep) {
      return table([["#"], [T("Start"), "r"], [T("Role")], [T("Time "), "r"], [T("Input tokens"), "r"], [T("Output tokens"), "r"], [T("Cost"), "r"], [T("Turns"), "r"], [T("Model")], [T("Exit"), "r"]]
        .concat(withStep ? [[T("Step")]] : []), sessions.map((session) => {
        const tokens = session.tokens || {};
        return el("tr", {}, cell(session.id, "muted"), cell(session.started_at ? clock(session.started_at) : "–", "r"), cell(roleTitle(session.role)), cell(duration(session.seconds), "r"),
          cell(isNumber(tokens.input) ? count(tokens.input) : isNumber(tokens.total) ? count(tokens.total) : "–", "r"), cell(isNumber(tokens.output) ? count(tokens.output) : "–", "r"),
          cell(isNumber(session.cost_usd) ? money(session.cost_usd) : "–", "r"), cell(isNumber(session.turns) ? count(session.turns) : "–", "r"),
          cell([session.model, session.effort].filter(Boolean).join(" / ") || "–", "muted"), cell(session.exit_code === null || session.exit_code === undefined ? "–" : String(session.exit_code), "r"),
          withStep ? cell(stepLink(session.step)) : null);
      }));
    }
    function sessionsSection(parts) {
      const sessions = parts.sessions || [], totals = (parts.totals || {}).sessions || {}, roles = totals.by_role || {};
      const names = Object.keys(roles).sort((a, b) => roles[b].seconds - roles[a].seconds), most = Math.max(1, ...names.map((name) => roles[name].seconds));
      const anyCost = names.some((name) => isNumber(roles[name].cost_usd));
      const rows = names.map((name) => {
        const row = roles[name];
        return el("tr", {}, cell(roleTitle(name)), cell(count(row.sessions), "r"), cell(duration(row.seconds), "r"),
          cell(el("i", {class: "share", style: "width:" + Math.max(2, 160 * row.seconds / most).toFixed(0) + "px"})),
          cell(count(row.input_tokens), "r"), cell(count(row.cached_input_tokens), "r"), cell(count(row.output_tokens), "r"), anyCost ? cell(isNumber(row.cost_usd) ? money(row.cost_usd) : "–", "r") : null);
      });
      if (names.length > 1) rows.push(el("tr", {}, cell(el("b", {text: T("Total")})), cell(count(totals.recorded), "r"), cell(duration(totals.seconds), "r"), cell(""),
        cell(count(names.reduce((sum, name) => sum + roles[name].input_tokens, 0)), "r"), cell(count(names.reduce((sum, name) => sum + roles[name].cached_input_tokens, 0)), "r"),
        cell(count(names.reduce((sum, name) => sum + roles[name].output_tokens, 0)), "r"), anyCost ? cell(money(totals.cost_usd), "r") : null));
      return el("section", {id: "sessions"}, el("h2", {text: T("Model sessions")}),
        el("p", {class: "sub", text: T("Every model session the job started, by role. Time is the sessions' own time added up; sessions that ran at once count each.")}),
        sessions.length ? [el("div", {class: "card"}, table([[T("Role")], [T("Sessions "), "r"], [T("Time "), "r"], [""], [T("Input tokens"), "r"], [T("of which cached"), "r"], [T("Output tokens"), "r"]]
          .concat(anyCost ? [[T("Cost"), "r"]] : []), rows)),
          el("details", {class: "card fold", style: "margin-top:12px"}, el("summary", {text: T("All {n} sessions", {n: sessions.length})}), sessionTable(sessions, true))]
          : el("p", {class: "muted", text: T("No model session was recorded.")}));
    }

    // ------------------------------------------------------------ owner, host, events
    function ownerSection(parts) {
      const owner = parts.owner || {}, questions = owner.questions || [], flags = owner.flagged_checks || [], unknowns = owner.unknowns || [];
      if (!questions.length && !flags.length && !unknowns.length) return el("section", {id: "owner", hidden: true});
      return el("section", {id: "owner"}, el("h2", {text: T("Questions, flagged checks and open questions")}),
        questions.map((item) => el("div", {class: "card pad", style: "margin-top:10px"},
          el("div", {class: "muted", text: item.id + " · " + clock(item.asked_at) + (item.capabilities.length ? " · " + item.capabilities.join(", ") : "")}),
          el("h4", {style: "margin:8px 0 2px", class: "reason-label", text: T("Question")}), el("pre", {class: "text", text: item.question || ""}),
          el("h4", {style: "margin:8px 0 2px", class: "reason-label", text: T("Answer") + (item.answered_at ? " · " + clock(item.answered_at) : "")}),
          item.answer ? el("pre", {class: "text", text: item.answer}) : el("span", {class: "muted", text: item.answered ? "✓" : T("not answered")}))),
        flags.length ? el("div", {class: "card", style: "margin-top:10px"}, table([[T("Flagged check")], [T("Time"), "r"], [T("Why")], [T("Artifacts")]], flags.map((item) =>
          el("tr", {}, cell(el("code", {text: item.check})), cell(clock(item.flagged_at), "r"), cell(item.reason || "", "wide"), cell((item.evidence || []).join(", "), "muted"))))) : null,
        unknowns.length ? el("div", {class: "card", style: "margin-top:10px"}, table([[T("Open question")], [T("Status")], [T("Capabilities")]], unknowns.map((item) =>
          el("tr", {}, cell(item.question || "", "wide"), cell(words(item.status)), cell((item.capabilities || []).join(", "), "muted"))))) : null);
    }

    function beforeSection(document_, catalog) {
      const run = document_.run;
      if (!run) return el("section", {id: "before"}, el("h2", {text: T("Before the job")}), el("p", {class: "muted", text: T("No run page record: this job was recorded by its directory.")}));
      const names = catalog.host_steps || {};
      const stage = (id) => {
        const item = (run.stages || {})[id] || {};
        return el("div", {class: "card pad"}, el("h3", {style: "margin-top:0"}, stageTitle(catalog, id) + " ", pill(words(item.status), item.status === "done" ? "good" : item.status === "failed" ? "bad" : item.status === "active" ? "run" : "")),
          item.summary ? el("p", {text: item.summary}) : null,
          (item.steps || []).length ? [el("h4", {class: "reason-label", text: T("Reported steps")}), el("div", {class: "scroll"}, el("table", {}, el("tbody", {}, item.steps.map((step) =>
            el("tr", {}, cell(el("span", {}, el("i", {class: "dot t-" + ({done: "good", failed: "bad", active: "run"}[step.status] || "neutral") + (step.status === "skipped" || step.status === "pending" ? " hollow" : "")}),
              " " + (names[step.id] ? T(names[step.id]) : step.id || ""))), cell(words(step.status), "muted"), cell(step.label || "", "wide"))))))] : null,
          (item.metrics || []).length ? [el("h4", {class: "reason-label", style: "margin-top:12px", text: T("Reported numbers")}), kv(item.metrics.map((row) => [row.label, row.value]))] : null);
      };
      const events = run.events || [];
      return el("section", {id: "before"}, el("h2", {text: T("Before the job")}),
        el("p", {class: "sub", text: T("What the host agent reported before the job existed: discovery and the selection.")}),
        el("div", {class: "result"}, stage("discover"), stage("scope")),
        events.length ? el("details", {class: "card fold", style: "margin-top:12px"}, el("summary", {text: T("The host agent's events") + " · " + events.length}),
          table([[T("Time"), "r"], [T("Stage")], [T("Status")], [T("Message")]], events.map((event) =>
            el("tr", {}, cell(clock(event.time), "r"), cell(stageTitle(catalog, event.stage)), cell(words(event.status), "muted"), cell(event.message || "", "wide"))))) : null);
    }

    function eventsSection(document_, parts) {
      const events = parts.events || [];
      return el("section", {id: "events"}, el("h2", {text: T("Events")}), el("p", {class: "sub", text: T("The job's own events, oldest first.")}),
        el("details", {class: "card fold"}, el("summary", {text: T("All {n} events", {n: events.length})}),
          table([[T("Time"), "r"], [T("Phase")], [T("Message")]], events.map((event) =>
            el("tr", {}, cell(clock(event.time), "r"), cell(el("code", {text: event.phase || ""})), cell(event.message || "", "wide"))))));
    }

    // ------------------------------------------------------------ several trajectories side by side
    function compareSection() {
      const rows = data.trajectories.map((item, index) => {
        const job = item.job || {}, totals = item.totals || {}, sessions = totals.sessions || {}, full = lastFull(item), size = totals.size || {};
        const parallel = ((((job.settings || {}).strategy) || {}).parallel || {}).enabled;
        const authors = ((sessions.by_role || {}).author || {}).sessions;
        return el("tr", {class: "clickable", tabindex: 0, on: {click: () => { state.index = index; state.compare = false; state.part = "main"; render(); },
          keydown: (event) => { if (event.key === "Enter") { state.index = index; state.compare = false; render(); } }}},
          cell(el("span", {}, el("b", {text: item.label || item.project || T("Trajectory")}), " ", el("span", {class: "muted mono", text: String(job.job_id || "").slice(0, 8)}),
            // a run rebuilt from a Markdown trajectory holds less than a recorded one: its row says so
            (item.recorder || {}).rebuilt ? el("div", {class: "muted", text: T("rebuilt from a Markdown trajectory")}) : null), "run"),
          cell(pill(job.status ? words(job.status) : T("not submitted"), statusTone(job.status))),
          cell((job.strategy === "controller" ? T("controller") : job.strategy ? T("fixed order") : "–") + (parallel ? " · " + T("parallel mode") : "")),
          cell(duration(totals.wall_seconds), "r"), cell(count((totals.rounds || {}).recorded), "r"), cell(count((totals.calls || {}).recorded), "r"),
          cell(isNumber(authors) ? count(authors) : "–", "r"), cell(compact(sessions.tokens), "r"), cell(isNumber(sessions.cost_usd) ? money(sessions.cost_usd) : "–", "r"),
          cell(count(totals.candidates), "r"), cell(full && full.checks ? full.checks.passed + " / " + full.checks.total : "–", "r"),
          cell(isNumber(size.retained_percent) ? percent(size.retained_percent) + " · " + compact(size.total_tokens) : "–", "r"));
      });
      return el("section", {id: "compare"}, el("h2", {text: T("Compare")}), el("p", {class: "sub", text: T("The trajectories of this page side by side. Click a row to open it.")}),
        el("div", {class: "card"}, table([[T("Run")], [T("Status")], [T("Strategy")], [T("Run time"), "r"], [T("Rounds"), "r"], [T("Calls"), "r"], [T("Author calls"), "r"],
          [T("Tokens"), "r"], [T("Cost"), "r"], [T("Candidates"), "r"], [T("Final checks"), "r"], [T("Final size"), "r"]], rows)));
    }

    function footer(document_, all) {
      const recorder = document_.recorder, sources = document_.sources || {};
      return el("footer", {},
        all ? null : el("div", {text: T("Recorded {when} by nanolize {version}, {n} time(s); detail: {detail}.", {when: day(recorder.recorded_at) + " " + clock(recorder.recorded_at, false) + " UTC",
          version: recorder.nanolize, n: recorder.snapshots, detail: recorder.detail})}),
        all ? null : el("div", {text: T("Records read") + ": " + Object.keys(sources).map((key) => key + " (" + sources[key] + ")").join(", ")}),
        el("div", {style: "margin-top:8px", text: T("Limits of this record") + ":"}), el("ul", {}, (document_.limitations || []).map((text) => el("li", {text: T(text)}))));
    }

    let resized = null;
    window.addEventListener("resize", () => { clearTimeout(resized); resized = setTimeout(() => { renderTimeline(); renderMoment(); }, 150); });
    window.addEventListener("hashchange", () => { if (window.location.hash.startsWith("#step-")) openStep(decodeURIComponent(window.location.hash.slice(6))); });
    render();
  }

  return {LOCALES, ZH, T, setLanguage, count, compact, duration, brief, textWidth, clock, day, money, percent, words, ms, timeScale, pack, lanes, blocks, callLine, matches, tiles,
    lastFull, statusTone, sessionTone, momentAt, graphAt, marksAt, boundaries, timeAt, facts, recordEnd, start};
});
