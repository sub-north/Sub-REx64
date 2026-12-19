// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Function graph panel for the run page: the capabilities as they were mapped and as they were
   selected (stage 02, either at a click), the checks assigned to each selected capability with the
   original's result (stage 03), and every round's result (stages 04-05). From stage 03 on only the
   selected capabilities are drawn. Under each capability stand its tests, each with its result and
   its name read as words. Pure functions are exported for tests; the browser part
   follows the stage shown in #detail-main, polls /api/graph only for changes, and builds DOM with
   textContent only (manifest and job text is data). The graph arrives projected and bounded by
   run_dashboard._function_graph. It loads after run-dashboard.js and shares its job states, mode
   names and translation. */
(function (root, factory) {
  "use strict";
  if (typeof module === "object" && module.exports) module.exports = factory(require("./run-dashboard.js"));
  else {
    const api = factory(root.NanolizeRunDashboard);
    root.NanolizeRunGraph = api;
    // The panel that runs on this page (null where the page has none): a page that feeds the graph itself asks
    // it to read again (refresh) when what it feeds has changed.
    if (root.document) api.panel = api.start(root);
  }
})(typeof self !== "undefined" ? self : this, function (dashboard) {
  "use strict";

  const {TERMINAL, MODES, T, setLocale} = dashboard;
  const STATES = ["passed", "partial", "failed", "untested", "retired", "pending"];

  /* Graph-only Chinese strings, added to the page's shared table; English is the key. */
  const ZH = {
    "Function graph · selected scope": "功能图 · 选择的范围",
    "Function graph · assigned tests": "功能图 · 测试分配",
    "Function graph · test results by round": "功能图 · 每轮测试结果",
    "The graph appears once the job has frozen its plan.": "job 冻结规划后显示功能图。",
    "Loading the function graph…": "正在加载功能图…",
    "Tests assigned · the original passes them": "已分配测试 · 原版通过",
    "Some assigned checks have no usable original result": "部分已分配检查在原版上没有可用结果",
    "An assigned check does not pass on the original": "有已分配检查在原版上未通过",
    "Baseline not captured yet": "基线尚未采集", "No usable assigned tests": "没有可用的已分配测试",
    "Out of scope": "不在范围内", "All assigned checks passed": "已分配检查全部通过",
    "Some assigned checks were not tested": "部分已分配检查未测试",
    "An assigned check failed": "有已分配检查未通过", "Waiting for this round": "等待本轮结果", "Not tested": "未测试",
    "partial": "部分", "not tested": "未测试", "out of scope": "不在范围内", "dropped": "丢弃", "waiting": "等待中",
    "Capabilities {nodes} · in scope {scope} · assigned checks {checks} over {tests} tests · in-scope leaves without a usable test {gaps}":
      "能力 {nodes} 个 · 在范围内 {scope} 个 · 已分配检查 {checks} 项（共 {tests} 个测试）· 在范围内但没有可用测试的叶节点 {gaps} 个",
    " · partly usable {n}": " · 部分可用 {n} 个", " · failing original baseline {n}": " · 原版基线未通过 {n} 个",
    "Round {n} · {mode}: ": "第 {n} 轮 · {mode}：", "Round {n} · {mode} (screen only): ": "第 {n} 轮 · {mode}（仅筛查）：",
    "No finished round yet: ": "还没有完成的轮次：",
    "{passed} passed · {partial} partly tested · {failed} failed · {untested} not tested":
      "{passed} 个通过 · {partial} 个部分测试 · {failed} 个未通过 · {untested} 个未测试",
    "After selection": "筛选后", "Before selection": "筛选前", "Selection": "筛选",
    "What was submitted: only the selected capabilities and their checks": "提交的结果：只有选中的能力和它们的检查",
    "Everything that was mapped; what the selection removed is marked": "梳理出的全部内容；被筛选掉的会标出来",
    "Selected {kept} of {nodes} capabilities · removed {removed} · {checks} over {tests}":
      "选中 {kept} / {nodes} 个能力 · 移除 {removed} 个 · {checks}，共 {tests}",
    "All {nodes} capabilities as mapped · the selection removed {removed} · {checks} over {tests}":
      "梳理出的全部 {nodes} 个能力 · 筛选移除了 {removed} 个 · {checks}，共 {tests}",
    "The job has not planned yet: this is the selection as it was submitted. Checks are sorted once the plan is frozen.":
      "job 还没有生成规划：这里是提交时的选择。规划冻结后，检查会重新归类。",
    "Tests in the graph": "在图中显示测试", "Under each capability: its tests, each with its result": "在每个能力下列出它的测试和结果",
    "+{n} more tests": "还有 {n} 个测试", "+{n} more test": "还有 {n} 个测试",
    "{passed}/{total} tests passed": "{passed}/{total} 个测试通过", "{test} · {state}": "{test} · {state}",
    "passed, in a round that is not verified": "通过，但这一轮未完成验证", "passed on the original": "原版通过",
    "no usable result on the original": "原版上没有可用结果",
    "waiting for the baseline": "等待基线", "the check failed without naming its tests": "检查未通过，但没有指出是哪些测试",
    "passed": "通过", "failed": "未通过", "not run": "未运行",

    "screen only": "仅筛查", "Targeted screen only: the full verification has not run in this round": "仅定向筛查：本轮尚未运行完整验证",
    "record too large ({bytes} bytes)": "记录过大（{bytes} 字节）",
    "unstable on the original": "原版结果不稳定", "original: {status}": "原版：{status}", "timed_out": "超时", "error": "出错",
    " · round {n} ({mode}) is running": " · 第 {n} 轮（{mode}）进行中",
    "Next round": "下一轮",
    "#{n} {mode} · running": "#{n} {mode} · 进行中",
    "No direct tests": "没有直接测试", "Its checks are not listed here": "这里没有列出它的检查",
    " · {n} whose checks are not listed here": " · {n} 个的检查没有列在这里",
    "Capabilities {nodes} · in scope {scope} · checks listed here {checks} over {tests} tests": "能力 {nodes} 个 · 在范围内 {scope} 个 · 这里列出的检查 {checks} 项（共 {tests} 个测试）",
    "This graph shows a part of the plan: the checks of this capability are not listed in it": "这张图只显示规划的一部分：这个能力的检查没有列在里面",
    "{n} check": "{n} 项检查", "{n} checks": "{n} 项检查",
    "{n} test": "{n} 个测试", "{n} tests": "{n} 个测试", "{checks} · {tests}": "{checks} · {tests}",
    "{checks} · waiting": "{checks} · 等待中", "{passed}/{total} checks passed": "{passed}/{total} 项检查通过",
    " · {n} failed": " · {n} 项未通过", "{label}: {state}": "{label}：{state}", "Round {n}: {state}": "第 {n} 轮：{state}",
    "Function-level behavior of {label}": "{label} 的功能点",
    "Select a capability to see its assigned checks and every test.": "点击一个能力，查看分配给它的检查和每一个测试。",
    "Function-level behavior · part of {label}": "功能点 · 属于 {label}",
    "Checks are assigned to capabilities, not to individual behaviors; this one is covered by the checks of {label} below.":
      "检查分配到能力，而不是单个功能点；这个功能点由下方 {label} 的检查覆盖。",
    "Root capability": "根能力", "Capability group": "能力分组", "Capability": "能力",
    "out of scope (removed in stage 02)": "不在范围内（阶段 02 已移除）", "in scope": "在范围内", "required": "必需",
    "locked": "已锁定", "part of {label}": "属于 {label}", "{n} source file": "{n} 个源文件", "{n} source files": "{n} 个源文件",
    "Depends on {names}": "依赖 {names}", "Descendants: {counts}": "后代：{counts}", "{n} {state}": "{n} 个{state}",
    "Selected source leaf without a usable check": "选中的源码叶节点没有可用检查",
    "No valid test: {why}": "没有有效测试：{why}", "No valid leaf test": "没有有效的叶节点测试", "Exempted: not covered": "已豁免，不算覆盖",
    "Kept": "保留", "Kept in part": "部分保留",
    "Kept as the original’s: no author rewrites it": "保留：代码保持原样，不会被重写",
    "Frozen": "已冻结", "Partly frozen": "部分冻结", "To freeze": "待冻结", "No tests": "无测试", "Dropped": "丢弃",
    "Verified": "已验证", "Partly verified": "部分验证", "Failed": "未通过", "To verify": "待验证", "Not verified": "未验证", "Exempted by the owner; not covered: {why}": "所有者已豁免，不算覆盖：{why}",
    "no assigned check": "没有分配检查", "fails on the original": "在原版上未通过", "not repeated identically": "重复运行结果不一致",
    "original role not proven": "无法证明是原版测试", "requested case report missing": "缺少要求的用例报告",
    "no passing cases": "没有通过的用例", "uses private names": "使用了私有名称",
    "no behavioral failure when knocked out": "敲除后没有因行为失败", "knockout not run within the budget": "预算内未完成敲除",
    "knockout could not run": "敲除未能运行", "its batch got no GPU": "所在批次没有申请到 GPU",
    "{n} assigned check": "{n} 项已分配检查", "{n} assigned checks": "{n} 项已分配检查", " · round {n}": " · 第 {n} 轮",
    "No checks are assigned directly to this capability": "没有直接分配给这个能力的检查",
    "original": "原始测试", "adapted": "改写测试", "contract": "契约测试", "check": "检查",
    "Retained": "保留", "Needs adaptation": "需要改写", "compares {what}": "比对{what}", "exit": "退出码", "output": "输出",
    "spans excluded capabilities": "涉及已排除的能力", "adapts {name}": "改写自 {name}", "replaced by {name}": "已由 {name} 替代", "{n} failing": "{n} 个失败",
    "whole file": "整个文件", "Showing the first {shown} of {total} tests.": "只显示前 {shown} 个，共 {total} 个测试。",
    "Compares the program's output with the frozen original; no pytest node ids.": "比对程序输出与冻结的原版；没有 pytest 用例 ID。",
    "No pytest node ids were declared for this check.": "这项检查没有声明 pytest 用例 ID。",
    "Source files ({n})": "源文件（{n}）",
    "Only part of this large plan is shown.": "规划较大，这里只显示其中一部分。",
    // the capabilities somebody works on right now (liveMarks)
    "Now": "此刻", "working on it": "正在处理", "queued": "排队中", "done in this step": "这一步里已完成", "not completed in this step": "这一步里未完成",
    " · {n} capability worked on now": " · 此刻有 {n} 个能力正在处理", " · {n} capabilities worked on now": " · 此刻有 {n} 个能力正在处理",
    "{label}: {state} · now: {work}": "{label}：{state} · 此刻：{work}",
  };
  for (const [key, value] of Object.entries(ZH)) if (!Object.hasOwn(dashboard.ZH, key)) dashboard.ZH[key] = value;
  const counted = (n, one, many) => T(n === 1 ? one : many, {n});

  const GLYPH = {passed: "✓", partial: "◐", failed: "✗", untested: "–", retired: "⊘", pending: "…", unknown: "?"};
  const LEGEND = {
    assign: {passed: "Tests assigned · the original passes them", partial: "Some assigned checks have no usable original result",
      failed: "An assigned check does not pass on the original", pending: "Baseline not captured yet",
      untested: "No usable assigned tests", retired: "Out of scope"},
    results: {passed: "All assigned checks passed", partial: "Some assigned checks were not tested",
      failed: "An assigned check failed", pending: "Waiting for this round", untested: "Not tested", retired: "Out of scope"},
  };
  /* A node's state in a word, for the legend: the words the overview page gives a capability's state (frozen: its
     tests stand on the original; verified: they pass on the rewrite; dropped: not selected), and where a state of
     this graph lies between two of those, the word with "partly" or "to". The sentence of LEGEND is what the
     legend's entry and the node say when pointed at. */
  const WORD = {
    assign: {passed: "Frozen", partial: "Partly frozen", failed: "Failed", pending: "To freeze", untested: "No tests", retired: "Dropped"},
    results: {passed: "Verified", partial: "Partly verified", failed: "Failed", pending: "To verify", untested: "Not verified", retired: "Dropped"},
  };
  const SHORT = {passed: "passed", partial: "partial", failed: "failed", untested: "not tested", retired: "dropped",
    pending: "waiting"};
  const GROUPS = {retained: "Retained", needs_adaptation: "Needs adaptation", retired: "Out of scope"};
  // The original's own result per check: an unstable oracle verifies nothing, so it counts as untested.
  // A check never run on the original (for example one that needs adaptation) has no result, not a failure.
  const BASELINE = {passed: "passed", failed: "failed", unstable: "untested", not_run: "untested"};
  const hasResults = round => Boolean(round) && Object.keys(round.checks).length > 0;
  /* A round recorded as unverified (for example the environment changed during its checks) proves no
     pass, so its passes read as partial. A regressed round had no such issue; its passes stand. */
  const proven = (state, round) => state === "passed" && round && round.status && !["checks_passed", "regressed"].includes(round.status)
    ? "partial" : state;
  /* The round still running: the first after the latest finished one without results. A rejected
     round's output never reached verification, so it is not running; nor is one whose comparison was
     made and was too large to read (`unreadable`). */
  const runningRound = (rounds, latest) => rounds.find(item => !hasResults(item) && !item.rejected && !item.unreadable
    && (!latest || item.n > latest.n));
  /* What the graph shows under the stage whose panel is open, by the stage's id: Select scope (02) shows
     the scope before and after the selection, Freeze contract (03) assigns tests, Rewrite and Verify &
     repair (04-05) show results by round; any other stage has no graph. Not by the number the panel
     prints: a page that numbers its stages otherwise (an earlier version's recording) has the same graph
     under the same stages. */
  const STAGE_MODES = {scope: "scope", freeze: "assign", rewrite: "results", verify: "results"};
  function stageMode(stage) { return Object.hasOwn(STAGE_MODES, stage) ? STAGE_MODES[stage] : null; }
  /* What one test is called in a tooltip, by the result it stands under. */
  const TEST_STATE = {
    assign: {passed: "passed on the original", failed: "fails on the original", untested: "no usable result on the original",
      pending: "waiting for the baseline", unknown: "the check failed without naming its tests", retired: "out of scope"},
    results: {passed: "passed", failed: "failed", partial: "passed, in a round that is not verified", untested: "not run",
      pending: "waiting", unknown: "the check failed without naming its tests", retired: "out of scope"},
  };

  /* The capabilities somebody works on right now, as the run's flow names them (run-flow.js liveLeaves: a
     Map of capability id -> its marks, each {look, word}): a test designer writes tests for a leaf, an
     author writes the scope a capability is in. One look for a capability with several marks: one that
     runs before one that waits, before one that failed, before one that is done. */
  const LIVE_ORDER = ["running", "planned", "bad", "good", "skipped"];
  const LIVE_WORDS = {running: "working on it", planned: "queued", good: "done in this step", bad: "not completed in this step",
    skipped: "not completed in this step"};
  function liveMarks(live, id) {
    const marks = (live && live.get(id)) || [];
    if (!marks.length) return null;
    const look = LIVE_ORDER.find(value => marks.some(mark => mark.look === value)) || "skipped";
    return {look, marks, words: marks.map(mark => mark.word).filter(Boolean).join(" · ")};
  }
  let shared = new Map(), listener = null;  // what the page last said works now, and the panel that draws it
  /* The page says which capabilities are worked on now; the panel draws them again when that changed. */
  function live(found) {
    shared = found instanceof Map ? found : new Map();
    if (listener) listener();
  }

  /* A forest of capabilities with the checks assigned to each; a check naming no capability applies to every root. */
  function graphIndex(graph) {
    const byId = new Map((graph.nodes || []).map(node => [node.id, node])), roots = [];
    const children = new Map([...byId.keys()].map(id => [id, []]));
    for (const node of byId.values()) {
      const parent = node.parent !== node.id && byId.has(node.parent) ? node.parent : null;
      (parent === null ? roots : children.get(parent)).push(node);
    }
    const reached = new Set();
    const walk = start => {
      const stack = [start];
      while (stack.length) {
        const node = stack.pop();
        if (reached.has(node.id)) continue;
        reached.add(node.id); stack.push(...children.get(node.id));
      }
    };
    roots.forEach(walk);
    // A parent cycle leaves nodes unreachable from every root: cut the cycle and show them as roots.
    for (const node of byId.values()) {
      if (reached.has(node.id)) continue;
      const siblings = children.get(node.parent);
      siblings.splice(siblings.indexOf(node), 1);
      roots.push(node); walk(node);
    }
    const checks = (graph.checks || []).map(check => ({...check}));
    // An original check that needs adaptation is verified through the retained check adapting it.
    const adapters = new Map(checks.filter(check => check.group !== "retired" && check.adapts)
      .map(check => [check.adapts, check.name]));
    for (const check of checks) {
      if (check.group === "needs_adaptation" && adapters.has(check.name)) check.replaced_by = adapters.get(check.name);
    }
    const assigned = new Map([...byId.keys()].map(id => [id, []]));
    for (const check of checks) {
      const named = check.capabilities;
      for (const id of named.length ? named : roots.map(node => node.id)) if (assigned.has(id)) assigned.get(id).push(check);
    }
    return {nodes: [...byId.values()], byId, children, roots, checks, assigned, rounds: graph.rounds || []};
  }

  /* One state for several checks. A failure always shows; passes mixed with untested checks are
     "partial", never a pass, so a gap is never hidden behind a tick. */
  function combine(states) {
    const has = state => states.includes(state);
    if (has("failed")) return "failed";
    if (has("pending")) return "pending";
    if (has("partial") || (has("passed") && has("untested"))) return "partial";
    return has("passed") ? "passed" : "untested";
  }
  // Why a leaf has no valid test (leaf_coverage.why_missing reason codes).
  const PROBLEMS = {no_check: "no assigned check", not_passing_on_original: "fails on the original",
    not_repeated_identically: "not repeated identically", role_not_proven: "original role not proven",
    case_report_missing: "requested case report missing", no_passing_cases: "no passing cases",
    private_structure: "uses private names", no_behavioral_knockout_failure: "no behavioral failure when knocked out",
    knockout_not_assessed: "knockout not run within the budget", knockout_not_run: "knockout could not run",
    no_gpu_within_wait_limit: "its batch got no GPU"};
  const assessed = check => check.group !== "retired" && !check.replaced_by;
  const baselineState = check => check.group === "retired" ? "retired" : BASELINE[check.baseline] || "pending";
  /* A check's result in one round; a check missing from a finished round was not tested. */
  function checkState(check, round) {
    if (check.group === "retired") return "retired";
    const status = ((round && round.checks[check.name]) || {}).status;
    return ["passed", "failed", "untested"].includes(status) ? status : hasResults(round) ? "untested" : "pending";
  }

  /* Stage 03: a capability's directly assigned checks, coloured by the frozen original baseline. */
  function nodeAssignment(index, id) {
    const node = index.byId.get(id), checks = index.assigned.get(id) || [];
    const live = checks.filter(assessed);
    const tests = live.reduce((sum, check) => sum + (check.tests_total || 0), 0);
    if (!node || node.in_scope === false) return {status: "retired", checks, live: [], tests};
    return {status: live.length ? combine(live.map(baselineState)) : "untested", checks, live, tests};
  }

  /* Stages 04-05: a capability's result in one round, from its directly assigned checks. */
  function nodeRound(index, id, round) {
    const node = index.byId.get(id), checks = index.assigned.get(id) || [];
    const live = checks.filter(assessed);
    const counts = {passed: 0, failed: 0, untested: 0, pending: 0};
    if (!node || node.in_scope === false) return {status: "retired", checks, live: [], counts};
    for (const check of live) counts[checkState(check, round)] += 1;
    const states = Object.keys(counts).filter(state => counts[state]);
    return {status: live.length ? proven(combine(states), round) : "untested", checks, live, counts};
  }

  /* A round's overall state over every live check, including those it did not run. */
  function roundState(index, round) {
    return proven(combine(index.checks.filter(assessed).map(check => checkState(check, round))), round);
  }

  /* A capability's result in every finished round, oldest first. */
  function nodeHistory(index, id) {
    return index.rounds.filter(hasResults).map(round => ({n: round.n, status: nodeRound(index, id, round).status}));
  }

  /* Status counts over a capability's descendants, the capability itself excluded. */
  function rollup(index, id, statusOf) {
    const counts = Object.fromEntries(STATES.map(state => [state, 0]));
    const stack = [...(index.children.get(id) || [])];
    while (stack.length) {
      const node = stack.pop();
      counts[statusOf(node.id).status] += 1;
      stack.push(...(index.children.get(node.id) || []));
    }
    return counts;
  }

  /* The capabilities a view draws. "before": everything that was mapped. "after": what the
     selection kept, with the capabilities above a kept one so that the tree stays whole. */
  function scopeNodes(index, view) {
    if (view === "before") return new Set(index.byId.keys());
    const shown = new Set();
    for (const node of index.nodes) {
      if (node.in_scope === false) continue;
      for (let at = node, hops = 0; at && !shown.has(at.id) && hops < 200; at = index.byId.get(at.parent), hops += 1) shown.add(at.id);
    }
    return shown;
  }

  const within = (id, test) => id === test || id.startsWith(test + "[") || id.startsWith(test + "::");
  /* The tests of a check, one a row: those it declares by name; for a file it declares whole, the
     tests in it that the design's record names (a designed file's test functions, a scenario
     file's cases: check.named) or a failure names (else the file itself); and a failing test it
     did not declare. A parametrized case stands under the test it is a case of. */
  function checkTests(check, failing = []) {
    const noted = check.named || [], rows = [];
    const add = id => { if (!rows.includes(id)) rows.push(id); };
    for (const test of check.tests || []) {
      if (test.includes("::")) { add(test); continue; }
      const inside = [...noted, ...failing].filter(id => id.startsWith(test + "::"));
      if (inside.length) inside.forEach(add); else add(test);
    }
    for (const id of failing) if (!rows.some(test => within(id, test))) add(id);
    return rows;
  }
  /* One test's result, read from its check's: every test of a check that passed, passed. Of a
     check that failed, the tests it named failed and the others passed; one that named none did
     not say which ("unknown"). Any other state of the check is the state of each of its tests. */
  function testState(test, state, failing = []) {
    if (state !== "failed") return state;
    if (!failing.length) return "unknown";
    return failing.some(id => within(id, test)) ? "failed" : "passed";
  }
  /* What a test verifies, as far as its name says: the name of its test function, or of its
     scenario case, read as words ("test_keeps_zero" -> "keeps zero"), under the classes it stands
     in. No sentence about behavior is shown: none is written. None for a whole file. */
  function describeTest(check, test) {
    const parts = test.split("::");
    if (parts.length < 2) return null;
    const [, name, param] = parts[parts.length - 1].match(/^(.*?)(\[.*\])?$/);
    const words = value => value.replace(/^_*[Tt]est_*/, "").replace(/([a-z0-9])([A-Z])/g, "$1 $2").replaceAll("_", " ").trim().toLowerCase();
    const group = parts.slice(1, -1).map(words).filter(Boolean).join(" · ");
    return (group ? group + ": " : "") + (words(name) || name) + (param ? " " + param : "");
  }
  /* A check's state and the tests it named as failing, on the original ("assign", also stage 02) or in a round. */
  function checkResult(check, mode, round) {
    if (mode !== "results") return {state: baselineState(check), failing: check.baseline_failed_tests || []};
    return {state: proven(checkState(check, round), round), failing: ((round && round.checks[check.name]) || {}).failed_tests || []};
  }
  /* Every test of a capability's live checks with its result, failing ones first. A check without
     test ids is one row: the check itself. ``whole`` (stage 02 before the selection) also lists
     the tests of what the selection removed, which have no result: they are out of scope. */
  function nodeTests(index, id, mode, round, whole = false) {
    const node = index.byId.get(id), rows = [];
    if (!node || (node.in_scope === false && !whole)) return rows;
    const removed = check => node.in_scope === false || check.group === "retired";
    for (const check of (index.assigned.get(id) || []).filter(check => whole ? !check.replaced_by : assessed(check))) {
      const {state, failing} = removed(check) ? {state: "retired", failing: []} : checkResult(check, mode, round);
      const tests = checkTests(check, failing);
      if (!tests.length) rows.push({check: check.name, test: null, state, note: null});
      for (const test of tests) rows.push({check: check.name, test, state: testState(test, state, failing), note: describeTest(check, test)});
    }
    const rank = row => row.state === "failed" ? 0 : row.state === "unknown" ? 1 : 2;
    return rows.map((row, position) => [row, position]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).map(([row]) => row);
  }

  /* pytest node ids grouped by file, in declaration order. */
  function testsByFile(tests) {
    const groups = new Map();
    for (const test of tests) {
      const [file, ...rest] = test.split("::");
      if (!groups.has(file)) groups.set(file, []);
      if (rest.length) groups.get(file).push(rest.join("::"));
    }
    return [...groups].map(([file, names]) => ({file, names}));
  }

  /* Whether the graph lists each capability's tests under it: only for a reader who chose so in this browser
     (the graph opens on the capabilities and their counts). A browser that keeps nothing lists none. */
  const TESTS_KEY = "nanolize.run.graph.tests";
  function testsShown(win) {
    try { return Boolean(win.localStorage) && win.localStorage.getItem(TESTS_KEY) === "shown"; } catch { return false; }
  }
  function keepTests(win, shown) {
    try { if (win.localStorage) win.localStorage.setItem(TESTS_KEY, shown ? "shown" : "hidden"); } catch { /* not kept */ }
  }

  function start(win) {
    const doc = win.document, box = doc.getElementById("detail-graph"), main = doc.getElementById("detail-main");
    if (!box || !main || !win.MutationObserver) return null;
    setLocale(doc.documentElement.lang);  // already chosen by run-dashboard.js; repeated in case it stopped early
    let graph = null, version = null, loading = false, drawn = "", pick = null, roundPick = null, stage = null, timer = null;
    // Stage 02 opens on what was submitted. The graph opens on the capabilities alone, each with the count of its
    // tests: a graph that listed every test under every capability was screens long, and what is worked on now was
    // lost in it. The reader's choice to list them is kept in the browser.
    let scopeView = "after", showTests = testsShown(win);
    const TREE_TESTS = 6, DETAIL_TESTS = 200;  // tests a capability lists in the tree, and a check in the panel under it
    function h(tag, cls, ...children) {
      const node = doc.createElement(tag);
      if (cls) node.className = cls;
      for (const child of children) if (child !== null && child !== undefined && child !== false)
        node.append(typeof child === "string" ? doc.createTextNode(child) : child);
      return node;
    }
    function button(cls, label, title, onClick, pressed) {
      const node = h("button", cls, ...label);
      node.type = "button";
      if (title) node.title = title;
      if (pressed !== undefined) node.setAttribute("aria-pressed", String(pressed));
      node.addEventListener("click", onClick);
      return node;
    }
    const dot = state => h("span", "sd s-" + state, GLYPH[state] || "·");
    /* Results by round, oldest first, as a row of small squares; the round that is shown is outlined. */
    function strip(items, shown) {
      const node = h("span", "fg-hist");
      for (const item of items) {
        const cell = h("i", "s-" + item.status + (shown && item.n === shown.n ? " cur" : ""));
        cell.title = T("Round {n}: {state}", {n: item.n, state: T((item.words || LEGEND.results)[item.status] || item.status)});
        node.append(cell);
      }
      return node;
    }
    const terminal = () => Boolean(graph && graph.available && TERMINAL.has(graph.job.status));

    // The stage whose panel is open, as run-dashboard.js names it on the panel's head (renderDetail).
    function shownStage() {
      const head = main.querySelector(".detail-h");
      return head && head.dataset.stage || null;
    }
    function schedule(delay) {
      win.clearTimeout(timer);
      timer = stageMode(stage) ? win.setTimeout(poll, delay) : null;
    }
    async function poll() {
      if (loading) return;
      loading = true;
      try {
        const headers = {Accept: "application/json"};
        if (version) headers["If-None-Match"] = '"' + version + '"';
        const response = await win.fetch("/api/graph", {cache: "no-store", headers});
        if (response.status === 200) {
          graph = await response.json();
          version = graph.version;
          draw();
        }
      } catch { /* retried on the next poll */ } finally { loading = false; }
      schedule(terminal() ? 30000 : 2000);
    }
    function sync() {
      const next = shownStage();
      if (next === stage) return;
      stage = next;
      box.hidden = !stageMode(stage);
      drawn = "";
      draw();
      schedule(0);
    }

    function draw() {
      const mode = stageMode(stage);
      if (!mode) return;
      // Stage 02 is the selection page until a job exists; after Submit the graph takes its place.
      const absent = mode === "scope" && !(graph && graph.available);
      box.hidden = absent;
      if (absent) { drawn = ""; return; }
      const index = graph && graph.available ? graphIndex(graph) : null;
      const finished = index ? index.rounds.filter(hasResults) : [];
      const latest = finished.length ? finished[finished.length - 1] : null;
      const round = mode === "results" ? finished.find(item => item.n === roundPick) || latest : null;
      const next = index && !terminal() ? runningRound(index.rounds, latest) : null;
      // A running round has no records yet; the previous round's decision names it.
      const running = next && {...next, mode: next.mode || (latest && latest.decision)};
      // What is drawn: everything that was mapped only where stage 02 is asked for it, else what the selection kept.
      const view = mode === "scope" ? scopeView : "after";
      // Where a state is read from: the original's own results (stages 02-03) or a round's (04-05).
      const source = mode === "results" ? "results" : "assign";
      const key = JSON.stringify([mode, version, graph && graph.available, pick, round && round.n, running && running.n, view, showTests, [...shared]]);
      if (key === drawn) return;
      drawn = key;
      const title = h("h3", "sub", T(mode === "scope" ? "Function graph · selected scope" : mode === "assign" ? "Function graph · assigned tests"
        : "Function graph · test results by round"));
      if (!index || !index.nodes.length) {
        box.replaceChildren(title, h("p", "fg-sum", T(graph ? "The graph appears once the job has frozen its plan." : "Loading the function graph…")));
        return;
      }
      // Keep the reader's place: horizontal scroll and opened test lists survive a redraw.
      const scroll = (box.querySelector(".fg-tree") || {}).scrollLeft || 0;
      const opened = new Set([...box.querySelectorAll("details[open][data-key]")].map(node => node.dataset.key));
      const closed = new Set([...box.querySelectorAll("details:not([open])[data-key]")].map(node => node.dataset.key));
      const shown = scopeNodes(index, view), visible = node => shown.has(node.id);
      const nodes = index.nodes.filter(visible);
      const statusOf = id => source === "assign" ? nodeAssignment(index, id) : nodeRound(index, id, round);
      const states = new Map(index.nodes.map(node => [node.id, statusOf(node.id)]));
      const tally = state => nodes.filter(node => states.get(node.id).status === state).length;
      const label = node => node.label;
      const removed = index.nodes.filter(node => node.in_scope === false).length;
      let summary;
      if (mode === "scope") {
        const checks = index.checks.filter(check => view === "before" ? !check.replaced_by : assessed(check));
        summary = T(view === "before" ? "All {nodes} capabilities as mapped · the selection removed {removed} · {checks} over {tests}"
          : "Selected {kept} of {nodes} capabilities · removed {removed} · {checks} over {tests}", {
          nodes: index.nodes.length, kept: index.nodes.length - removed, removed, checks: counted(checks.length, "{n} check", "{n} checks"),
          tests: counted(new Set(checks.flatMap(check => check.tests)).size, "{n} test", "{n} tests")});
      } else if (mode === "assign") {
        const live = index.checks.filter(assessed);
        const scope = index.nodes.filter(node => node.in_scope !== false);
        // Like the readiness audit, a gap is an in-scope leaf; a group is covered through its children.
        // Where no test is listed (a record that names none) the checks' own counts say how many there are.
        const counts = {nodes: index.nodes.length, scope: scope.length, checks: live.length,
          tests: new Set(live.flatMap(check => check.tests || [])).size || live.reduce((sum, check) => sum + (check.tests_total || 0), 0),
          // With leaf test validity, a leaf without a valid test is a gap too, exempted or not.
          gaps: scope.filter(node => !index.children.get(node.id).length
            && (states.get(node.id).status === "untested" || Boolean(node.leaf_test))).length};
        // Of a part of a plan the checks listed are counted, and no leaf is said to lack a test: its checks may be among those not listed.
        summary = (graph.truncated ? T("Capabilities {nodes} · in scope {scope} · checks listed here {checks} over {tests} tests", counts)
          : T("Capabilities {nodes} · in scope {scope} · assigned checks {checks} over {tests} tests · in-scope leaves without a usable test {gaps}", counts))
          + (tally("partial") ? T(" · partly usable {n}", {n: tally("partial")}) : "")
          + (tally("failed") ? T(" · failing original baseline {n}", {n: tally("failed")}) : "");
      } else {
        const named = round && {n: round.n, mode: T(MODES[round.mode] || "Round")};
        // In a graph that shows a part of its plan, a capability without a listed check is not one that was not
        // tested: it is counted apart.
        const unlisted = graph.truncated ? nodes.filter(node => states.get(node.id).status === "untested" && !states.get(node.id).live.length).length : 0;
        // Every test of every live check once, whatever capabilities share the check.
        const testTally = {passed: 0, total: 0};
        for (const check of round ? index.checks.filter(assessed) : []) {
          const {state, failing} = checkResult(check, "results", round);
          for (const test of checkTests(check, failing)) {
            testTally.total += 1;
            testTally.passed += testState(test, state, failing) === "passed";
          }
        }
        summary = (!round ? T("No finished round yet: ") : round.complete === false ? T("Round {n} · {mode} (screen only): ", named)
          : T("Round {n} · {mode}: ", named))
          + T("{passed} passed · {partial} partly tested · {failed} failed · {untested} not tested", {
            passed: tally("passed"), partial: tally("partial"), failed: tally("failed"), untested: tally("untested") - unlisted})
          + (unlisted ? T(" · {n} whose checks are not listed here", {n: unlisted}) : "")
          + (testTally.total ? " · " + T("{passed}/{total} tests passed", testTally) : "")
          + (running ? T(" · round {n} ({mode}) is running", {n: running.n, mode: T(MODES[running.mode] || "Next round")}) : "");
      }
      const worked = nodes.filter(node => liveMarks(shared, node.id)).map(node => liveMarks(shared, node.id).look);
      const busy = worked.filter(look => look === "running").length;
      if (busy) summary += counted(busy, " · {n} capability worked on now", " · {n} capabilities worked on now");
      const parts = [h("div", "fg-head", title, h("p", "fg-sum", summary))];
      if (graph.truncated) parts.push(h("p", "fg-sum", T("Only part of this large plan is shown.")));
      if (graph.provisional) parts.push(h("p", "fg-sum fg-warn",
        T("The job has not planned yet: this is the selection as it was submitted. Checks are sorted once the plan is frozen.")));
      const bar = h("div", "fg-bar");
      if (mode === "scope") {
        const sides = h("div", "fg-seg");
        sides.setAttribute("role", "group"); sides.setAttribute("aria-label", T("Selection"));
        for (const [value, words, hint] of [["after", "After selection", "What was submitted: only the selected capabilities and their checks"],
          ["before", "Before selection", "Everything that was mapped; what the selection removed is marked"]])
          sides.append(button("fg-seg-b" + (view === value ? " on" : ""), [T(words)], T(hint), () => { scopeView = value; draw(); }, view === value));
        bar.append(sides);
      }
      bar.append(button("fg-toggle" + (showTests ? " on" : ""), [h("span", "fg-box", showTests ? "✓" : ""), T("Tests in the graph")],
        T("Under each capability: its tests, each with its result"), () => {
          showTests = !showTests;
          keepTests(win, showTests);
          draw();
        }, showTests));
      parts.push(bar);
      // Rounds whose comparison was made and was too large to read: they have no results to draw.
      const unread = index ? index.rounds.filter(item => item.unreadable && !hasResults(item)) : [];
      if (mode === "results" && (finished.length || running || unread.length)) {
        const tabs = h("div", "fg-tabs");
        tabs.setAttribute("role", "group"); tabs.setAttribute("aria-label", T("Round"));
        for (const item of finished) {
          const on = Boolean(round && item.n === round.n), screen = item.complete === false;
          tabs.append(button("fg-tab" + (on ? " on" : ""), [dot(roundState(index, item)), "#" + item.n + " " + T(MODES[item.mode] || "Round"),
            screen ? h("small", "", T("screen only")) : null], screen ? T("Targeted screen only: the full verification has not run in this round") : "",
            () => { roundPick = item === latest ? null : item.n; draw(); }, on));
        }
        for (const item of unread) tabs.append(h("span", "fg-tab", "#" + item.n + " " + T(MODES[item.mode] || "Round"),
          h("small", "", T("record too large ({bytes} bytes)", {bytes: Number(item.unreadable.bytes).toLocaleString("en-US")}))));
        if (running) tabs.append(h("span", "fg-tab running", h("span", "spin"),
          T("#{n} {mode} · running", {n: running.n, mode: T(MODES[running.mode] || "Next round")})));
        parts.push(tabs);
      }
      // What the selection removed is drawn only before it, so only there does the legend name it.
      parts.push(h("div", "fg-legend", ...Object.entries(LEGEND[source]).filter(([state]) => state !== "retired" || view === "before")
        .map(([state, words]) => { const entry = h("span", "", dot(state), T(WORD[source][state])); entry.title = T(words); return entry; }),
        // (Where the plan keeps a capability as the original's, the legend names the mark of such a node.)
        nodes.some(node => node.in_scope !== false && node.kept && node.kept.state === "whole")
          ? (() => { const entry = h("span", "fg-kept-key", h("i", "fg-kept-dot"), T("Kept")); entry.title = T("Kept as the original’s: no author rewrites it"); return entry; })() : null));
      // What a node's frame says while somebody works on it: only the looks this graph has now.
      if (worked.length) parts.push(h("div", "fg-legend fg-legend-live", h("b", "", T("Now")), ...LIVE_ORDER.filter(look => look !== "skipped" && worked.includes(look))
        .map(look => h("span", "", h("i", "fg-live-key w-" + look), T(LIVE_WORDS[look])))));

      const select = key => () => { pick = pick === key ? null : key; draw(); };
      function meta(info) {
        if (info.status === "retired") return T("Out of scope");
        // A graph that shows a part of its plan (graph.truncated) does not know of a capability whose checks it
        // does not list that it has none: it said "No direct tests" of capabilities that had dozens.
        if (!info.live.length) return graph.truncated ? T("Its checks are not listed here") : T("No direct tests");
        const checks = counted(info.live.length, "{n} check", "{n} checks");
        if (source === "assign") return T("{checks} · {tests}", {checks, tests: counted(info.tests, "{n} test", "{n} tests")});
        if (info.counts.pending === info.live.length) return T("{checks} · waiting", {checks});
        return T("{passed}/{total} checks passed", {passed: info.counts.passed, total: info.live.length})
          + (info.counts.failed ? T(" · {n} failed", {n: info.counts.failed}) : "");
      }
      function nodeButton(node, kind) {
        const info = states.get(node.id), on = pick === node.id;
        const element = button("fg-node " + kind + " s-" + info.status + (on ? " sel" : ""),
          [dot(info.status), h("span", "nm", label(node)), h("small", "", meta(info))],
          T("{label}: {state}", {label: label(node), state: T(LEGEND[source][info.status])}), select(node.id), on);
        const past = source === "results" && info.live.length ? nodeHistory(index, node.id) : [];
        if (past.length > 1) element.append(strip(past, round));
        // A leaf without a valid test of its own is a gap the contract already holds. Its checks may all pass, so
        // its sign alone does not show it: on a real run the summary counted seven such leaves and the tree marked none.
        if (node.leaf_test) element.append(h("span", "fg-gap", T(node.leaf_test === "missing" ? "No valid leaf test" : "Exempted: not covered")));
        /* Kept as the original's code (the plan's manifest: the graph's node says how much of it and why): nobody
           writes it, so its checks hold the code round it to what it needs. Said on the node, in the color of
           kept code on every page; a part kept says so and keeps the node's own look. */
        const held = node.in_scope !== false && node.kept && typeof node.kept === "object" ? node.kept.state : null;
        if (held === "whole" || held === "part") {
          element.className += " kept-" + held;
          element.append(h("span", "fg-kept", T(held === "whole" ? "Kept" : "Kept in part")));
        }
        // Somebody works on it right now: its frame says so, and a line under its name says what they do.
        const now = liveMarks(shared, node.id);
        if (now) {
          element.className += " w-" + now.look;
          element.append(h("span", "fg-live l-" + now.look, now.look === "running" ? h("span", "spin") : null, now.words || T(LIVE_WORDS[now.look])));
          element.title = T("{label}: {state} · now: {work}", {label: label(node), state: T(LEGEND[source][info.status]), work: now.words || T(LIVE_WORDS[now.look])});
        }
        element.dataset.id = node.id;
        return element;
      }
      /* A capability's own tests, each with its result and its name read as words; the rest open in the panel below. */
      function testItems(node) {
        if (!showTests) return [];
        const rows = nodeTests(index, node.id, source, round, view === "before");
        const items = rows.slice(0, TREE_TESTS).map(row => {
          const item = h("li", "fg-trow s-" + row.state, dot(row.state), h("span", "fg-tn", row.test === null ? row.check : row.note || row.test));
          item.title = T("{test} · {state}", {test: row.test || row.check, state: T(TEST_STATE[source][row.state] || row.state)});
          return item;
        });
        if (rows.length > TREE_TESTS) items.push(h("li", "fg-trow", button("fg-more", [counted(rows.length - TREE_TESTS, "+{n} more test", "+{n} more tests")],
          "", () => { pick = node.id; draw(); })));
        return items;
      }
      function branch(node, depth) {
        const items = testItems(node);
        (node.features || []).forEach((feature, position) => {
          const key = node.id + "#" + position, on = pick === key;
          items.push(h("li", "fg-feat", button("fg-node feature" + (on ? " sel" : ""), [h("span", "sd s-none", "·"), h("span", "nm", feature.label)],
            T("Function-level behavior of {label}", {label: label(node)}), select(key), on)));
        });
        for (const child of depth < 40 ? index.children.get(node.id).filter(visible) : []) items.push(h("li", "", nodeButton(child, "leaf"), branch(child, depth + 1)));
        return items.length ? h("ul", "fg-list", ...items) : null;
      }
      const tree = h("div", "fg-tree");
      const single = index.roots.length === 1 && visible(index.roots[0]) ? index.roots[0] : null;
      if (single) tree.append(h("div", "fg-rootrow", h("div", "fg-rootcard", nodeButton(single, "root"), branch(single, 40))));
      // The top row in two blocks, each in the plan's order: the capabilities with none under them (cards in a grid:
      // "fg-plain"), then the groups, which share the panel's width (run-dashboard.css). Drawn among the groups, a
      // capability of one card stood beside a group of twenty and left the height under it empty. Branches entirely
      // out of scope follow the ones being kept, in the same two blocks.
      const blocks = [[], [], [], []];
      for (const top of (single ? index.children.get(single.id) : index.roots).filter(visible)) {
        const below = [], stack = [...index.children.get(top.id).filter(visible)];
        while (stack.length) { const node = stack.pop(); below.push(node); stack.push(...index.children.get(node.id).filter(visible)); }
        const out = [top, ...below].every(node => states.get(node.id).status === "retired");
        blocks[(out ? 2 : 0) + (below.length ? 1 : 0)].push(h("div", "fg-col" + (out ? " out" : ""), nodeButton(top, "group"), branch(top, 1)));
      }
      blocks.forEach((columns, at) => { if (columns.length) tree.append(h("div", "fg-cols" + (at % 2 ? "" : " fg-plain"), ...columns)); });
      parts.push(tree, detail(index, statusOf, finished, round, source, label, shown, view));
      box.replaceChildren(...parts);
      tree.scrollLeft = scroll;
      for (const node of box.querySelectorAll("details[data-key]")) {
        if (opened.has(node.dataset.key)) node.open = true;
        else if (closed.has(node.dataset.key)) node.open = false;
      }
    }

    function detail(index, statusOf, finished, round, source, label, shown, view) {
      const panel = h("div", "fg-detail");
      const [id, feature] = pick === null ? [null, undefined] : pick.split("#");
      const node = id === null || !shown.has(id) ? null : index.byId.get(id);
      if (!node) { panel.append(h("p", "fg-sum", T("Select a capability to see its assigned checks and every test."))); return panel; }
      const parent = index.byId.get(node.parent);
      if (feature !== undefined) {
        const item = node.features[Number(feature)];
        // append() would render a null as the text "null", so optional parts are filtered first.
        panel.append(...[h("div", "fg-kicker", T("Function-level behavior · part of {label}", {label: label(node)})),
          h("h4", "", item.label), item.description ? h("p", "", item.description) : null,
          h("p", "fg-sum", T("Checks are assigned to capabilities, not to individual behaviors; this one is covered by the checks of {label} below.", {label: label(node)}))]
          .filter(Boolean));
      } else {
        const kind = index.roots.includes(node) ? "Root capability" : index.children.get(node.id).length ? "Capability group" : "Capability";
        panel.append(...[h("div", "fg-kicker", [T(kind), T(node.in_scope === false ? "out of scope (removed in stage 02)" : "in scope"),
          node.required ? T("required") : null, node.locked ? T("locked") : null,
          parent ? T("part of {label}", {label: label(parent)}) : null].filter(Boolean).join(" · ")),
          h("h4", "", label(node), " ", h("code", "", node.id)), node.description ? h("p", "", node.description) : null]
          .filter(Boolean));
        // A graph that does not say a capability's files (a part of a plan may not) counts none: it does not say "0".
        const facts = h("div", "fg-facts", ...(Array.isArray(node.files) ? [h("span", "", counted(node.files.length, "{n} source file", "{n} source files"))] : []));
        if ((node.depends_on || []).length) facts.append(h("span", "", T("Depends on {names}", {names: node.depends_on
          .map(other => index.byId.has(other) ? label(index.byId.get(other)) : other).join(", ")})));
        if (index.children.get(node.id).length) {
          const below = rollup(index, node.id, statusOf);
          // What the selection removed counts among the descendants only where it is drawn.
          facts.append(h("span", "", T("Descendants: {counts}", {counts: STATES.filter(state => below[state] && (state !== "retired" || view === "before"))
            .map(state => T("{n} {state}", {n: below[state], state: T(SHORT[state])})).join(" · ")})));
        }
        if (node.uncovered) facts.append(h("span", "fg-failed", T("Selected source leaf without a usable check")));
        // The original run result and valid coverage are separate facts: passing checks may still be no evidence.
        if (node.leaf_test) facts.append(h("span", node.leaf_test === "missing" ? "fg-failed" : "", T(node.leaf_test === "missing"
          ? "No valid test: {why}" : "Exempted by the owner; not covered: {why}", {why: (node.leaf_test_problems || [])
          .map(code => T(PROBLEMS[code] || code.replaceAll("_", " "))).join(", ")})));
        panel.append(facts);
      }
      const order = Object.keys(GROUPS);
      // A check of what the selection removed is listed only where the removed capabilities are drawn.
      const checks = (index.assigned.get(node.id) || []).filter(check => view === "before" || check.group !== "retired")
        .sort((a, b) => order.indexOf(a.group) - order.indexOf(b.group));
      panel.append(h("h5", "", checks.length ? counted(checks.length, "{n} assigned check", "{n} assigned checks")
        + (source === "results" && round ? T(" · round {n}", {n: round.n}) : "")
        : graph.truncated ? T("This graph shows a part of the plan: the checks of this capability are not listed in it")
        : T("No checks are assigned directly to this capability")));
      const words = TEST_STATE[source];
      for (const check of checks) {
        const state = check.replaced_by ? "untested" : source === "assign" ? baselineState(check) : checkState(check, round);
        // Each test's result is read from its check's; an original check replaced by its adapted version has none of its own.
        const result = check.replaced_by ? {state: "untested", failing: []} : check.group === "retired" ? {state: "retired", failing: []}
          : checkResult(check, source, round);
        const rows = checkTests(check, result.failing).map(test => ({test, state: testState(test, result.state, result.failing), note: describeTest(check, test)}));
        const failing = rows.filter(row => row.state === "failed").length || result.failing.length;
        const judged = ["passed", "failed", "partial"].includes(result.state) && rows.length > 0;
        const original = check.baseline_status || "";
        const summary = h("summary", "", dot(state), h("b", "", check.name),
          h("span", "fg-tag", T(check.role || "check")), h("span", "fg-tag", T(GROUPS[check.group])),
          check.compare ? h("span", "fg-tag", T("compares {what}", {what: T(check.compare)})) : null,
          check.mixed ? h("span", "fg-tag warn", T("spans excluded capabilities")) : null,
          check.baseline === "unstable" ? h("span", "fg-tag warn", T("unstable on the original")) : null,
          !check.replaced_by && baselineState(check) !== "passed" && original && original !== "passed"
            ? h("span", "fg-tag warn", T("original: {status}", {status: T(original)})) : null,
          check.adapts ? h("span", "fg-tag", T("adapts {name}", {name: check.adapts})) : null,
          check.replaced_by ? h("span", "fg-tag", T("replaced by {name}", {name: check.replaced_by})) : null,
          judged ? h("span", "fg-count", T("{passed}/{total} tests passed", {passed: rows.filter(row => row.state === "passed").length, total: rows.length}))
            : check.tests_total ? h("span", "fg-count", counted(check.tests_total, "{n} test", "{n} tests")) : null,
          failing ? h("span", "fg-count fg-failed", T("{n} failing", {n: failing})) : null);
        if (source === "results" && finished.length > 1 && check.group !== "retired")
          summary.append(strip(finished.map(item => ({n: item.n, status: checkState(check, item)})), round));
        const body = h("div", "fg-tests");
        if (rows.length) {
          // One row a test: its result, its name read as words, its id, and in the loop its result in every finished round.
          const past = test => source === "results" && finished.length > 1 && check.group !== "retired" ? strip(finished.map(item => {
            const then = checkResult(check, "results", item);
            return {n: item.n, status: testState(test, then.state, then.failing), words};
          }), round) : null;
          const byTest = new Map(rows.map(row => [row.test, row])), list = h("ul", "fg-tlist");
          const rank = row => row.state === "failed" ? 0 : row.state === "unknown" ? 1 : 2;
          let left = DETAIL_TESTS;
          for (const group of testsByFile(rows.map(row => row.test))) {
            if (left <= 0) break;
            list.append(h("li", "fg-file", h("code", "", group.file), " · " + (group.names.length ? String(group.names.length) : T("whole file"))));
            const inFile = (group.names.length ? group.names.map(name => byTest.get(group.file + "::" + name)) : [byTest.get(group.file)])
              .map((row, position) => [row, position]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).map(([row]) => row);
            for (const row of inFile.slice(0, left)) {
              const name = row.test.includes("::") ? row.test.slice(group.file.length + 2) : null;
              const item = h("li", "fg-t s-" + row.state, dot(row.state), h("span", "fg-t-note", row.note || T("whole file")),
                name ? h("code", "fg-t-id", name) : null, past(row.test));
              item.title = T("{test} · {state}", {test: row.test, state: T(words[row.state] || row.state)});
              list.append(item);
            }
            left -= inFile.length;
          }
          body.append(list);
          const total = Math.max(check.tests_total || 0, rows.length), listed = Math.min(rows.length, DETAIL_TESTS);
          if (total > listed) body.append(h("p", "fg-sum", T("Showing the first {shown} of {total} tests.", {shown: listed, total})));
        } else body.append(h("p", "fg-sum", T(check.compare === "output" ? "Compares the program's output with the frozen original; no pytest node ids."
          : "No pytest node ids were declared for this check.")));
        const fold = h("details", "fg-check s-" + state, summary, body);
        fold.dataset.key = node.id + ":" + check.name;
        // Open, so that every test shows without a click; a long list of checks folds all but the failing ones.
        if (checks.length <= 6 || failing) fold.open = true;
        panel.append(fold);
      }
      if (feature === undefined && (node.files || []).length) {
        const files = h("details", "fg-files", h("summary", "", T("Source files ({n})", {n: node.files.length})),
          h("ul", "", ...node.files.map(file => h("li", "", h("code", "", file)))));
        files.dataset.key = node.id + ":files";
        panel.append(files);
      }
      return panel;
    }

    new win.MutationObserver(sync).observe(main, {childList: true});
    listener = draw;
    sync();
    return {stop: () => { win.clearTimeout(timer); listener = null; }, redraw: () => { drawn = ""; draw(); },
      refresh: () => { win.clearTimeout(timer); return poll(); }};
  }

  return {ZH, STRINGS: {LEGEND, SHORT, GROUPS, MODES, PROBLEMS, TEST_STATE}, setLocale, T, stageMode, graphIndex, combine, checkState, nodeAssignment,
    nodeRound, roundState, runningRound, nodeHistory, rollup, testsByFile, scopeNodes, checkTests, testState, describeTest, checkResult, nodeTests,
    liveMarks, live, testsShown, keepTests, start};
});
