// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Deterministic planning on the backend's frozen inventory; no source execution. */
(function (root) {
  "use strict";
  function compare(a, b) {
    const aa = Array.from(a), bb = Array.from(b);
    for (let i = 0; i < Math.min(aa.length, bb.length); i++) {
      const delta = aa[i].codePointAt(0) - bb[i].codePointAt(0);
      if (delta) return delta;
    }
    return aa.length - bb.length;
  }
  const ordered = values => Array.from(values).sort(compare);

  // Token counts are frozen by Python. The browser never tokenizes code.
  const usesTokens = plan => plan.size_measurement?.metric === "tokens";
  const budgetValue = (plan, value) => usesTokens(plan) ? value.total_tokens : value.source_lines;
  const fileCost = (plan, path) => usesTokens(plan)
    ? (plan.size_measurement.inventory[path]?.tokens || 0) : plan.inventory[path].lines;
  const sizeUnit = plan => usesTokens(plan) ? "tokens" : "lines";

  function graph(plan) {
    const nodes = new Map(plan.capabilities.map(node => [node.id, node]));
    return {
      nodes,
      keepClosure(seeds) {
        const found = new Set(), pending = Array.from(seeds);
        while (pending.length) {
          const id = pending.pop(), node = nodes.get(id);
          if (!node) throw new Error("Unknown capability: " + id);
          if (found.has(id)) continue;
          found.add(id);
          if (node.parent !== null && node.parent !== undefined) pending.push(node.parent);
          pending.push(...(node.depends_on || []));
        }
        return found;
      },
      removeClosure(seeds, within = new Set(nodes.keys())) {
        const removed = new Set(seeds);
        let changed = true;
        while (changed) {
          changed = false;
          for (const node of nodes.values()) {
            if (!within.has(node.id) || removed.has(node.id)) continue;
            if (removed.has(node.parent) || (node.depends_on || []).some(id => removed.has(id))) {
              removed.add(node.id);
              changed = true;
            }
          }
        }
        return new Set(Array.from(removed).filter(id => within.has(id)));
      }
    };
  }

  function scopePreset(plan, preset) {
    if (!["core", "all"].includes(preset)) throw new Error("Scope preset must be core or all");
    const core = graph(plan).keepClosure(plan.capabilities.filter(node => node.required).map(node => node.id));
    return {locked: [], excluded: preset === "all" ? [] : ordered(plan.capabilities.map(node => node.id).filter(id => !core.has(id)))};
  }

  function classifyChecks(checks, kept) {
    const selected = new Set(kept), groups = {retained: [], retired: [], needs_adaptation: []};
    for (const check of checks || []) {
      // A count check (a count file of a job with performance acceptance on) is no behavior check: it is in
      // none of these groups and covers no capability, as in the backend's plan (capabilities.py).
      if (check.count === true) continue;
      const ids = check.capabilities || [];
      const count = ids.filter(id => selected.has(id)).length;
      // A check of tests a conversion recovered is retired, not mixed, where the selection leaves out a
      // capability it declares, as in the backend's plan (capabilities.py).
      const group = count === ids.length ? "retained"
        : count === 0 || check.recovered === true ? "retired" : "needs_adaptation";
      groups[group].push(check);
    }
    return groups;
  }

  function requireCurrentPolicy(mode, scopePolicy) {
    if (mode !== "rewrite" || scopePolicy !== "explicit") {
      throw new Error("Mode must be rewrite with an explicit scope; legacy prune and all-capability plans must be replanned");
    }
  }

  function buildStages(plan, locked = [], excluded = [], mode = plan.mode, scopePolicy = plan.scope_policy) {
    requireCurrentPolicy(mode, scopePolicy);
    const relationships = graph(plan), {nodes} = relationships;
    for (const id of [...locked, ...excluded]) {
      if (!nodes.has(id)) throw new Error("Unknown capability: " + id);
    }
    const protectedNodes = relationships.keepClosure([
      ...Array.from(nodes.values()).filter(node => node.required).map(node => node.id), ...locked
    ]);
    const removed = relationships.removeClosure(excluded);
    const conflicts = ordered(Array.from(removed).filter(id => protectedNodes.has(id)));
    if (conflicts.length) {
      throw new Error("Exclusion conflicts with core or pinned capabilities: " + conflicts.join(", "));
    }
    const kept = new Set(Array.from(nodes.keys()).filter(id => !removed.has(id)));
    const retainedFiles = new Set(plan.protected_files || []);
    for (const id of kept) for (const path of nodes.get(id).files || []) retainedFiles.add(path);
    const sourceLines = Array.from(retainedFiles).reduce((n, path) => n + plan.inventory[path].lines, 0);
    const tokenCounts = usesTokens(plan) ? {
      source_tokens: Array.from(retainedFiles).reduce((n, path) => n + fileCost(plan, path), 0),
      configuration_tokens: plan.size_measurement.configuration_tokens
    } : null;
    if (tokenCounts) tokenCounts.total_tokens = tokenCounts.source_tokens + tokenCounts.configuration_tokens;
    const stage = {
      ...(tokenCounts || {}),
      ...(tokenCounts ? {source_retained_percent: plan.baseline.source_lines ? sourceLines * 100 / plan.baseline.source_lines : 100} : {}),
      kept: ordered(kept), removed: ordered(Array.from(nodes.keys()).filter(id => !kept.has(id))),
      retained_files: ordered(retainedFiles), source_lines: sourceLines, source_files: retainedFiles.size,
      retained_percent: tokenCounts ? (plan.baseline.total_tokens ? tokenCounts.total_tokens * 100 / plan.baseline.total_tokens : 100)
        : plan.baseline.source_lines ? sourceLines * 100 / plan.baseline.source_lines : 100,
      removed_now: ordered(removed),
      reason: "Selected capabilities are fixed; the source target applies only to their new implementation"
    };
    return {steps: [stage], protected: ordered(protectedNodes)};
  }

  function planCapabilities(plan, options = {}) {
    const mode = options.mode === undefined ? plan.mode : options.mode;
    const scopePolicy = options.scopePolicy === undefined ? plan.scope_policy : options.scopePolicy;
    requireCurrentPolicy(mode, scopePolicy);
    const retainPercent = options.retainPercent === undefined ? plan.retain_percent : options.retainPercent;
    if (typeof retainPercent !== "number" || !Number.isFinite(retainPercent) || retainPercent < 0 || retainPercent > 100) {
      throw new Error("Retention must be between 0 and 100 percent");
    }
    if (retainPercent === 0) throw new Error("Rewrite source target must be greater than 0 percent");
    const locked = ordered(new Set(options.locked === undefined ? plan.locked || [] : options.locked));
    const excluded = ordered(new Set(options.excluded === undefined ? plan.excluded || [] : options.excluded));
    const stages = buildStages(plan, locked, excluded, mode, scopePolicy);
    const [stage] = stages.steps, selection = {...stage, step: 0};
    const checks = classifyChecks(plan.manifest.checks || [], selection.kept);
    // A pinned check is no check of its capabilities' own, as in the backend's plan (capabilities.py).
    const covered = new Set(checks.retained.filter(check => check.pinned !== true)
      .flatMap(check => check.capabilities || []));
    return {
      status: "rewrite_planned", mode, retain_percent: retainPercent, locked, excluded, scope_policy: "explicit",
      source_budget: {kind: "rewrite_target", target_percent: retainPercent,
        ...(plan.source_budget?.policy === "advisory" ? {policy: "advisory"} : {}),
        target_lines: plan.baseline.source_lines * retainPercent / 100, actual_lines: null,
        ...(usesTokens(plan) ? {metric: "tokens", tokenizer: plan.baseline.tokenizer, baseline_tokens: plan.baseline.total_tokens,
          target_tokens: Math.floor(plan.baseline.total_tokens * retainPercent / 100), estimate_only: true} : {})},
      steps: stages.steps, selection, protected: stages.protected,
      minimum: {...(usesTokens(plan) ? {source_tokens: stage.source_tokens, configuration_tokens: stage.configuration_tokens,
        total_tokens: stage.total_tokens, source_retained_percent: stage.source_retained_percent} : {}),
        source_lines: stage.source_lines, retained_percent: stage.retained_percent, kept: stage.kept},
      checks,
      unverified_capabilities: selection.kept.filter(id => {
        const node = plan.capabilities.find(item => item.id === id);
        // An internal capability of a graph-contract manifest is verified through the external contract.
        return (node.files || []).length > 0 && !covered.has(id) && node.surface !== "internal";
      })
    };
  }

  // The plan's original check groups that did not stay in acceptance as written and belong to one of
  // `ids` (a group that names no module belongs to every scope): how many, their distinct test functions,
  // and what the conversion decided for each (the plan's original_tests: criterion, migrate, set_aside,
  // left_public, left_coupled). `open` are those nothing verifies unless the job's test design rewrites
  // them. A plan written before the conversion decided by test function has counts only (`decided` false).
  function leftOutView(plan) {
    // A published plan carries the view (original_checks.review). A private plan, which a local page
    // holds, has the manifest's record itself: the same view is read from it, by the same rule.
    if (plan.original_checks) return {checks: plan.original_checks, kinds: plan.original_tests || [],
      runs: plan.original_runs || null, runners: plan.original_runners || []};
    const numbers = new Map(), kinds = [], checks = [], runs = [], runners = [], places = new Map();
    const manifest = plan.manifest || {}, written = name => name.split("/").pop().startsWith("test_nanolize_recovered_");
    for (const [index, entry] of (manifest.original_checks || []).entries()) {
      const functions = [];
      for (const item of entry.tests || []) {
        if (!numbers.has(item.id)) {
          const went = item.disposition;
          numbers.set(item.id, kinds.length);
          kinds.push(went === "kept" || went === "recovered" ? "criterion" : went === "migrate" ? "migrate"
            : went === "internal" || went === "not_behavior" || went === "deselected" ? "set_aside" : item.coupled ? "left_coupled" : "left_public");
          // The check that runs a criterion: its capabilities, and whether it is a check of recovered tests.
          const runner = kinds[kinds.length - 1] === "criterion" ? (manifest.checks || []).find(check => check.name === item.check) : null;
          if (runner && !places.has(runner.name)) {
            const nodes = (runner.test_nodes || []).filter(node => typeof node === "string");
            places.set(runner.name, runners.length);
            runners.push({capabilities: runner.capabilities || [], recovered: runner.recovered === true
              || (runner.role === "contract" && nodes.length > 0 && nodes.every(node => written(node.split("::")[0])))});
          }
          runs.push(runner ? places.get(runner.name) : null);
        }
        functions.push(numbers.get(item.id));
      }
      checks.push({check: "original-check-" + (index + 1), capabilities: (entry.check || {}).capabilities || [],
        left_out: entry.left_out, tests: functions.length, functions});
    }
    return {checks, kinds, runs, runners};
  }
  // `kept` is the selection the page shows (default: `ids`). A criterion whose check declares a capability
  // outside it is no criterion there: `outside` when the check leaves with it (a check of recovered tests, or
  // one wholly outside), `adapt` when the check needs adaptation, which leaves the test unverified.
  function leftOut(plan, ids, kept) {
    const wanted = new Set(ids), selected = new Set(kept || ids), seen = new Set(), {checks, kinds, runs, runners} = leftOutView(plan);
    const found = {groups: 0, tests: 0, criterion: 0, outside: 0, adapt: 0, migrate: 0, set_aside: 0, left_public: 0, left_coupled: 0,
      open: 0, decided: true, scoped: Boolean(runs), capabilities: []};
    for (const item of checks) {
      if (item.capabilities.length && !item.capabilities.some(id => wanted.has(id))) continue;
      found.groups += 1;
      for (const id of item.capabilities) if (!found.capabilities.includes(id)) found.capabilities.push(id);
      if (!Array.isArray(item.functions)) { found.decided = false; found.tests += item.tests || 0; continue; }
      for (const number of item.functions) {
        if (seen.has(number)) continue;
        seen.add(number);
        found.tests += 1;
        let kind = kinds[number];
        const runner = kind === "criterion" && runs && runs[number] != null ? runners[runs[number]] : null;
        if (runner && runner.capabilities.length) {
          const inside = runner.capabilities.filter(id => selected.has(id)).length;
          if (inside < runner.capabilities.length) kind = inside === 0 || runner.recovered ? "outside" : "adapt";
        }
        if (kind in found) found[kind] += 1;
      }
    }
    found.open = found.migrate + found.left_public + found.left_coupled + found.adapt;
    return found;
  }
  // What a review says of them, and whether a job will deliver with gaps because of them.
  function leftOutText(left) {
    const plural = (count, one, many) => count + " " + (count === 1 ? one : many);
    let text = plural(left.groups, "original check group", "original check groups")
      + " did not stay in acceptance as written when the manifest was converted: "
      + plural(left.tests, "test function", "test functions") + " as written.";
    if (!left.decided) return text + " Regenerate the review to see what became of each.";
    if (left.criterion) text += " Acceptance criteria again" + (left.scoped ? "" : " in the whole conversion")
      + " (the file stays a check, or the test was recovered into a new test file): " + left.criterion + ".";
    if (left.outside) text += " Outside the selected scope with the check that runs them: " + left.outside + ".";
    if (left.adapt) text += " Run by a check that reaches outside the selected scope and needs adaptation, unverified until it has: "
      + left.adapt + ".";
    if (left.migrate) text += " For the job's test design to rewrite through the public interface, unverified until it has: "
      + left.migrate + ".";
    if (left.set_aside) text += " Set aside (private structure alone, or no statement): " + left.set_aside + ".";
    const whole = left.left_public + left.left_coupled;
    if (whole) text += " Left acceptance with their check, judged by nothing in a job: " + whole + ", " + left.left_public
      + " of them using only the public interface.";
    return text + (left.open === 1 ? " A job whose checks all pass is delivered with gaps while this one remains unverified."
      : left.open ? " A job whose checks all pass is delivered with gaps while any of these " + left.open
        + " remain unverified, and reports how many." : " None of them stays unverified, so they add no gap to a job.");
  }

  /* ------------------------------ kept as the original's, and not in this edition ------------------------------
     Why a capability is kept as the original's or left out of an edition (the manifest's carried_capabilities
     and dropped_capabilities: capabilities.py holds the table of the reasons, REASONS), by the group a page
     shows it in. The table's group "chosen" is two rows here, what the owner listed apart from what the rule
     found; a capability that would be left out and that kept code imports has a row of its own. Files have
     reasons that no capability has: "data" is the pure data tables a conversion carries without being asked
     (its report's data_table), "files" a carried file that belongs to no capability declared as carried (a
     report's file_choice: a table, a resource, a path its owner named). "unstated" is a kept file that no
     record gives a reason for. The run page holds the same tables (run-dashboard.js), and a test holds the
     two equal. */
  const KEEP_GROUPS = {owner_choice: "chosen", kept_by_rule: "rule", data_table: "data", file_choice: "files", not_importable: "environment",
    original_check_failed: "environment", no_case_on_original: "environment", needs_gpu: "hardware", all_cases_skipped: "hardware",
    skipped_for_missing_package: "environment", cause_not_readable: "environment", gpu_not_in_time: "environment",
    check_stopped: "environment",
    gpus_beyond_node: "hardware", compiled_code: "no_valid_test", no_valid_test: "no_valid_test", needed_by_kept: "needed_by_kept",
    needed_by_scope: "scope"};
  const KEEP_LABELS = {chosen: "you listed", rule: "device kernel code", data: "data tables", files: "single files", environment: "the test environment",
    hardware: "no such hardware on this machine", no_valid_test: "no valid test", needed_by_kept: "kept code needs it",
    scope: "the selected scope needs it", unstated: "no reason recorded"};
  const KEEP_REASONS = {owner_choice: "named in carry=, or kept on the review page", kept_by_rule: "device kernel code that carry=auto found",
    data_table: "pure data, carried without being asked", file_choice: "listed by its path: a data table, a resource, or a path you named",
    not_importable: "a module of it does not import here", original_check_failed: "its check fails on the original",
    no_case_on_original: "its check ran no case on the original", needs_gpu: "it needs a GPU that cannot be had",
    all_cases_skipped: "every test case of it is skipped on this machine",
    skipped_for_missing_package: "its test cases are all skipped: a package is not installed",
    cause_not_readable: "its test cases are all skipped and the cause cannot be read",
    gpu_not_in_time: "its GPU batch did not start in time (the queue was busy)",
    check_stopped: "its check was stopped by another process on both of its starts",
    gpus_beyond_node: "its checks ask for more GPUs than this machine or any node has",
    compiled_code: "compiled code that no knockout reaches", no_valid_test: "no valid test when the freeze ended",
    needed_by_kept: "kept code imports it", needed_by_scope: "code or a check of the selected scope needs it"};
  // What kind of code a candidate to keep is (the conversion's carry_candidates).
  const CARRY_KINDS = {device_kernel: "device kernel code", compiled: "compiled code without device source",
    processor_kernel: "kernel code for the processor", hinted: "under a decorator of a library that may compile kernels", data_table: "a data table"};
  const reasonWords = reason => Object.hasOwn(KEEP_REASONS, reason) ? KEEP_REASONS[reason]
    : typeof reason === "string" && /^[a-z][a-z0-9_]{0,63}$/.test(reason) ? reason.replaceAll("_", " ") : "";

  /* What a plan keeps as the original's, what else it could keep, and what its edition will not include: what
     the review page says of them before anything is submitted. ``kept``: the selection the page shows (a kept
     file goes with a selection when a capability it keeps owns the file, or none does; and a capability the
     selection keeps is in the edition, whatever a list says). ``extra``: the page's payload beside the plan,
     where a review's data may carry the same fields. ``selection``: the selection's own sizes (total_tokens,
     source_tokens, configuration_tokens), and ``retainPercent`` the source target, for what the kept files
     mean for the whole repository. Every field may be absent, and one that has not its form is read as absent:

       plan.carried_files                       the plan's count of the carried files (``files``, ``tokens``) and,
                                                where a review says how much is carried (capabilities.carried_overview):
                                                ``by_file`` {path: tokens}, ``reasons`` {capability: reason}, and
                                                ``selected``, the answer for the selection the page opens with
                                                (share_of_source, repository_floor_percent,
                                                repository_percent_at_target, by_reason, capabilities)
       plan.carried | extra.carried             the same as a conversion's report or a review's receipt says it:
                                                ``files`` (a list of {path, tokens, reason | data_percent}, or their
                                                number), ``tokens``, ``share_of_source``, ``by_reason``, ``capabilities``
       plan.manifest.carried_capabilities | plan.carried_capabilities    [{capability, reason, note}]
       plan.manifest.carry, plan.size_measurement.excluded_files         the carried files, by path
       plan.inventory                           the production source files (a share of the source is of them)
       plan.carry_candidates | extra.carry_candidates                    [{paths, files, tokens, kind, by_rule, capabilities, hint}]
       plan.dropped_capabilities | extra.dropped | plan.manifest.dropped_capabilities
                                                [{capability, reason, group, files, tokens, note}]

     Returns ``rows`` (a group of kept files each: group, files, tokens, share of the source in percent, the
     capabilities declared for it, why), ``total`` (all of them), ``floor`` (the percent of what the selection
     holds of the original, kept files included, that the kept files are: they stay whatever is rewritten, so
     the repository shrinks to that at most) and ``atTarget`` (the percent it comes to when the rewritten part
     meets the source target), ``candidates`` (each with the text to type, and the capabilities of it that are
     not in this edition), ``dropped`` (the capabilities left out because nothing here can verify them) and
     ``capabilities`` (id -> what a card says of it: how many of its files are kept and why, or why it is
     left out). The numbers are counted as the review's receipt counts them (capabilities.carried_report), so
     that for the selection a page opens with both say the same. null for a plan with none of these. */
  function keptView(plan, kept, extra = {}, selection = plan.selection, retainPercent = plan.retain_percent) {
    const dict = value => value && typeof value === "object" && !Array.isArray(value) ? value : {};
    const records = value => (Array.isArray(value) ? value : []).filter(entry => entry && typeof entry === "object" && !Array.isArray(entry));
    const strings = value => (Array.isArray(value) ? value : []).filter(text => typeof text === "string" && text);
    const amount = value => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;
    const figure = value => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
    const percent = (part, whole) => whole > 0 ? Math.round(1000 * part / whole) / 10 : null;
    const selected = new Set(kept || []), manifest = dict(plan.manifest), nodes = plan.capabilities || [];
    const baseline = dict(plan.baseline), measured = usesTokens(plan), counted = dict(plan.carried_files), opening = dict(counted.selected);
    const said = Object.keys(dict(plan.carried)).length ? dict(plan.carried) : dict(extra.carried);
    // Whether the selection is the one the plan was made for: the record's own figures are of that one.
    const first = new Set(dict(plan.selection).kept || []), same = first.size === selected.size && [...first].every(id => selected.has(id));
    const owners = new Map();
    for (const node of nodes) for (const path of node.files || []) owners.set(path, [...(owners.get(path) || []), node.id]);
    // The carried files by path, each with its tokens and its reason where a record says them.
    const files = new Map();
    for (const [path, entry] of Object.entries(dict(dict(plan.size_measurement).excluded_files))) if (dict(entry).category === "carried") files.set(path, {tokens: null, reason: null});
    for (const path of strings(manifest.carry)) if (!files.has(path)) files.set(path, {tokens: null, reason: null});
    for (const entry of records(said.files)) if (typeof entry.path === "string" && entry.path)
      files.set(entry.path, {tokens: amount(entry.tokens), reason: typeof entry.reason === "string" ? entry.reason : "data_percent" in entry ? "data_table" : null});
    for (const [path, tokens] of Object.entries(dict(counted.by_file))) if (amount(tokens) != null) files.set(path, {reason: null, ...files.get(path), tokens});
    // Why each declared capability is carried: the manifest's own entries (with the owner's notes, on the owner's
    // page), else a review's.
    const declared = new Map();
    for (const entry of [...records(manifest.carried_capabilities), ...records(plan.carried_capabilities), ...records(said.capabilities), ...records(opening.capabilities),
      ...Object.entries(dict(counted.reasons)).map(([capability, reason]) => ({capability, reason}))])
      if (typeof entry.capability === "string" && !declared.has(entry.capability)) declared.set(entry.capability, entry);
    // A file's reason is its declared capability's; one that belongs to no declared capability is listed by its
    // path (file_choice), where the page was told which capabilities are declared at all.
    const told = Array.isArray(manifest.carried_capabilities) || "reasons" in counted || Array.isArray(said.files);
    for (const [path, file] of files) {
      const owner = (owners.get(path) || []).map(id => declared.get(id)).find(Boolean);
      if (owner) file.reason = owner.reason; else if (!file.reason && told) file.reason = "file_choice";
    }
    const groupOf = reason => Object.hasOwn(KEEP_GROUPS, reason) ? KEEP_GROUPS[reason] : "unstated";
    const stays = path => !(owners.get(path) || []).length || owners.get(path).some(id => selected.has(id));
    // A share of the source is of the original's production source: what the measurement counts as source, and
    // the source files it left out as carried, whatever is selected.
    const production = path => Object.hasOwn(dict(plan.inventory), path);
    const everyToken = files.size > 0 && [...files.values()].every(file => file.tokens != null);
    const source = measured && everyToken && amount(baseline.source_tokens) != null
      ? baseline.source_tokens + [...files].reduce((sum, [path, file]) => sum + (production(path) ? file.tokens : 0), 0) : null;
    const blank = group => ({group, files: 0, tokens: 0, source: 0, reasons: new Set(), notes: new Set(), ids: new Set()});
    const groups = new Map();
    for (const [path, file] of files) {
      if (!stays(path)) continue;
      const group = groupOf(file.reason), row = groups.get(group) || blank(group);
      row.files += 1;
      row.tokens = row.tokens == null || file.tokens == null ? null : row.tokens + file.tokens;
      if (file.tokens != null && production(path)) row.source += file.tokens;
      if (file.reason) row.reasons.add(file.reason);
      for (const id of owners.get(path) || []) if (declared.has(id) && selected.has(id) && groupOf(declared.get(id).reason) === group) {
        row.ids.add(id);
        if (typeof declared.get(id).note === "string" && declared.get(id).note) row.notes.add(declared.get(id).note);
      }
      groups.set(group, row);
    }
    // Without the files themselves (a record that only counts them): its own count by reason, as it is.
    const byReason = Object.keys(dict(opening.by_reason)).length ? dict(opening.by_reason) : dict(said.by_reason);
    if (!files.size) for (const [reason, entry] of Object.entries(byReason)) {
      const group = groupOf(reason), row = groups.get(group) || blank(group);
      if (group === "unstated" || amount(dict(entry).files) == null) continue;
      row.files += entry.files;
      row.tokens = row.tokens == null || amount(entry.tokens) == null ? null : row.tokens + entry.tokens;
      row.source = null;
      row.reasons.add(reason);
      groups.set(group, row);
    }
    const listed = [...groups.values()];
    // The record's own totals stand for the selection it was made for, where the page cannot count the files.
    const recorded = {files: amount(opening.files) ?? (Array.isArray(said.files) ? null : amount(said.files)) ?? amount(counted.files),
      tokens: amount(opening.tokens) ?? amount(said.tokens) ?? amount(counted.tokens), share: figure(opening.share_of_source) ?? figure(said.share_of_source)};
    // (Not for another selection of files the page knows by path: which of their tokens went, it cannot tell.)
    const stands = same || !files.size;
    const all = {files: listed.reduce((sum, row) => sum + row.files, 0) || (stands ? recorded.files : 0) || 0,
      tokens: listed.length && listed.every(row => row.tokens != null) ? listed.reduce((sum, row) => sum + row.tokens, 0) : stands ? recorded.tokens : null};
    // One group whose files have no tokens on record (a plan that publishes the carried files and counts their
    // tokens in one number): the plan's count is that group's.
    if (stands && listed.length === 1 && listed[0].tokens == null && listed[0].files === (recorded.files ?? listed[0].files)) listed[0].tokens = recorded.tokens;
    const rows = Object.keys(KEEP_LABELS).filter(group => groups.has(group)).map(group => {
      const row = groups.get(group);
      return {group, label: KEEP_LABELS[group], files: row.files, tokens: row.tokens, share: source && row.source != null ? percent(row.source, source) : null,
        capabilities: ordered(row.ids), why: [...[...row.reasons].map(reasonWords).filter(Boolean), ...[...row.notes].slice(0, 3)].join("; ")};
    });
    const share = !all.files ? null : source ? percent(listed.reduce((sum, row) => sum + row.source, 0), source) : stands ? recorded.share : null;
    // What the kept files mean for the whole repository, of what the selection holds of the original with them.
    const sizes = dict(selection), within = measured ? amount(sizes.total_tokens) : null, percentTarget = figure(retainPercent);
    const aim = within != null && amount(sizes.source_tokens) != null && amount(sizes.configuration_tokens) != null && percentTarget != null
      ? Math.min(sizes.configuration_tokens + sizes.source_tokens * percentTarget / 100, within) : null;
    const counts = all.files && all.tokens != null && within != null;
    const floor = !all.files ? null : counts ? percent(all.tokens, within + all.tokens) : same ? figure(opening.repository_floor_percent) : null;
    const atTarget = !all.files ? null : counts && aim != null ? percent(aim + all.tokens, within + all.tokens)
      : same ? figure(opening.repository_percent_at_target) : null;
    // The capabilities that are not in this edition because nothing here can verify them: not those the selection keeps.
    const dropped = [...records(plan.dropped_capabilities), ...records(extra.dropped), ...records(manifest.dropped_capabilities)]
      .filter((entry, index, list) => typeof entry.capability === "string" && entry.capability && !selected.has(entry.capability)
        && list.findIndex(other => other.capability === entry.capability) === index)
      .map(entry => {
        // Its files and their tokens in the original, as the entry says them, else as the plan counts its files.
        const own = [...new Set((nodes.find(node => node.id === entry.capability) || {}).files || [])];
        const tokens = own.map(path => amount(dict(dict(dict(plan.size_measurement).inventory)[path]).tokens));
        return {id: entry.capability, group: groupOf(entry.reason) === "unstated" && Object.hasOwn(KEEP_LABELS, entry.group) ? entry.group : groupOf(entry.reason),
          why: reasonWords(entry.reason), files: amount(entry.files) ?? (own.length || null),
          tokens: amount(entry.tokens) ?? (measured && own.length && tokens.every(value => value != null) ? tokens.reduce((sum, value) => sum + value, 0) : null),
          note: typeof entry.note === "string" ? entry.note : ""};
      });
    const gone = new Set(dropped.map(entry => entry.id));
    // The listed capabilities the selection keeps (its reader ticked them, or a capability that stays needs them):
    // in this edition, and said so that nobody takes the list for what the selection leaves out.
    const stillSelected = [...new Set([...records(plan.dropped_capabilities), ...records(extra.dropped), ...records(manifest.dropped_capabilities)]
      .map(entry => entry.capability).filter(id => typeof id === "string" && id && selected.has(id)))];
    // The kept files of capabilities the selection leaves out: no candidate holds them.
    const away = [...files].filter(([path]) => !stays(path));
    const leftOut = away.length ? {files: away.length, tokens: away.every(([, file]) => file.tokens != null) ? away.reduce((sum, [, file]) => sum + file.tokens, 0) : null} : null;
    const found = Array.isArray(plan.carry_candidates) ? records(plan.carry_candidates) : records(extra.carry_candidates);
    const candidates = found.filter(entry => strings(entry.paths).length).map(entry => ({paths: strings(entry.paths), files: amount(entry.files), tokens: amount(entry.tokens),
      kind: Object.hasOwn(CARRY_KINDS, entry.kind) ? CARRY_KINDS[entry.kind] : reasonWords(entry.kind), byRule: entry.by_rule === true,
      hint: typeof entry.hint === "string" ? entry.hint : "", capabilities: strings(entry.capabilities), pathsLeftOut: amount(entry.paths_left_out) || 0,
      // Marked where a capability of it is not in this edition under the settings as they are.
      dropped: strings(entry.capabilities).filter(id => gone.has(id)),
      // What to type to keep it: its paths are what goes after carry=, and what the rule finds needs only its name.
      type: entry.by_rule === true ? "carry=auto" : "carry=" + strings(entry.paths).join(",")}));
    if (!all.files && !candidates.length && !dropped.length && !stillSelected.length && !leftOut) return null;
    const capabilities = new Map();
    for (const node of nodes) {
      const own = [...new Set(node.files || [])], carried = own.filter(path => files.has(path)), entry = declared.get(node.id);
      if (carried.length) capabilities.set(node.id, {kept: carried.length, files: own.length, group: groupOf(entry ? entry.reason : files.get(carried[0]).reason),
        why: reasonWords(entry ? entry.reason : files.get(carried[0]).reason), note: entry && typeof entry.note === "string" ? entry.note : ""});
    }
    for (const entry of dropped) capabilities.set(entry.id, {...(capabilities.get(entry.id) || {}), dropped: entry});
    return {rows, total: {...all, share}, floor, atTarget, target: percentTarget, candidates, dropped, capabilities, stillSelected, leftOut};
  }

  /* ------------------------------ kept as the original's by the owner's choice on this page ------------------------------
     A selection may name capabilities its owner keeps as the original's code (its ``carried``): the review then
     takes the submission with the review made again on the manifest that carries those capabilities' files
     (capabilities.owner_keeps), as a run started with their paths after carry= would be.

     ``canKeep(plan)``: which capabilities a page may offer for that, id -> true: one that maps a file an author
     would still write (not every file of it is carried already). A group that maps none is offered through
     the capabilities under it, which is the page's to do.

     ``keeping(plan, names)``: the plan as that review would hold it, as far as a page can tell without planning
     again: every file of the named capabilities under the manifest's carry with the reason of an owner's
     choice, the named capabilities with no file left to write declared (carried_capabilities), each of those
     files out of the measurement (its tokens and lines count on neither side of the ratio, as a carried file's
     never do) and listed with its tokens where the plan counts carried files (carried_files.by_file), so that
     planCapabilities and keptView of the result say what the job will say. The plan itself where the names add
     nothing. What the service plans when the selection is submitted is the word that counts: a page shows this
     so that its reader sees what a tick does before pressing Submit. */
  function canKeep(plan) {
    const carry = new Set((plan.manifest || {}).carry || []), found = new Map();
    for (const node of plan.capabilities || []) {
      const left = (node.files || []).filter(path => !carry.has(path) && (plan.inventory?.[path]?.lines ?? 1) !== 0);
      if (left.length) found.set(node.id, true);
    }
    return found;
  }
  function keeping(plan, names) {
    const wanted = new Set(names || []), manifest = plan.manifest || {}, carry = new Set(manifest.carry || []);
    const added = [];
    for (const node of plan.capabilities || []) if (wanted.has(node.id))
      for (const path of node.files || []) if (!carry.has(path) && !added.includes(path)) added.push(path);
    if (!added.length) return plan;
    const all = new Set([...carry, ...added]), declared = new Set((manifest.carried_capabilities || []).map(entry => entry.capability));
    const left = node => (node.files || []).filter(path => !all.has(path) && (plan.inventory?.[path]?.lines ?? 1) !== 0);
    const whole = (plan.capabilities || []).filter(node => wanted.has(node.id) && !declared.has(node.id) && (node.files || []).length && !left(node).length);
    const measured = plan.size_measurement || {}, counted = measured.inventory || {};
    const tokens = path => (counted[path] && counted[path].tokens) || 0, lines = path => (plan.inventory?.[path]?.lines) || 0;
    const gone = added.reduce((sum, path) => sum + tokens(path), 0), goneLines = added.reduce((sum, path) => sum + lines(path), 0);
    const baseline = plan.baseline || {};
    const dropped = list => (Array.isArray(list) ? list : []).filter(entry => {
      const node = (plan.capabilities || []).find(item => item.id === (entry || {}).capability);
      return !(node && (node.files || []).some(path => all.has(path)));
    });
    return {...plan,
      manifest: {...manifest, carry: ordered(all), carry_reasons: {...(manifest.carry_reasons || {}), ...Object.fromEntries(added.map(path => [path, "owner_choice"]))},
        carried_capabilities: [...(manifest.carried_capabilities || []), ...whole.map(node => ({capability: node.id, reason: "owner_choice"}))],
        ...(manifest.dropped_capabilities ? {dropped_capabilities: dropped(manifest.dropped_capabilities)} : {})},
      ...(plan.dropped_capabilities ? {dropped_capabilities: dropped(plan.dropped_capabilities)} : {}),
      inventory: {...(plan.inventory || {}), ...Object.fromEntries(added.filter(path => plan.inventory?.[path]).map(path => [path, {...plan.inventory[path], lines: 0}]))},
      size_measurement: {...measured, inventory: Object.fromEntries(Object.entries(counted).filter(([path]) => !added.includes(path))),
        excluded_files: {...(measured.excluded_files || {}), ...Object.fromEntries(added.map(path => [path, {category: "carried"}]))}},
      baseline: {...baseline,
        ...(typeof baseline.total_tokens === "number" ? {total_tokens: Math.max(0, baseline.total_tokens - gone)} : {}),
        ...(typeof baseline.source_tokens === "number" ? {source_tokens: Math.max(0, baseline.source_tokens - gone)} : {}),
        ...(typeof baseline.source_lines === "number" ? {source_lines: Math.max(0, baseline.source_lines - goneLines)} : {})},
      carried_files: {...(plan.carried_files || {}), selected: undefined,
        by_file: {...((plan.carried_files || {}).by_file || {}), ...Object.fromEntries(added.map(path => [path, tokens(path)]))},
        reasons: {...((plan.carried_files || {}).reasons || {}), ...Object.fromEntries(whole.map(node => [node.id, "owner_choice"]))}},
      owner_keeps: ordered(wanted)};
  }

  const api = {scopePreset, usesTokens, budgetValue, fileCost, sizeUnit, compare, graph, classifyChecks, buildStages, planCapabilities,
    leftOut, leftOutText, keptView, canKeep, keeping, KEEP_GROUPS, KEEP_LABELS, KEEP_REASONS, CARRY_KINDS};
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.NanolizePlanner = api;
})(typeof globalThis !== "undefined" ? globalThis : this);
