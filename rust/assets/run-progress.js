// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* What the overview page shows of a run, read from the run's records: each capability's state (selected, its
   tests ready, written, passing, failing), the scene the page is in, and how far the run is in one number.
   Pure functions over what /api/run, /api/graph and /api/plan answer; no DOM, no clock, no other script. The
   two functions that read a capability's checks (nodeAssignment, nodeRound) are the ones the run page's
   function graph draws with (run-graph.js), so that both pages say the same of a capability. Every function
   takes a record that is missing, partial, provisional or cut short, and answers without throwing. */
(function (root) {
  "use strict";

  const STAGE_IDS = ["discover", "scope", "freeze", "rewrite", "verify", "deliver"];
  /* How much of the bar each stage is, in percent (they add up to 100): the stages that take the run's time
     (freeze, rewrite, verify) share most of it. */
  const WEIGHTS = {discover: 12, scope: 6, freeze: 27, rewrite: 25, verify: 25, deliver: 5};
  /* How many steps the host agent's discovery has (run-dashboard.js DISCOVER_STEPS). The run's records list a
     step only once it began, so the share of the discovery is counted of this number, not of the steps listed. */
  const DISCOVER_STEPS = 9;
  const SCENES = ["mapping", "cloud", "select", "kept", "done"];
  const STATES = ["out", "dim", "ready", "wrote", "pass", "fail", "kept"];
  /* How a job that ended reads here. A delivery with failures is "failed": it delivered, and what it
     delivered does not hold the original's behavior. A draft job's own end (draft_ready) is its success. */
  const OUTCOMES = {succeeded: "ok", completed_with_gaps: "gaps", delivered_with_failures: "failed", failed: "failed",
    cancelled: "stopped", draft_ready: "ok"};
  const DELIVERED = ["succeeded", "completed_with_gaps", "delivered_with_failures"];

  const list = value => Array.isArray(value) ? value : [];
  const record = value => value && typeof value === "object" && !Array.isArray(value) ? value : {};
  const own = (object, key) => Object.prototype.hasOwnProperty.call(object, key);

  /* ---- A capability's checks: the same reading as the function graph's (run-graph.js) ---- */

  // The original's own result per check: an unstable oracle verifies nothing, so it counts as untested.
  const BASELINE = {passed: "passed", failed: "failed", unstable: "untested", not_run: "untested"};
  const hasResults = round => Boolean(round) && Object.keys(record(round.checks)).length > 0;
  /* A round recorded as unverified proves no pass, so its passes read as partial; a regressed round's stand. */
  const proven = (state, round) => state === "passed" && round && round.status && !["checks_passed", "regressed"].includes(round.status)
    ? "partial" : state;
  /* One state for several checks. A failure always shows; passes mixed with untested checks are "partial". */
  function combine(states) {
    const has = state => states.includes(state);
    if (has("failed")) return "failed";
    if (has("pending")) return "pending";
    if (has("partial") || (has("passed") && has("untested"))) return "partial";
    return has("passed") ? "passed" : "untested";
  }
  const assessed = check => check.group !== "retired" && !check.replaced_by;
  const baselineState = check => check.group === "retired" ? "retired" : BASELINE[check.baseline] || "pending";
  /* A check's result in one round; a check missing from a finished round was not tested. */
  function checkState(check, round) {
    if (check.group === "retired") return "retired";
    const status = record(round && record(round.checks)[check.name]).status;
    return ["passed", "failed", "untested"].includes(status) ? status : hasResults(round) ? "untested" : "pending";
  }

  /* Lookups over an /api/graph answer. `nodes`: id -> node. `children`: id -> the ids under it (a parent that
     does not exist, or that is the node itself, makes a root; a parent cycle is cut, as the function graph
     cuts it). `leaves`: the ids in scope with no child in scope, in the graph's order: what the selection kept
     and an author writes. `checksOf(id)`: the checks assigned to the capability (a check naming no capability
     applies to every root). `latest`: the newest round with results, or null; `full`: the newest one of them
     that is a full comparison, which is the one a capability's color follows (a targeted screen runs a part of
     the checks, and says nothing of the others). `byId`, `assigned`, `roots`, `rounds`, `checks`: as the
     function graph's own index names them, so that nodeAssignment and nodeRound read either index. */
  function index(graph) {
    graph = record(graph);
    const nodes = new Map();
    for (const node of list(graph.nodes)) if (node && typeof node === "object" && node.id != null && !nodes.has(node.id)) nodes.set(node.id, node);
    const children = new Map([...nodes.keys()].map(id => [id, []])), roots = [];
    for (const node of nodes.values()) {
      const parent = node.parent !== node.id && nodes.has(node.parent) ? node.parent : null;
      if (parent === null) roots.push(node.id); else children.get(parent).push(node.id);
    }
    const reached = new Set();
    const walk = start => {
      const stack = [start];
      while (stack.length) {
        const id = stack.pop();
        if (reached.has(id)) continue;
        reached.add(id); stack.push(...children.get(id));
      }
    };
    roots.forEach(walk);
    // A parent cycle leaves nodes unreachable from every root: cut the cycle and take them as roots.
    for (const node of nodes.values()) {
      if (reached.has(node.id)) continue;
      const siblings = children.get(node.parent);
      siblings.splice(siblings.indexOf(node.id), 1);
      roots.push(node.id); walk(node.id);
    }
    const checks = list(graph.checks).filter(check => check && typeof check === "object").map(check => ({...check}));
    // An original check that needs adaptation is verified through the retained check adapting it.
    const adapters = new Map(checks.filter(check => check.group !== "retired" && check.adapts).map(check => [check.adapts, check.name]));
    for (const check of checks) {
      if (check.group === "needs_adaptation" && adapters.has(check.name)) check.replaced_by = adapters.get(check.name);
    }
    const assigned = new Map([...nodes.keys()].map(id => [id, []]));
    for (const check of checks) {
      const named = list(check.capabilities);
      for (const id of named.length ? named : roots) if (assigned.has(id)) assigned.get(id).push(check);
    }
    const inScope = id => nodes.get(id).in_scope !== false;
    const leaves = [...nodes.keys()].filter(id => inScope(id) && !children.get(id).some(inScope));
    const rounds = list(graph.rounds).filter(round => round && typeof round === "object");
    const finished = rounds.filter(hasResults);
    const full = finished.filter(round => round.complete !== false);
    return {nodes, byId: nodes, children, roots, leaves, checks, assigned, rounds,
      checksOf: id => assigned.get(id) || [],
      latest: finished.length ? finished[finished.length - 1] : null,
      full: full.length ? full[full.length - 1] : null,
      truncated: graph.truncated === true, provisional: graph.provisional === true};
  }
  const cache = new WeakMap();
  /* The index of a graph, made once for each answer: states, written and progress all read it. */
  function indexOf(graph) {
    if (!graph || typeof graph !== "object") return index(null);
    if (!cache.has(graph)) cache.set(graph, index(graph));
    return cache.get(graph);
  }

  /* Stage 03: a capability's directly assigned checks, by the frozen original baseline (run-graph.js's). */
  function nodeAssignment(ix, id) {
    const node = (ix.byId || ix.nodes).get(id), checks = ix.assigned.get(id) || [];
    const live = checks.filter(assessed);
    const tests = live.reduce((sum, check) => sum + (check.tests_total || 0), 0);
    if (!node || node.in_scope === false) return {status: "retired", checks, live: [], tests};
    return {status: live.length ? combine(live.map(baselineState)) : "untested", checks, live, tests};
  }

  /* Stages 04-05: a capability's result in one round, from its directly assigned checks (run-graph.js's). */
  function nodeRound(ix, id, round) {
    const node = (ix.byId || ix.nodes).get(id), checks = ix.assigned.get(id) || [];
    const live = checks.filter(assessed);
    const counts = {passed: 0, failed: 0, untested: 0, pending: 0};
    if (!node || node.in_scope === false) return {status: "retired", checks, live: [], counts};
    for (const check of live) counts[checkState(check, round)] += 1;
    const states = Object.keys(counts).filter(state => counts[state]);
    return {status: live.length ? proven(combine(states), round) : "untested", checks, live, counts};
  }

  /* ---- What the run's records say of the whole job ---- */

  const jobOf = view => view && view.job && typeof view.job === "object" ? view.job : null;
  const ledgerOf = view => record(record(view && view.progress).ledger);
  /* Whether the run reached a milestone (flow.milestones); where the view has no flow, by the records the
     flow reads them from. */
  function reached(view, id) {
    const found = list(record(view && view.flow).milestones).find(item => item && item.id === id);
    if (found) return found.reached === true;
    const job = jobOf(view), progress = record(view && view.progress), ledger = ledgerOf(view);
    const attempts = list(progress.attempts), candidates = list(ledger.candidates);
    if (id === "mapped") return Boolean(job) || record(record(view && view.stages).discover).status === "done";
    if (id === "submitted") return Boolean(job);
    if (id === "sealed") return record(progress.freeze).checkpoint != null;
    if (id === "candidate") return candidates.length > 0 || attempts.some(attempt => attempt && attempt.head);
    if (id === "accepted") return candidates.some(candidate => candidate && candidate.accepted === true)
      || record(progress.counters).accepted_attempt != null
      || attempts.some(attempt => record(attempt && attempt.decision).behavior_accepted);
    if (id === "delivered") return Boolean(job) && DELIVERED.includes(job.status);
    return false;
  }
  const delivered = view => Boolean(jobOf(view)) && DELIVERED.includes(jobOf(view).status);

  /* Whether the main job holds a first implementation of everything it selected. A job that writes its
     selection scope by scope (it has dependency layers: progress.ledger.layers) holds it once every layer is
     written; a job that writes everything in one author call, or takes its draft job's files whole, once its
     first candidate is saved. Whatever the layers say later (a scope that has to be written again is a gap
     in them), the job held one once a full comparison has results, once a candidate's behavior was accepted
     and once it delivered: none of those is made of a part. A pair's draft job writes into its own job: what
     it wrote is here only once the main job imported it, which saves a candidate and fills the layers. */
  function implemented(view, ix) {
    if (!jobOf(view)) return false;
    if (delivered(view) || reached(view, "accepted") || (ix && ix.full && ix.full.partial_rewrite !== true)) return true;
    const layers = list(ledgerOf(view).layers).filter(layer => layer && typeof layer === "object");
    if (layers.length) return layers.every(layer => layer.state === "done");
    return reached(view, "candidate");
  }

  /* The leaves the main job's author has written. All of them once the job holds a first implementation
     (implemented). Before that, scope by scope: the capabilities of each request of a parallel group whose
     author completed (progress.ledger.groups[].requests[]), of each author call that ran by itself and
     completed (progress.ledger.writes, by the call's step in flow.steps; a call whose step the flow no longer
     lists counts unless it still runs), and of each scope of a layer that is written, as far as a request or
     a step names the scope's capabilities (the page is told at most twenty of a scope). A call that only
     reviews writes nothing.
     A pair's draft job writes the first implementation in the main job's place, and the main job imports it
     whole: what the draft job's authors completed is written (each author of its parallel group that ended
     completed, each author call of its own that did), while that job goes on or has ended ready. A draft job
     that failed or was cancelled gives nothing: the main job's own records say what is written then. */
  function written(view, graph) {
    const ix = indexOf(graph), found = new Set();
    if (!jobOf(view) || !ix.leaves.length) return found;
    // (A leaf that is kept as the original's code is in the job's tree from its first candidate on: nobody writes it.)
    if (implemented(view, ix)) return new Set(ix.leaves);
    const leaves = new Set(ix.leaves), ledger = ledgerOf(view);
    const add = ids => { for (const id of list(ids)) if (leaves.has(id)) found.add(id); };
    const scopes = new Map();  // scope -> the capability ids some record says it holds
    const note = (scope, ids) => {
      if (typeof scope !== "string" || !list(ids).length) return;
      if (!scopes.has(scope)) scopes.set(scope, new Set());
      for (const id of list(ids)) scopes.get(scope).add(id);
    };
    const steps = [...list(record(view.flow).steps), ...list(record(view.draft).steps)].filter(step => step && typeof step === "object");
    for (const step of steps) {
      const detail = record(step.detail);
      note(detail.scope, detail.writes);
      for (const author of list(detail.authors)) if (author) note(author.scope, author.capabilities);
    }
    for (const group of list(ledger.groups)) {
      for (const request of list(group && group.requests)) {
        if (!request || typeof request !== "object") continue;
        note(request.scope, request.capabilities);
        if (request.state === "ended" && request.status === "completed" && request.role !== "reviewer") add(request.capabilities);
      }
    }
    const mine = new Map(list(record(view.flow).steps).filter(step => step && step.kind === "tool" && step.id != null).map(step => [step.id, step]));
    const open = new Set(list(ledger.operations).filter(op => op).map(op => op.id));
    for (const [id, ids] of Object.entries(record(ledger.writes))) {
      const step = mine.get(id);
      if (step ? step.state === "done" && step.outcome === "completed" && record(step.detail).role !== "reviewer" : !open.has(id)) add(ids);
    }
    for (const layer of list(ledger.layers)) {
      if (layer && layer.state === "done") for (const scope of list(layer.scopes)) add(scopes.has(scope) ? [...scopes.get(scope)] : []);
    }
    const draft = record(view.draft);
    if (!["failed", "cancelled"].includes(draft.status)) {
      for (const step of list(draft.steps)) {
        const detail = record(step && step.detail);
        if (!step || typeof step !== "object" || detail.role === "reviewer") continue;
        for (const author of list(detail.authors)) if (author && author.state === "ended" && author.status === "completed") add(author.capabilities);
        if (step.kind === "tool" && step.state === "done" && step.outcome === "completed") add(detail.writes);
      }
    }
    return found;
  }

  /* ---- Each capability's state ---- */

  /* Whether a leaf's tests are ready, as far as the records go. A leaf marked as lacking a valid test or a
     usable check (leaf_test "missing" or "exempted", uncovered) is not: an exempted leaf has no test, and none
     will come. Any other is ready when every check of it that has a result on the original passed and at least
     one has: tests a designer added, which wait for their first run on the original, do not take back what was
     ready. `awaited`: the leaves whose tests are still being designed (designing), which are not ready yet. */
  function readyLeaf(ix, id, awaited) {
    const node = ix.nodes.get(id);
    if (!node || node.leaf_test || node.uncovered === true) return false;
    if (awaited && (awaited === true || awaited.has(id))) return false;
    const seen = nodeAssignment(ix, id).live.map(baselineState).filter(state => state !== "pending");
    return seen.length > 0 && combine(seen) === "passed";
  }
  /* The leaves whose tests are still being designed, in a freeze that designs tests and has not sealed its
     contract: null (none), true (every leaf) or something with `has(id)`.
     Every leaf from the first baseline until the design names its sessions: which leaves it will write tests
     for is not known before. While the designers of the first round work, a leaf one of whose listed sessions
     has not ended; and a leaf with no session listed as well, unless the step says how many sessions the round
     has and all of them are listed (a session that waits for a free slot is not listed yet: the design then
     leaves the unlisted leaves alone, and they have what they need). After the designers (the trial, the
     review), only a leaf whose session is still open. None once the designed tests are recorded, in a later
     round (it mends what the first wrote, and what was ready stays ready), in a freeze that designs no tests,
     and once the contract is sealed. So the tree lights up leaf by leaf as the designers end, never says
     "ready" of a leaf a designer still writes tests for, and takes nothing back. */
  function designing(view, ix) {
    const job = jobOf(view), freeze = record(record(record(view).progress).freeze), far = record(record(job).step_progress);
    if (!job || frozen(view, ix) || record(freeze.designed_tests).recorded === true) return null;
    const sessions = list(record(freeze.design_sessions).sessions).filter(item => item && typeof item === "object");
    if (list(freeze.design_calls).some(call => call && call.outcome === "done")) return null;
    const mine = far.tool === "design_leaf_tests";
    if (!sessions.length) {
      // Nothing says that this freeze designs but its own list of steps, or a design call that runs.
      return list(record(freeze.workspace).freeze_steps).includes("design_leaf_tests") || mine ? true : null;
    }
    if (sessions.some(item => Number.isFinite(item.round) && item.round > 1) || (mine && Number.isFinite(far.round) && far.round > 1)) return null;
    const open = new Set(sessions.filter(item => item.state !== "ended").map(item => item.leaf)), listed = new Set(sessions.map(item => item.leaf));
    const whole = !(mine && far.stage === "designers") || (Number.isFinite(far.sessions) && sessions.length >= far.sessions);
    return {has: id => open.has(id) || (!whole && !listed.has(id))};
  }
  /* Whether what a leaf lacks is settled: the contract is sealed (or the job is past that: it holds a candidate
     or a first implementation). Until then the tests are still being designed, and a leaf without a valid one
     is not ready yet, which is no gap. */
  const frozen = (view, ix) => reached(view, "sealed") || reached(view, "candidate") || implemented(view, ix);

  /* The comparison's own conclusion of each capability, where its record names them (round.capabilities), or null. */
  const verdictsOf = round => round && round.capabilities && typeof round.capabilities === "object" && !Array.isArray(round.capabilities)
    && Object.keys(round.capabilities).length ? round.capabilities : null;
  /* What a full comparison says of a leaf that is written: "pass", "fail" or "open" (neither), with the
     comparison's own word for it (`verdict`, or null) and this page's reading of the leaf's checks (`result`).
     Where the comparison names its conclusion of each capability, that conclusion decides, not the comparison's
     status as a whole: a comparison is unverified as a whole as soon as one capability has no criterion, and
     then says of every other one that it passed. But it also says "passed" of a capability that has no check
     at all, because nothing of it failed: passing is said here only of a leaf at least one of whose own checks
     ran and passed in that comparison, and that carries no mark of a missing test (leaf_test, uncovered). A
     leaf the comparison does not name, and a comparison that names none, are read by the leaf's checks. */
  function concluded(ix, id, round) {
    const node = ix.nodes.get(id) || {}, verdicts = verdictsOf(round), result = nodeRound(ix, id, round).status;
    const verdict = verdicts && typeof verdicts[id] === "string" ? verdicts[id] : null;
    const marked = Boolean(node.leaf_test) || node.uncovered === true;
    if (!verdict) return {verdict, result, state: result === "failed" ? "fail" : result === "passed" && !marked ? "pass" : "open"};
    if (verdict === "regressed" || verdict === "failed") return {verdict, result, state: "fail"};
    const ran = nodeRound(ix, id, Object.assign({}, round, {status: "checks_passed"})).counts;
    return {verdict, result, state: verdict === "passed" && !marked && ran.passed > 0 && !ran.failed ? "pass" : "open"};
  }

  /* How many tests a capability's live checks hold and how many of them passed in a round: a check without
     test ids is one; of a check that failed, the tests it named failed and the others passed, and one that
     named none passed none; a pass in a round that is not verified is no pass. Each check once, by name. */
  function tally(checks, round) {
    const seen = new Set(), tests = {total: 0, passed: 0};
    for (const check of checks) {
      if (!assessed(check) || seen.has(check.name)) continue;
      seen.add(check.name);
      const total = Math.max(1, Number(check.tests_total) || 0);
      tests.total += total;
      if (!round) continue;
      const result = record(record(round.checks)[check.name]), state = proven(checkState(check, round), round);
      if (state === "passed") tests.passed += total;
      else if (state === "failed" && list(result.failed_tests).length) tests.passed += Math.max(0, total - result.failed_tests.length);
    }
    return tests;
  }

  /* The state of every capability of the graph, groups included: id -> {state, gap, live, tests} and, beside
     what the page's contract names, `leaf`, `ready`, `wrote`, `result` and `unlisted`.

     A leaf (in scope, no child in scope):
       "out"    not in scope (the selection removed it);
       "dim"    selected, nothing more;
       "ready"  its tests are ready and nobody has written it (readyLeaf): every check of it that has a result
                on the original passed, at least one has, it carries no mark of a missing test (leaf_test,
                uncovered), and no designer still writes tests for it (designing);
       "wrote"  an author has written it (written: the main job's, or its draft job's in a pair) and no full
                comparison says more;
       "pass"   written, and in the newest full comparison with results all its checks passed (concluded), and
                it carries no mark of a missing test;
       "fail"   written, and a check of it failed in that comparison;
       "kept"   kept as the original's code, whole (the graph's node says so: `kept.state` "whole", from the
                plan's manifest): its owner chose that at the entry or on the review's page, a rule found it, or
                the job kept it because nothing here verifies it. Nobody writes it, so it is none of the states
                above from the Submit to the delivery, and counts in none of their counts (`kept`: true, with
                `reason`, the manifest's code for why). A check of it that fails in the newest full comparison
                still shows: the code round it broke what it needs, and the leaf is "fail".
     The color follows the newest full comparison: a repair that regresses takes a pass back. A comparison's
     result counts only for a leaf that is written: before that the tree still holds the original's code.
     `gap`: the leaf cannot be verified, or only in part: it has no valid leaf test or is exempted
     (leaf_test), no usable check (uncovered), no check at all, a check without a usable result on the
     original, or a newest comparison that left a part of its checks untested or unverified. Such a leaf is
     never "pass": written, it stays "wrote" with `gap`. A gap is said only once it is settled: after the
     contract is sealed (frozen), or of a leaf the job's records already exempt. While the tests are still
     designed, a leaf without a valid one is simply not ready ("dim", no gap). A leaf of a graph that shows a
     part of its plan (truncated) and lists no check of it is `unlisted` instead: its checks are not known
     here, which is neither a gap nor a pass.
     Where the comparison names its own conclusion of each capability (`round.capabilities`: passed, unverified,
     regressed), that conclusion decides (concluded): a leaf it passed, with a check of its own that ran and
     passed, is "pass"; one it could not verify, and one it passed without any check (a leaf exempted from a
     leaf test, code carried as it was), stays "wrote" with `gap`; one it found regressed is "fail". `verdict`
     holds the conclusion.
     `ready`, `wrote`: the two facts by themselves (tests ready; written), whatever the state; a leaf that
     passes is ready, so the counts never say fewer ready than passing. `result`: the
     leaf's status in the newest full comparison, or null. `tests`: the tests of its live checks and how many
     passed in that comparison (none before one).

     A group (a capability with a child in scope): the least advanced state among its leaves in scope that an
     author writes, in the order dim, ready, wrote, pass ("kept" where every leaf under it is kept as the
     original's); one failing leaf makes it "fail", since a failure always shows. `gap`:
     some leaf under it has one. `tests`: those of its own checks and of everything under it, each check once.

     `live`: what the run's flow says is worked on now (NanolizeRunFlow.liveLeaves(view), passed in as it
     is): the capability's marks, or null. */
  const ORDER = ["dim", "ready", "wrote", "pass"];
  /* Why a leaf that is kept as the original's code cannot be verified here, where that is why it is kept (the
     manifest's reasons of the groups environment, hardware and no valid test, and what kept code needs): such a
     leaf keeps its ring. One its owner chose to keep, or a rule found, has none: it is kept because it is wanted
     as it is. */
  const KEPT_UNVERIFIED = new Set(["not_importable", "original_check_failed", "no_case_on_original", "skipped_for_missing_package",
    "cause_not_readable", "gpu_not_in_time", "check_stopped", "needs_gpu", "all_cases_skipped", "gpus_beyond_node", "compiled_code",
    "no_valid_test", "needed_by_kept"]);
  const keptWhole = node => record(record(node).kept).state === "whole";
  function states(graph, view, live) {
    const ix = indexOf(graph), out = new Map();
    if (!ix.nodes.size) return out;
    const wrote = written(view, graph), round = ix.full, leaves = new Set(ix.leaves), settledNow = frozen(view, ix), awaited = designing(view, ix);
    // Where the comparison names its own conclusions, its tests are counted as they ran.
    const verdicts = verdictsOf(round);
    const counted = verdicts ? Object.assign({}, round, {status: "checks_passed"}) : round;
    const marks = id => { const found = live instanceof Map ? live.get(id) : null; return Array.isArray(found) && found.length ? found : null; };
    for (const [id, node] of ix.nodes) {
      if (node.in_scope === false) { out.set(id, {state: "out", gap: false, live: marks(id), tests: {total: 0, passed: 0}, leaf: false}); continue; }
      if (!leaves.has(id)) continue;
      const assignment = nodeAssignment(ix, id), said = round ? concluded(ix, id, round) : {verdict: null, result: null, state: "open"};
      const result = said.result, verdict = said.verdict;
      const unlisted = ix.truncated && !assignment.live.length;
      const marked = Boolean(node.leaf_test) || node.uncovered === true;
      const ready = readyLeaf(ix, id, awaited), has = wrote.has(id);
      if (keptWhole(node)) {
        // Kept as the original's code: nobody writes it. A check of it that fails once the job holds its code still shows.
        const reason = typeof node.kept.reason === "string" ? node.kept.reason : null;
        out.set(id, {state: has && said.state === "fail" ? "fail" : "kept", gap: !unlisted && settledNow && KEPT_UNVERIFIED.has(reason),
          live: marks(id), tests: tally(assignment.live, counted), leaf: true, ready: false, wrote: false, kept: true, reason, result, verdict, unlisted});
        continue;
      }
      const state = !has ? (round && round.partial_rewrite === true && assignment.status === "failed" ? "fail" : ready ? "ready" : "dim") : said.state === "open" ? "wrote" : said.state;
      const gap = !unlisted && state !== "pass" && (settledNow || node.leaf_test === "exempted")
        && (marked || ["failed", "partial", "untested"].includes(assignment.status)
          || (has && Boolean(round) && (verdict ? state === "wrote" : result === "partial" || result === "untested")));
      // (A leaf that passes had its tests ready: the counts under the bar never say fewer ready than passing.)
      out.set(id, {state, gap, live: marks(id), tests: tally(assignment.live, counted), leaf: true, ready: ready || state === "pass", wrote: has, result, verdict, unlisted});
    }
    // The groups: every capability that is left has a child in scope, and so a leaf in scope under it (the
    // index holds a forest). What stands under a child the selection removed is not the group's.
    for (const id of ix.nodes.keys()) {
      if (out.has(id)) continue;
      const below = [], checks = [...ix.checksOf(id)], stack = [...ix.children.get(id)];
      while (stack.length) {
        const child = stack.pop();
        if (ix.nodes.get(child).in_scope === false) continue;
        checks.push(...ix.checksOf(child));
        if (leaves.has(child)) below.push(out.get(child)); else stack.push(...ix.children.get(child));
      }
      // (What an author writes decides a group's state; one that holds nothing but kept code is kept.)
      const mine = below.filter(item => !item.kept);
      const state = below.some(item => item.state === "fail") ? "fail" : below.length > 0 && !mine.length ? "kept"
        : ORDER[Math.min(ORDER.length - 1, ...mine.map(item => ORDER.indexOf(item.state)))] || "dim";
      out.set(id, {state, gap: below.some(item => item.gap), live: marks(id), tests: tally(checks, counted), leaf: false,
        ready: mine.length > 0 && mine.every(item => item.ready), wrote: mine.length > 0 && mine.every(item => item.wrote),
        result: null, unlisted: false});
    }
    return out;
  }

  /* One look and one line for a capability's marks, as the function graph reads them: one that runs before
     one that waits, before one that failed, before one that is done. `draft`: every mark is the draft job's. */
  const LIVE_ORDER = ["running", "planned", "bad", "good", "skipped"];
  function liveLook(marks) {
    const rows = list(marks).filter(mark => mark && typeof mark === "object");
    if (!rows.length) return null;
    return {look: LIVE_ORDER.find(value => rows.some(mark => mark.look === value)) || "skipped",
      words: rows.map(mark => mark.word).filter(Boolean).join(" · "), draft: rows.every(mark => mark.job === "draft")};
  }

  /* ---- The scene ---- */

  /* Which of the page's scenes the run is in, and how it ended.
       "mapping"  no function graph yet (the plan is not available): the discovery is at work;
       "cloud"    the plan is there and nothing was submitted, and nobody is asked: before the review opens,
                  and in a run nobody attends (the host agent submits) until the job exists;
       "select"   the run waits for its owner's Submit (flow.focus: attention, submit), the plan is there and
                  the run is attended;
       "kept"     a job exists and has not ended: queued, preparing, at work, or paused;
       "done"     the job ended.
     A run that waits for Submit while the plan cannot be read stays in "mapping" with `attention`: there is
     nothing to select from, and the detail page holds the selection.
     `outcome`: null while the run goes on; "ok" (succeeded), "gaps" (completed with gaps), "failed" (failed,
     or delivered with failures) or "stopped" (cancelled). A run whose discovery or review failed before any
     job has ended as well: "failed", in the scene it was in.
     `attention`: the run waits for its owner (Submit in an attended run; a paused job, for an answer, an
     authorization or only a resume), with what it waits for in `waits` ({what, stage}). The page shows a
     notice and the way to the detail page. `unattended`: the review was started for a run nobody attends.
     A first job that was cancelled is "done" / "stopped" until a second one is submitted (on the detail
     page): the view then holds the new job, and the scene is "kept" again. */
  function scene(view, plan, graph) {
    view = record(view);
    const job = jobOf(view), review = record(view.review), model = record(view.model), focus = record(record(view.flow).focus);
    const unattended = review.unattended === true;
    const available = record(plan).available === true;
    const submit = focus.state === "attention" && focus.what === "submit";
    let name, outcome = null, attention = false, waits = null;
    if (job) {
      const ended = own(OUTCOMES, job.status) || (model.terminal === true && job.status !== "paused");
      name = ended ? "done" : "kept";
      if (ended) outcome = OUTCOMES[job.status] || "stopped";
      else if (job.status === "paused" || model.paused === true || focus.state === "attention") {
        attention = true;
        waits = {what: focus.state === "attention" && focus.what ? focus.what : record(job.pause).reason || "owner_hold", stage: focus.stage || null};
      }
    } else {
      // A job the graph already knows while the view does not hold it yet: the page keeps what was selected.
      const known = record(graph).available === true && record(graph).job_id != null;
      name = known ? "kept" : !available ? "mapping" : submit && !unattended ? "select" : "cloud";
      if (submit && !unattended) { attention = true; waits = {what: "submit", stage: focus.stage || "scope"}; }
      const stages = record(view.stages), states = list(model.states);
      if (record(stages.discover).status === "failed" || record(stages.scope).status === "failed" || states[0] === "failed" || states[1] === "failed") {
        outcome = "failed"; attention = false; waits = null;
        if (name === "select") name = "cloud";
      }
    }
    return {name, outcome, attention, unattended, waits};
  }

  /* ---- The bar ---- */

  const frac = (done, total) => typeof done === "number" && typeof total === "number" && total > 0 ? Math.max(0, Math.min(1, done / total)) : 0;
  /* How far a step that reports of itself has come, 0..1 (job.step_progress, said while the step runs): of a
     comparison the checks that have their result; of a baseline its checks (the first half), then its knockouts
     by the leaves done, then its scope baseline. 0 for a step that reports nothing, or another step. */
  function stepShare(job, tool) {
    const far = record(record(job).step_progress), checks = record(far.checks), knocked = record(far.knockouts);
    if (far.tool !== tool) return 0;
    if (tool === "compare_behavior") return frac(checks.done, checks.total);
    if (tool === "capture_baseline") return far.stage === "scope_baseline" ? .9 : far.stage === "knockouts" ? .5 + .4 * frac(knocked.leaves_done, knocked.leaves)
      : .5 * frac(checks.done, checks.total);
    return 0;
  }
  /* How far the freeze is before the contract is sealed, 0..0.95, from what its records say while it runs
     (progress.freeze, job.step_progress), so that the bar moves through the stage's long steps and does not jump
     at the first baseline and then wait. Its steps and their parts of the stage: the first baseline (a quarter;
     nine tenths in a freeze that designs no tests), the test design (a half: the designer sessions that ended of
     those that started, round by round, and the knockouts of each round's trial), the baseline captured again
     for the designed tests (a fifth). How many rounds a design takes is not known while it runs, so each round
     has half the room the one before it had (a half, a quarter, ...), by its own number: the records list the
     sessions of the newest design call alone, and the rounds before the first one listed are done. In a round
     the designers are seven tenths and the trial's knockouts three. Between a round's trial and the next
     round's first session the records name no trial, and a design that starts again after a pause starts its
     rounds again, so the share by itself may step back there: the page holds the bar (`previous` of progress). A view without the freeze's own account is read as before: the share of the kept leaves whose
     tests are ready. */
  function freezeShare(view, ix, share) {
    const job = jobOf(view), freeze = record(record(view.progress).freeze);
    // (An exempted leaf is ready without a test: it is no part of what the freeze prepares.)
    if (!["baseline", "design_sessions", "design_calls", "designed_tests", "workspace"].some(key => freeze[key] != null))
      return share(ix.leaves.filter(id => readyLeaf(ix, id) && ix.nodes.get(id).leaf_test !== "exempted").length);
    const steps = list(record(freeze.workspace).freeze_steps), sessions = list(record(freeze.design_sessions).sessions).filter(item => item && typeof item === "object");
    const calls = list(freeze.design_calls).filter(item => item && typeof item === "object"), far = record(record(job).step_progress);
    // Whether this freeze designs tests: its own list of steps says, or its policy; records that say neither are
    // read as a freeze that may, so the first baseline is not taken for most of the stage.
    const designs = steps.length ? steps.includes("design_leaf_tests") : record(record(freeze.workspace).leaf_test_policy).design !== false || sessions.length > 0 || calls.length > 0
      || far.tool === "design_leaf_tests";
    const captured = record(freeze.baseline).status === "ready" || sessions.length > 0 || calls.length > 0 || far.tool === "design_leaf_tests";
    const first = captured ? 1 : stepShare(job, "capture_baseline");
    if (!designs) return .9 * first;
    const designed = record(freeze.designed_tests).recorded === true || calls.some(call => call.outcome === "done");
    const roundOf = item => Number.isFinite(item.round) ? item.round : 1, knocked = record(far.knockouts);
    const rounds = [...new Set(sessions.map(roundOf))].sort((a, b) => a - b), newest = rounds.length ? rounds[rounds.length - 1] : null;
    const current = far.tool === "design_leaf_tests" && Number.isFinite(far.round) ? far.round : null;
    const ended = rounds.reduce((sum, round) => {
      const mine = sessions.filter(item => roundOf(item) === round);
      const trial = current !== round ? 0 : far.stage === "review" ? 1 : far.stage === "trial" ? frac(knocked.leaves_done, knocked.leaves) : 0;
      const part = round < newest || (current !== null && round < current) ? 1 : .7 * frac(mine.filter(item => item.state === "ended").length, mine.length) + .3 * trial;
      return sum + part / Math.pow(2, Math.max(1, round));
    }, rounds.length ? 1 - Math.pow(2, 1 - Math.max(1, rounds[0])) : current !== null ? 1 - Math.pow(2, 1 - Math.max(1, current)) : 0);
    const design = designed ? 1 : Math.min(.95, ended);
    const again = !designed ? 0 : calls.some(call => call.recapture_owed === true) ? stepShare(job, "capture_baseline") : 1;
    return .25 * first + .5 * design + .2 * again;
  }

  /* How far the run is. `percent`: an integer 0..100, the stages' shares (WEIGHTS) added up, each by how far
     it is:
       discover  the share of the host agent's steps (DISCOVER_STEPS of them; the records list a step once it
                 began) that are done or skipped (a step that runs again after a later one was done still
                 counts: the share does not go back); all of it once the repository is mapped;
       scope     all of it once a job exists;
       freeze    how far its steps are, by what they report while they run (freezeShare: the first baseline,
                 the designer sessions that ended, the knockouts, the baseline captured again); all of it once
                 the contract is sealed;
       rewrite   the share of the kept leaves that are written (in a pair, by the draft job's authors as they
                 end), short of all of it until the job holds a first implementation (implemented);
       verify    the share of the kept leaves that pass, in the best full comparison so far, not the newest:
                 a repair that regresses does not take the bar back. A comparison that names its own conclusion
                 of each capability is counted by those, as the states are. While the first comparison runs,
                 the checks that have their result move the share (up to three tenths of it). All of it once a
                 candidate's behavior was accepted;
       deliver   all of it once the job delivered.
     A stage is also full once the run reached a later milestone, so a lap back to an earlier stage keeps the
     bar. 100 is said only of a job that succeeded or completed with gaps, and of those always; a run that
     goes on, failed, was cancelled or delivered with failures stops at 99 at most and stays where it is.
     `previous` (what this function answered before, or its percent) holds the bar where records that are cut
     short would take it back (the page keeps only the newest groups and rounds): the page passes its last
     answer for the same job, and an answer for another job is not held.
     `stage`: the stage the run is in (model.current), and for a job that failed or was cancelled the stage it
     stopped in. `counts`: of the kept leaves (`leaves`; `all`: the leaves of the whole graph, kept or not),
     how many are kept as the original's code (`kept`: nobody writes them) and, of the others, how many have
     their tests ready, are written and pass now (each by itself: a leaf that passes is also
     written), and `fail`, `gap`, `unlisted`. A page lights the
     whole tree when the tone is "ok" and counts.pass equals counts.leaves less counts.kept.
     `tone`: "run" while the run goes on, "ok" succeeded, "warn" completed with gaps, "bad" failed, cancelled
     or delivered with failures. `job`: the job's id, for `previous`. */
  function progress(view, graph, known, previous) {
    view = record(view);
    const ix = indexOf(graph), job = jobOf(view), model = record(view.model);
    const state = known instanceof Map ? known : states(graph, view, null);
    /* The kept leaves, and of them the ones an author writes (`leaves`): a leaf that is kept as the original's code
       (keptWhole) is in the edition and is nobody's to write, so it counts in `kept` and in none of ready, written
       and passing, whose shares are of the leaves that are written. */
    const selected = ix.leaves, leaves = selected.filter(id => !keptWhole(ix.nodes.get(id)));
    const entries = selected.map(id => state.get(id)).filter(Boolean);
    const counts = {leaves: selected.length, kept: selected.length - leaves.length, all: [...ix.nodes.keys()].filter(id => !ix.children.get(id).length).length, ready: entries.filter(item => item.ready).length, wrote: entries.filter(item => item.wrote).length,
      pass: entries.filter(item => item.state === "pass").length, fail: entries.filter(item => item.state === "fail").length,
      gap: entries.filter(item => item.gap).length, unlisted: entries.filter(item => item.unlisted).length};
    const share = count => leaves.length ? Math.min(1, count / leaves.length) : selected.length ? 1 : 0;
    const status = job ? job.status : null, outcome = job && own(OUTCOMES, status) ? OUTCOMES[status] : null;
    const accepted = reached(view, "accepted"), done = delivered(view);
    const has = implemented(view, ix), sealed = reached(view, "sealed") || reached(view, "candidate") || has;
    const steps = list(record(record(view.stages).discover).steps).filter(step => step && typeof step === "object");
    // A step of the discovery that is done or skipped; one that runs again after a later one was done counts as well.
    const over = step => step.status === "done" || step.status === "skipped";
    const mapped = reached(view, "mapped") || Boolean(view.review);
    let best = 0;
    if (job && !accepted) {
      const wrote = written(view, graph);
      for (const round of ix.rounds) {
        if (!hasResults(round) || round.complete === false) continue;
        // Each leaf as the states read it (concluded): the comparison's own conclusion where it names one.
        best = Math.max(best, leaves.filter(id => wrote.has(id) && concluded(ix, id, round).state === "pass").length);
      }
    }
    const parts = {
      discover: mapped ? 1 : steps.length ? steps.filter((step, at) => over(step) || (step.status === "active" && steps.slice(at + 1).some(over))).length / Math.max(steps.length, DISCOVER_STEPS) : 0,
      scope: job ? 1 : 0,
      freeze: !job ? 0 : sealed || accepted || done ? 1 : Math.min(.95, freezeShare(view, ix, share)),
      rewrite: !job ? 0 : has ? 1 : Math.min(.95, share(counts.wrote)),
      verify: !job ? 0 : accepted || outcome === "ok" || outcome === "gaps" ? 1 : Math.max(share(best), .3 * stepShare(job, "compare_behavior")),
      deliver: done ? 1 : 0,
    };
    let percent = Math.round(STAGE_IDS.reduce((sum, id) => sum + WEIGHTS[id] * parts[id], 0));
    const id = job && job.job_id != null ? job.job_id : null;
    const held = typeof previous === "number" ? previous : previous && typeof previous === "object" && previous.job === id ? previous.percent : null;
    if (Number.isFinite(held)) percent = Math.max(percent, Math.round(held));
    percent = outcome === "ok" || outcome === "gaps" ? 100 : Math.max(0, Math.min(99, percent));
    // The stage: where the run is; of a job that failed or was cancelled, where it stopped.
    const shown = list(model.states);
    let n = Number.isInteger(model.current) ? model.current : job ? (own(OUTCOMES, status) ? 5 : Math.max(2, STAGE_IDS.indexOf(record(record(view.flow).focus).stage))) : mapped ? 1 : 0;
    if (outcome === "failed" && status === "failed" || outcome === "stopped") {
      const stopped = shown.findIndex((value, at) => at >= 2 && (value === "failed" || value === "stopped"));
      if (stopped >= 2) n = stopped;
    }
    n = Math.max(0, Math.min(STAGE_IDS.length - 1, n));
    const named = record(list(model.stages)[n]).id;
    const failed = !job && (shown[0] === "failed" || shown[1] === "failed" || record(record(view.stages).discover).status === "failed");
    return {percent, stage: {n: n + 1, id: typeof named === "string" ? named : STAGE_IDS[n], of: STAGE_IDS.length}, counts,
      tone: outcome === "ok" ? "ok" : outcome === "gaps" ? "warn" : outcome || failed ? "bad" : "run", job: id, parts};
  }

  const api = {STAGE_IDS, WEIGHTS, DISCOVER_STEPS, SCENES, STATES, OUTCOMES, index, nodeAssignment, nodeRound, combine, checkState, written, implemented: (view, graph) => implemented(record(view), indexOf(graph)),
    states, liveLook, scene, progress};
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.NanolizeRunProgress = api;
})(typeof globalThis !== "undefined" ? globalThis : this);
