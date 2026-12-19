// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  root.NanolizeUnderstandingGraph = api;
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";
  const compare = (a, b) => a < b ? -1 : a > b ? 1 : 0;
  // Where a relationship comes from. "extracted" is a reference the structure index resolved through an
  // import or a file path, the one evidence a bound manifest holds; the others are named for a page that
  // is given them all the same.
  const evidenceLabels = {extracted: "Structure index", inferred: "Inferred", ambiguous: "Ambiguous",
    structural: "Structural grouping", owner: "Manifest", manifest: "Manifest", candidate: "Candidate association"};
  // The kinds of reference the index counts between two capabilities, in the order a page lists them.
  const EDGE_KINDS = ["imports", "calls", "instantiates", "references", "extends", "decorates"];
  const kindNouns = {imports: ["import", "imports"], calls: ["call", "calls"],
    instantiates: ["instantiation", "instantiations"], references: ["reference", "references"],
    extends: ["inheritance", "inheritances"], decorates: ["decorator use", "decorator uses"]};
  const whole = value => Number.isSafeInteger(value) && value > 0 ? value : 0;
  const number = value => Number(value).toLocaleString("en-US");

  // Whether a plan carries structure information, which is what turns the relationship view on:
  // "none" (no block), "current" (a block this page draws) or "earlier" (a block of schema_version 1 or
  // of the provider "graphify", written by an earlier version of nanolize from another tool's graph:
  // the page says so and draws nothing of it). No provider's name turns the view on: a page that asked
  // for one name lost the graph view, the summary and the submit gate without a word when the name
  // changed elsewhere.
  function blockState(understanding) {
    if (!understanding || typeof understanding !== "object" || Array.isArray(understanding)) return "none";
    return typeof understanding.schema_version !== "boolean" &&
      (understanding.schema_version === 1 || understanding.provider === "graphify") ? "earlier" : "current";
  }

  function evidenceSummary(edge) {
    return [...new Set(edge.evidenceTags || [edge.evidence])]
      .filter(value => Object.hasOwn(evidenceLabels, value)).sort(compare)
      .map(value => evidenceLabels[value]).join(" · ") || "Relationship hint";
  }

  // What the index counted for a relationship: "4 imports · 2 calls", or "" for one without counts
  // (containment and declared dependencies come from the manifest and have none).
  function countSummary(edge) {
    const counts = edge?.counts && typeof edge.counts === "object" ? edge.counts : {};
    return EDGE_KINDS.filter(kind => whole(counts[kind]))
      .map(kind => number(counts[kind]) + " " + kindNouns[kind][counts[kind] === 1 ? 0 : 1]).join(" · ");
  }

  // How many of those references are written in a package's __init__.py, and how many import a whole
  // module: the two cases in which removing the target changes what an import of the source runs.
  function originSummary(edge) {
    const parts = [];
    if (whole(edge?.from_init)) parts.push(number(edge.from_init) + " written in an __init__.py");
    if (whole(edge?.modules)) parts.push(number(edge.modules) + (edge.modules === 1 ? " whole-module import" : " whole-module imports"));
    return parts.join(" · ");
  }

  // "3 of 4 files indexed · 12 symbols" for a capability, from its node's counts; "" when the block has no
  // node for it or the capability owns no file (a group). Where the index lacks a file the text says what
  // that means: such a file has no relationship drawn, which is not the same as having none.
  function indexedSummary(understanding, id) {
    const node = (Array.isArray(understanding?.nodes) ? understanding.nodes : []).find(item => item && item.capability_id === id);
    if (!node || !Number.isSafeInteger(node.files) || !Number.isSafeInteger(node.indexed_files) || node.files < 1) return "";
    return number(node.indexed_files) + " of " + number(node.files) + (node.files === 1 ? " file" : " files") + " indexed" +
      (Number.isSafeInteger(node.symbols) ? " · " + number(node.symbols) + (node.symbols === 1 ? " symbol" : " symbols") : "") +
      (node.indexed_files < node.files ? " · a file without an index entry has no relationship drawn" : "");
  }

  // The summary box of a page with a block, as text: a heading, its badges and its paragraphs.
  function blockSummary(understanding) {
    const state = blockState(understanding);
    if (state === "none") return null;
    if (state === "earlier") return {heading: "Structure index", badges: ["Written by an earlier version"], lines: [
      "This plan carries structure information written by an earlier version of nanolize. It is not shown. " +
      "To see how the capabilities relate, remove that block from the manifest, bind the manifest to a structure index and plan it again."]};
    const badges = [understanding.review_status === "owner_reviewed" ? "Bound to the reviewed manifest" : "Not reviewed"];
    const version = understanding.tool?.version;
    if (typeof version === "string" && version) badges.push((typeof understanding.provider === "string" && understanding.provider
      ? understanding.provider + " " : "Version ") + version);
    const lines = [], coverage = understanding.coverage || {};
    if (Number.isFinite(coverage.source_files) && Number.isFinite(coverage.mapped_source_files)) {
      const unmapped = coverage.unmapped_source_files || 0;
      lines.push(number(coverage.mapped_source_files) + " / " + number(coverage.source_files) + " source files mapped · " +
        number(unmapped) + (unmapped === 1 ? " unmapped source file" : " unmapped source files") + " protected" +
        (Number.isFinite(coverage.unindexed_source_files) ? " · " + number(coverage.unindexed_source_files) +
          (coverage.unindexed_source_files === 1 ? " source file" : " source files") + " without an index entry" : "") +
        ". Coverage describes mapping, not tested behavior.");
    }
    // The bind's diagnostics are counted in the page's data and not quoted here: every bind records at least
    // one (what a block is and is not), and a public page has no place to read their text.
    lines.push("Relationships are references the structure index resolved through an import or a file path, counted by kind " +
      "between the capabilities that own the two files. They guide review; only the dependencies the manifest declares constrain " +
      "selection. A file without an index entry has no relationship drawn, and no static index sees registries, configuration " +
      "or dynamic imports: an empty graph is not proof of independence.");
    return {heading: "Structure index", badges, lines};
  }

  // Why Submit is held back on a page with a block, or null. The block's status and the manifest's checks
  // decide, as they do at the service (capabilities.require_reviewed_understanding).
  function submitGate(understanding, manifest) {
    if (blockState(understanding) !== "current") return null;
    if (understanding.review_status !== "owner_reviewed") return {button: "Review needed",
      message: "The structure information of this plan is not marked as reviewed. The host agent must bind the reviewed manifest again before this run can start. You can explore the graph and export your selection now."};
    if (!(manifest?.checks || []).length) return {button: "Checks needed",
      message: "This manifest is bound to a structure index and declares no verification checks. The host agent must declare checks before this run can start. You can explore the graph and export your selection now."};
    return null;
  }

  // What a selection breaks: the kept capabilities whose code references a capability the selection leaves
  // out, by the block's relations. Nothing is decided here and nothing is selected: the planner keeps what
  // the manifest declares, and a reference the manifest does not declare can end outside the scope. The
  // page lists those, so that who unticks a capability sees at once what still points at it.
  // ``ordinary`` is how many of a pair's references are written outside a package's __init__.py: those come
  // first, because kept code that uses the target is another matter than a package that lists it.
  function brokenReferences(edges, keptIds) {
    const kept = keptIds instanceof Set ? keptIds : new Set(keptIds || []);
    return (Array.isArray(edges) ? edges : [])
      .filter(edge => edge && edge.kind === "related" && whole(edge.references) && kept.has(edge.source) && !kept.has(edge.target))
      .map(edge => {
        const fromInit = Math.min(whole(edge.from_init), edge.references);
        return {source: edge.source, target: edge.target, counts: {...edge.counts}, references: edge.references,
          from_init: fromInit, modules: Math.min(whole(edge.modules), edge.references), ordinary: edge.references - fromInit};
      })
      .sort((a, b) => b.ordinary - a.ordinary || b.references - a.references || compare(a.source, b.source) || compare(a.target, b.target));
  }

  // One row of that list in words: "1 import · 2 calls: 2 in ordinary files, 1 written in an __init__.py · 1 whole-module import".
  function brokenText(row) {
    const where = row.ordinary === row.references ? (row.references === 1 ? "in an ordinary file" : "all in ordinary files")
      : row.ordinary === 0 ? (row.references === 1 ? "written in an __init__.py" : "all written in an __init__.py")
      : number(row.ordinary) + (row.ordinary === 1 ? " in an ordinary file, " : " in ordinary files, ") + number(row.from_init) + " written in an __init__.py";
    return countSummary(row) + ": " + where +
      (row.modules ? " · " + number(row.modules) + (row.modules === 1 ? " whole-module import" : " whole-module imports") : "");
  }

  // The answer of a review's own service to its page (structure_details.local_details), asked only where it
  // can be given: a review that is served, on its owner's machine. A public link, a page opened from a file
  // and a report get nothing, and so does a page whose service refuses or fails: the examples are then not
  // offered, and nothing else of the page changes. A service that answers and has no places says why
  // ({available: false, reason}); that is passed on, so that the owner's page can say it (detailsNote).
  async function loadDetails(fetcher, location, execution) {
    if (!execution || execution.mode !== "api" || typeof fetcher !== "function" ||
        !["127.0.0.1", "localhost"].includes(location && location.hostname)) return null;
    try {
      const response = await fetcher("/api/structure", {method: "GET", credentials: "same-origin", mode: "same-origin",
        redirect: "error", headers: {Accept: "application/json"}});
      if (!response.ok) return null;
      const value = await response.json();
      if (!value || typeof value !== "object" || value.schema_version !== 1) return null;
      // The findings of the review's scope check come with either answer: a manifest that is bound to no
      // index has no places and may well have findings.
      const findings = value.scope_check && typeof value.scope_check === "object" ? {scope_check: value.scope_check} : {};
      return value.available === true ? value
        : value.available === false && Object.hasOwn(MISSING, value.reason) ? {available: false, reason: value.reason, ...findings} : null;
    } catch { return null; }
  }
  // Why a review that answered lists no place, in the owner's words; "" when it lists them or was not asked.
  const MISSING = {
    no_block: "",
    no_store: "This review found no structure index store beside its state, so the places of the references are not listed.",
    no_report: "This review found no binding report of its manifest beside the index, so the places of the references are not listed.",
    too_large: "The binding report of this manifest is too large to list the places of the references here."};
  function detailsNote(details) {
    return details && details.available === false && Object.hasOwn(MISSING, details.reason) ? MISSING[details.reason] : "";
  }

  const SEPARATOR = " -> ";
  const listed = value => Array.isArray(value) ? value.filter(site => site && typeof site.path === "string" && typeof site.to === "string") : [];

  // Where the references of one ordered pair are, as the service lists them: {total, sites}, or null when it
  // has nothing of the pair. ``total`` is how many references the pair has; the places listed may be fewer
  // (the service lists the first ones, and the binding report itself stops after a limit: detailsLeftOut).
  function pairSites(details, source, target) {
    const entry = details && details.available === true && details.sites && Object.hasOwn(details.sites, source + SEPARATOR + target)
      ? details.sites[source + SEPARATOR + target] : null;
    const sites = listed(entry && entry.sites), total = Math.max(whole(entry && entry.total), sites.length);
    return total ? {total, sites} : null;
  }
  // What stands under a list of places that is shorter than the pair's references: where the rest is, as far
  // as that can be said. The binding report holds every place unless it says that it left some out.
  function restOfPlaces(details, entry) {
    const more = entry.total - entry.sites.length;
    if (more <= 0) return "";
    return number(more) + (more === 1 ? " more is" : " more are") + " not listed here. " + (whole(details && details.left_out)
      ? "The binding report beside the index leaves out " + number(details.left_out) + " of this manifest's places itself."
      : "The binding report beside the index has " + (more === 1 ? "it." : "them."));
  }

  // The pairs with ``id`` that the index only guessed at (by a name or a type, not through an import): each
  // with its counts and places. Inferred, may be wrong: never a dependency, never a reason to refuse anything.
  function hintPairs(details, id) {
    const result = [];
    for (const [key, entry] of Object.entries(details && details.available === true && details.hints && typeof details.hints === "object" ? details.hints : {})) {
      const ends = key.split(SEPARATOR);
      if (ends.length !== 2 || !ends.includes(id) || ends[0] === ends[1] || !entry || typeof entry !== "object") continue;
      const sites = listed(entry.sites);
      result.push({source: ends[0], target: ends[1], counts: entry.counts && typeof entry.counts === "object" ? entry.counts : {},
        total: Math.max(whole(entry.total), sites.length), sites});
    }
    return result.sort((a, b) => compare(a.source, b.source) || compare(a.target, b.target));
  }

  // The files the index has no entry for, by name.
  function unindexedFiles(details) {
    return new Set(details && details.available === true && Array.isArray(details.not_indexed)
      ? details.not_indexed.filter(name => typeof name === "string") : []);
  }

  // One place of a reference: "pkg/a.py:12 calls -> pkg/b.py (Name)". A whole-module import names no symbol;
  // a star import is one too (the report marks it as both), and says what it takes.
  function siteLine(site) {
    const symbol = site.name === "*" ? "every name" : site.module === true ? "whole module" : typeof site.name === "string" ? site.name : "";
    return site.path + (Number.isSafeInteger(site.line) ? ":" + site.line : "") + " " + site.kind + " -> " + site.to +
      (symbol ? " (" + symbol + ")" : "");
  }

  // --- the scope check -----------------------------------------------------------------------------------
  // What the kept part of a selection still asks of what it leaves out (scope_check.py), as a page that may
  // be shared holds it: classes and counts, which sources it was made from, and the review's switch. The
  // check is of one selection: the one the page opened with.
  const SCOPE_CLASSES = ["kept_uses_removed", "init_imports_removed_module", "init_reexports_removed", "runs_at_import",
    "undeclared_dependencies", "interface_gaps", "hints", "unreachable_resources", "readiness", "bind_missing"];
  const SCOPE_BLOCKING = ["kept_uses_removed", "bind_missing"];  // the classes a review that blocks holds a submission back for
  const SCOPE_LABELS = {
    kept_uses_removed: "Kept files that use left-out files", init_imports_removed_module: "Whole-module imports of what is left out",
    init_reexports_removed: "Re-exports of what is left out", runs_at_import: "Code that runs at import",
    undeclared_dependencies: "Undeclared dependencies among kept capabilities", interface_gaps: "Symbols outside the declared interface",
    hints: "Hints", unreachable_resources: "Files no route brings into a candidate", readiness: "Readiness audit",
    bind_missing: "Manifest not bound"};
  const many = (value, one, several) => number(value) + " " + (value === 1 ? one : several);

  // The check a plan carries, read by name: {status, index, missing, reduced, classes, mode}, or null when the
  // plan has none. A report or a receipt (a page opened from a file may hold one) is read by its counts.
  function scopeCheck(plan) {
    const raw = plan && plan.scope_check;
    if (!raw || typeof raw !== "object" || raw.operation !== "scope_check") return null;
    const mode = ["report", "block"].includes(raw.mode) ? raw.mode : null;
    const counts = raw.classes && typeof raw.classes === "object" ? raw.classes : raw.counts && typeof raw.counts === "object" ? raw.counts : null;
    if (!counts) return {status: "unavailable", mode};
    const classes = {};
    for (const name of SCOPE_CLASSES) classes[name] = counts[name] && typeof counts[name] === "object" ? counts[name] : {};
    const list = value => Array.isArray(value) ? value.filter(name => SCOPE_CLASSES.includes(name)) : [];
    return {status: "checked", mode, index: typeof raw.index === "string" ? raw.index : "none",
      missing: list(raw.without_index && raw.without_index.missing), reduced: list(raw.without_index && raw.without_index.reduced), classes};
  }

  // Whether a class holds anything, by its counts. Of kept_uses_removed these are the pairs with a use that
  // is not guarded (scope_check._holds): what a submission can be held back for.
  function scopeHolds(check, name) {
    const counts = check.classes[name] || {};
    const key = {kept_uses_removed: "pairs", init_imports_removed_module: "imports", init_reexports_removed: "pairs", runs_at_import: "imports",
      undeclared_dependencies: "pairs", interface_gaps: "symbols", hints: "pairs", unreachable_resources: "files"}[name];
    return name === "bind_missing" ? counts.holds === true : name === "readiness" ? counts.status === "run" : whole(counts[key]) > 0;
  }
  // The pairs of kept_uses_removed whose every use is guarded: the import stands under TYPE_CHECKING or in a
  // try that catches the failed import, so the kept code is written to do without the file. They are counted
  // apart from the pairs above (guarded_pairs) and hold no submission back. A record older than the count has none.
  const scopeGuarded = check => whole((check.classes.kept_uses_removed || {}).guarded_pairs);
  // Whether a class has anything to say (scope_check._says): it holds something, or it lists guarded pairs.
  // A class that says nothing is among "Nothing found".
  function scopeSays(check, name) {
    return scopeHolds(check, name) || (name === "kept_uses_removed" && scopeGuarded(check) > 0);
  }
  const SCOPE_GUARD = "an import the kept code is written to do without (under TYPE_CHECKING, or in a try that catches the failed import)";

  // One plain sentence for a class that has something to say: what was found, and what it means.
  function scopeSentence(check, name) {
    const c = check.classes[name] || {}, n = key => whole(c[key]);
    const word = value => typeof value === "string" && /^[a-z][a-z0-9_]*$/.test(value) ? value.replaceAll("_", " ") : "unknown";
    return {
      // A pair is one kept file and one left-out file it uses: one kept file that uses three is three pairs.
      // ``pairs`` and ``sites`` are of the pairs with a use that is not guarded; where there are none of those,
      // the sentence is of the guarded pairs alone (with pairs of both kinds they follow apart: scopeApart).
      kept_uses_removed: () => n("pairs") || !scopeGuarded(check)
        ? "In " + many(n("pairs"), "pair", "pairs") + " of files, a kept file uses a file that only left-out capabilities own (" +
          many(n("sites"), "place", "places") + "). The kept code cannot keep such a use: keep the capability that owns the file, or expect the kept code to lose it."
        : "In " + many(scopeGuarded(check), "pair", "pairs") + " of files, a kept file uses a file that only left-out capabilities own, and every such use goes through " +
          SCOPE_GUARD + ". No submission is held back for " + (scopeGuarded(check) === 1 ? "it" : "them") + ".",
      init_imports_removed_module: () => many(n("imports"), "import", "imports") + " in a kept package's __init__.py " + (n("imports") === 1 ? "brings" : "bring") +
        " in a whole module that is left out. A candidate without the module cannot keep the statement.",
      // What the module runs when it is imported is the class runs_at_import: a check made without a structure
      // index does not have it, and one that found no such call has no row of it to point to.
      init_reexports_removed: () => "A kept package's __init__.py re-exports names of a left-out module in " + many(n("pairs"), "case", "cases") +
        ". The names leave the package with their capability; " + ((check.missing || []).includes("runs_at_import")
          ? "what the module runs when it is imported is not in this check, which was made without a structure index."
          : scopeHolds(check, "runs_at_import") ? "what the module runs when it is imported is said under " + SCOPE_LABELS.runs_at_import.toLowerCase() + "."
          : "the check found no call that a left-out module makes when kept code imports it."),
      // Of any kept file, not only of an __init__.py, and of an import in any form: a statement that takes a
      // name from a left-out module runs the module as one that imports it whole does.
      runs_at_import: () => many(n("imports"), "import of a left-out module by kept code runs", "imports of left-out modules by kept code run") +
        " code when the module is imported, whatever the form of the import (whole, by a star, or by names): " +
        many(n("calls"), "call", "calls") + ", " + many(n("with_registrations"), "import", "imports") + " with calls that register something. " +
        "If kept code or kept tests rely on what is registered, keep the module's capability.",
      undeclared_dependencies: () => many(n("pairs"), "pair", "pairs") + " of kept capabilities " + (n("pairs") === 1 ? "has" : "have") +
        " a reference without a declared dependency. An author is lent the files of declared dependencies only.",
      interface_gaps: () => many(n("symbols"), "symbol", "symbols") + " of " + many(n("capabilities"), "kept capability", "kept capabilities") +
        " " + (n("symbols") === 1 ? "is" : "are") + " used by other kept capabilities and not named in the owner's declared interface.",
      hints: () => many(n("pairs"), "pair", "pairs") + " of files that the index matched by a name or a guessed type, " + number(n("pairs_without_fact")) +
        " of them without a fact beside. Inferred, may be wrong: for information only.",
      unreachable_resources: () => many(n("files"), "configuration or data file", "configuration or data files") + " that no route brings into a candidate; kept code or kept tests name " +
        number(n("named")) + " of them (" + number(n("named_by_name")) + " by full name). Add the ones that are needed to the manifest's carry list.",
      readiness: () => "The readiness audit of this selection: main job " + word(c.main) + (c.draft === undefined ? "" : ", draft job " + word(c.draft)) + ".",
      bind_missing: () => "The manifest could be bound to the structure index and is not.",
    }[name]();
  }

  // What a class of pairs of both kinds says after the pairs that can hold a submission back: the guarded
  // ones, counted apart. "" for every other class, and where the class has one kind only (scopeSentence says it).
  function scopeApart(check, name) {
    const guarded = name === "kept_uses_removed" && scopeHolds(check, name) ? scopeGuarded(check) : 0;
    return guarded ? "In " + many(guarded, "more pair", "more pairs") + " every use goes through " + SCOPE_GUARD +
      ": no submission is held back for " + (guarded === 1 ? "it" : "them") + "." : "";
  }

  // What a class that can hold a submission back says of the review's switch; "" where it holds nothing
  // (a class of guarded pairs alone holds nothing back, whatever the switch).
  function scopeBlocks(check, name) {
    if (!SCOPE_BLOCKING.includes(name) || !scopeHolds(check, name)) return "";
    return check.mode === "block" ? "Holds a submission back until a written reason is given."
      : check.mode === "report" ? "Reported only: this review refuses no submission for it."
      : "A review that blocks holds a submission back for this.";
  }

  // What the check cannot say, in one line: it reads imports and references, so it is necessary and not
  // sufficient. Said with every check that was made, also one that found nothing.
  const SCOPE_LIMIT = "The check reads imports and references only, so passing it is necessary and not sufficient: a selection that passes can still fail when its job freezes the contract.";

  // The section of the check as text: its heading, where it comes from, the review's switch, one row for
  // each class that has something to say (its sentence, what the switch does with it, and what it counts
  // apart), the classes with nothing to say in one line, and what the check cannot say (limit; "" for a
  // check that could not be made).
  function scopeSummary(check) {
    if (!check) return null;
    if (check.status !== "checked") return {heading: "Scope check", lines: ["The scope check could not be made for the selection this page opened with."], rows: [], quiet: "", limit: ""};
    const labels = names => names.map(name => SCOPE_LABELS[name].toLowerCase()).join("; ");
    const why = {none: "no structure index was found", index_missing: "no structure index was found",
      index_unreadable: "the structure index could not be read",
      index_version_mismatch: "the structure index was built by another version of its tool",
      index_not_current: "the structure index is not current for this tree",
      index_empty: "the structure index holds none of this tree's source files",
      index_too_large: "the structure index is larger than is read"};
    const lines = [check.index === "read" ? "Made from the import table and the structure index, for the selection this page opened with."
      : "Made from the import table alone, for the selection this page opened with: " +
        (Object.hasOwn(why, check.index) ? why[check.index] : "no usable structure index was there") + "." +
        (check.missing.length ? " Not checked without an index: " + labels(check.missing) + "." : "") +
        (check.reduced.length ? " Checked with less: " + labels(check.reduced) + "." : "")];
    if (check.mode === "block") lines.push("This review holds a submission back while a class marked so holds, unless the submission carries a written reason.");
    if (check.mode === "report") lines.push("This review reports only: it refuses no submission for the check.");
    const shown = SCOPE_CLASSES.filter(name => !check.missing.includes(name));
    const rows = shown.filter(name => scopeSays(check, name)).map(name => ({name, label: SCOPE_LABELS[name],
      sentence: scopeSentence(check, name), blocks: scopeBlocks(check, name), apart: scopeApart(check, name)}));
    // The two last classes are no findings of the code: an audit that was not run and a manifest that needs no
    // binding are not said as "nothing found" (it would read as its opposite).
    const nothing = shown.filter(name => !scopeSays(check, name) && !["readiness", "bind_missing"].includes(name));
    return {heading: "Scope check", lines, rows, quiet: nothing.length ? "Nothing found: " + labels(nothing) + "." : "", limit: SCOPE_LIMIT};
  }

  // In words, what holds a submission back: the classes a review that blocks refuses for, as far as they hold
  // (of kept_uses_removed the pairs with a use that is not guarded; the guarded ones are no part of a refusal).
  // ``check`` may be the projection a refusal carries (scopeCheck({scope_check: ...})).
  function scopeHeld(check) {
    if (!check || check.status !== "checked") return [];
    return SCOPE_BLOCKING.filter(name => scopeHolds(check, name)).map(name => scopeSentence(check, name));
  }

  // The findings of one class as the review's own service lists them for its page (structure_details.
  // scope_findings), as lines of text: for each finding what it is between, its places, and how many more there
  // are. ``label`` gives a capability's name. Null when the service lists none of the class.
  // A mark the check put on a finding is said in a few words where the finding is listed: a use that is
  // guarded and how each of its places is, the form of an import that runs its module, and what a declared
  // dependency would do to a pair. A mark is one of the check's own words, on a finding or a place of the
  // class that has it, or it is not said.
  const SCOPE_MARKS = {
    // On a place of a use: how its import is guarded. A place that is no import carries the mark of its import.
    guarded: {imports: {type_checking: "under TYPE_CHECKING", import_error: "in a try that catches the failed import"},
      other: {type_checking: "its import is under TYPE_CHECKING", import_error: "its import is in a try that catches the failed import"}},
    form: {whole: "imported whole", star: "imported by a star", names: "imported by names"}};
  function scopeFindings(details, name, label = id => id) {
    const found = details && details.scope_check && typeof details.scope_check === "object" ? details.scope_check : null;
    if (!found) return null;
    const names = ids => (Array.isArray(ids) ? ids : []).filter(id => typeof id === "string").map(label).join(", ");
    const notes = {whole_module: "whole module", registration: "registers something", import_table: "import table", stem: "by its name without the ending",
      name: "by its full name"};
    const placeLine = place => [
      // Of a file no route brings into a candidate, a place is a file that names it.
      (name === "unreachable_resources" && typeof place.file === "string" ? "named in " : "") +
      (typeof place.file === "string" ? place.file + (Number.isSafeInteger(place.line) ? ":" + place.line : "") : Number.isSafeInteger(place.line) ? "line " + place.line : ""),
      typeof place.kind === "string" ? place.kind : "", typeof place.name === "string" ? place.name : "",
      typeof place.note === "string" ? "(" + (Object.hasOwn(notes, place.note) ? notes[place.note] : place.note.replaceAll("_", " ")) + ")" : "",
      typeof place.to === "string" ? "-> " + place.to : "",
      name === "kept_uses_removed" && typeof place.guarded === "string" && Object.hasOwn(SCOPE_MARKS.guarded.other, place.guarded)
        ? "(" + SCOPE_MARKS.guarded[place.kind === "imports" ? "imports" : "other"][place.guarded] + ")" : "",
    ].filter(Boolean).join(" ") + (names(place.capabilities) ? ", used by " + names(place.capabilities) : "") +
      (Number.isSafeInteger(place.uses) ? ", " + many(place.uses, "use", "uses") : "");
    // What a readiness audit found: its code in words, the check it is about, the capabilities it names.
    const issueLine = issue => typeof issue.note !== "string" ? "" : issue.note.replaceAll("_", " ") +
      (typeof issue.name === "string" ? ": " + issue.name : "") + (names(issue.capabilities) ? " (" + names(issue.capabilities) + ")" : "");
    const entryOf = entry => {
      const places = (Array.isArray(entry.places) ? entry.places : []).filter(place => place && typeof place === "object");
      const from = names(entry.source_capabilities), to = names(entry.target_capabilities);
      const title = [typeof entry.source === "string" ? entry.source : "", typeof entry.target === "string" ? "-> " + entry.target : "",
        from || to ? (typeof entry.source === "string" ? "[" : "") + from + (to ? " -> " + to : "") + (typeof entry.source === "string" ? "]" : "") : "",
        entry.also_fact === true ? "(a fact is beside it)" : "",
        name === "kept_uses_removed" && entry.guarded === true ? "(guarded: holds no submission back)" : "",
        name === "runs_at_import" && typeof entry.form === "string" && Object.hasOwn(SCOPE_MARKS.form, entry.form) ? "(" + SCOPE_MARKS.form[entry.form] + ")" : "",
        name === "undeclared_dependencies" && entry.init_only === true ? "(only a re-export in an __init__.py: no dependency to declare)" : "",
        name === "undeclared_dependencies" && entry.mutual === true ? "(listed both ways: not to be declared in both directions)" : ""].filter(Boolean).join(" ");
      const listedNames = (Array.isArray(entry.names) ? entry.names : []).filter(text => typeof text === "string");
      const total = whole(entry.total);
      return {title, lines: [...(listedNames.length ? ["names: " + listedNames.join(", ") + (total > listedNames.length ? " and " + number(total - listedNames.length) + " more" : "")] : []),
        ...places.map(placeLine).filter(Boolean)], more: listedNames.length ? 0 : Math.max(0, total - places.length)};
    };
    if (name === "readiness") {
      const audits = found.readiness && typeof found.readiness === "object" ? found.readiness : {};
      // An audit that found nothing has nothing to list: the class's sentence says its status.
      const entries = ["main", "draft"].filter(job => audits[job] && typeof audits[job] === "object" &&
        Array.isArray(audits[job].issues) && audits[job].issues.length).map(job => {
        const lines = audits[job].issues.filter(issue => issue && typeof issue === "object").map(issueLine).filter(Boolean);
        const status = typeof audits[job].status === "string" ? audits[job].status.replaceAll("_", " ") : "unknown";
        return {title: (job === "main" ? "Main job: " : "Draft job: ") + status + (audits[job].refuses_submission === true ? " (a submission is refused for it)" : ""),
          lines, more: Math.max(0, whole(audits[job].total) - lines.length), found: Math.max(whole(audits[job].total), lines.length)};
      });
      // What is counted is what the audits found, not how many audits found something.
      return entries.length ? {count: entries.reduce((sum, entry) => sum + entry.found, 0), entries, rest: 0} : null;
    }
    if (name === "bind_missing") return null;
    const held = found.classes && typeof found.classes === "object" && found.classes[name] && typeof found.classes[name] === "object" ? found.classes[name] : null;
    const entries = (held && Array.isArray(held.entries) ? held.entries : []).filter(entry => entry && typeof entry === "object").map(entryOf);
    if (!entries.length) return null;
    const count = Math.max(whole(held.count), entries.length);
    // How many of the uses are guarded (the service counts them over all its findings, listed or not).
    return {count, entries, rest: count - entries.length, ...(name === "kept_uses_removed" ? {guarded: Math.min(whole(held.guarded), count)} : {})};
  }

  // Only functional capability IDs enter this view. Relationships of the block are
  // descriptive; the planner's parent/depends_on fields remain authoritative.
  function relations(capabilities, metadata) {
    const byId = new Map(capabilities.map(node => [node.id, node]));
    const result = new Map();
    function add(source, target, kind, evidence, advisory = false, record = null) {
      if (!byId.has(source) || !byId.has(target) || source === target) return;
      const key = JSON.stringify([source, target, kind]);
      if (!result.has(key)) result.set(key, {source, target, kind, evidence, evidenceTags: [], advisory});
      const edge = result.get(key);
      if (Object.hasOwn(evidenceLabels, evidence) && !edge.evidenceTags.includes(evidence)) {
        edge.evidenceTags.push(evidence); edge.evidenceTags.sort(compare);
        edge.evidence = edge.evidenceTags[0];
      }
      // What the index counted travels with the edge: its counts by kind, how many of them are written in
      // an __init__.py and how many import a whole module. Two records of one pair add up.
      if (record && record.counts && typeof record.counts === "object") {
        edge.counts ||= {}; edge.from_init ||= 0; edge.modules ||= 0; edge.references ||= 0;
        for (const name of EDGE_KINDS) if (whole(record.counts[name])) {
          edge.counts[name] = (edge.counts[name] || 0) + record.counts[name];
          edge.references += record.counts[name];
        }
        edge.from_init += whole(record.from_init); edge.modules += whole(record.modules);
      }
    }
    for (const node of capabilities) {
      if (node.parent) add(node.parent, node.id, "hierarchy", "manifest");
      for (const dependency of node.depends_on || []) add(node.id, dependency, "depends_on", "manifest");
    }
    // A list, or nothing: a page opened from a file holds the block as the plan had it, unchecked.
    for (const edge of Array.isArray(metadata?.relations) ? metadata.relations : []) {
      if (!edge || !["hierarchy", "depends_on", "related", "tested_by"].includes(edge.kind)) continue;
      const hardDependency = (byId.get(edge.source)?.depends_on || []).includes(edge.target);
      add(edge.source, edge.target, edge.kind, edge.evidence || "inferred",
        edge.kind === "depends_on" && !hardDependency, edge);
    }
    return [...result.values()].sort((a, b) => compare(a.kind, b.kind) ||
      compare(a.source, b.source) || compare(a.target, b.target));
  }

  // Display choices never remove capabilities or alter the planner's graph.
  function visibleRelations(edges, mode, selectedId) {
    return edges.filter(edge => mode === "all" || edge.kind === "hierarchy" ||
      (mode === "required" ? edge.kind === "depends_on" && !edge.advisory
        : edge.source === selectedId || edge.target === selectedId));
  }

  // Rank by the semantic containment backbone, never dependency edges. A
  // dependency cycle therefore cannot move the core or overlap its members.
  // Explicit rows bound width on broad graphs; layout does not depend on scope.
  function layoutGraph(capabilities, edges, options = {}) {
    const cardWidth = options.nodeWidth || 244, cardHeight = options.nodeHeight || 126;
    const gapX = 64, gapY = 90, padding = 64, columns = options.columns || 5;
    const byId = new Map(capabilities.map(node => [node.id, node]));
    const ranks = new Map();
    for (const node of capabilities) {
      let cursor = node, rank = 0;
      const seen = new Set([node.id]);
      while (cursor.parent && byId.has(cursor.parent) && !seen.has(cursor.parent)) {
        seen.add(cursor.parent); cursor = byId.get(cursor.parent); rank++;
      }
      ranks.set(node.id, rank);
    }
    const levels = new Map();
    for (const node of capabilities) {
      const rank = ranks.get(node.id);
      if (!levels.has(rank)) levels.set(rank, []);
      levels.get(rank).push(node);
    }
    const rows = [];
    for (const rank of [...levels.keys()].sort((a, b) => a - b)) {
      const level = levels.get(rank).sort((a, b) => Number(Boolean(b.required)) - Number(Boolean(a.required)) ||
        compare(a.parent || "", b.parent || "") || compare(a.id, b.id));
      for (let i = 0; i < level.length; i += columns) rows.push(level.slice(i, i + columns));
    }
    const broadest = Math.max(1, ...rows.map(row => row.length));
    const contentWidth = broadest * cardWidth + (broadest - 1) * gapX;
    const nodes = [];
    rows.forEach((row, rowIndex) => {
      const rowWidth = row.length * cardWidth + (row.length - 1) * gapX;
      row.forEach((node, index) => nodes.push({id: node.id, parent: node.parent || null,
        x: padding + (contentWidth - rowWidth) / 2 + index * (cardWidth + gapX),
        y: padding + rowIndex * (cardHeight + gapY), width: cardWidth, height: cardHeight, row: rowIndex}));
    });
    const positions = new Map(nodes.map(node => [node.id, node]));
    const links = [];
    for (const [index, edge] of edges.entries()) {
      const source = positions.get(edge.source), target = positions.get(edge.target);
      if (!source || !target) continue;
      let path;
      if (target.row === source.row + 1) {
        const x1 = source.x + cardWidth / 2, y1 = source.y + cardHeight;
        const x2 = target.x + cardWidth / 2, y2 = target.y;
        const middle = (y1 + y2) / 2 + (edge.kind === "hierarchy" ? 0 : 14);
        path = `M ${x1} ${y1} C ${x1} ${middle}, ${x2} ${middle}, ${x2} ${y2}`;
      } else if (source.row === target.row) {
        const x1 = source.x + cardWidth / 2, x2 = target.x + cardWidth / 2;
        const y = source.y, lane = y - 28 - (index % 5) * 5;
        path = `M ${x1} ${y} C ${x1} ${lane}, ${x1} ${lane}, ${x1 + (x2 - x1) / 2} ${lane} S ${x2} ${lane}, ${x2} ${y}`;
      } else {
        // Long and returning relationships use an outside gutter rather than
        // cutting through intervening capability cards.
        const lane = padding + contentWidth + 24 + (index % 8) * 9;
        const x1 = source.x + cardWidth, y1 = source.y + cardHeight / 2;
        const x2 = target.x + cardWidth, y2 = target.y + cardHeight / 2;
        path = `M ${x1} ${y1} C ${lane} ${y1}, ${lane} ${y1}, ${lane} ${(y1 + y2) / 2} S ${lane} ${y2}, ${x2} ${y2}`;
      }
      links.push({...edge, path});
    }
    return {nodes, links, width: contentWidth + padding * 2 + 100,
      height: Math.max(1, rows.length) * (cardHeight + gapY) - gapY + padding * 2};
  }

  function sourceCost(plan, id) {
    const node = plan.capabilities.find(item => item.id === id);
    if (!node) return {mapped: 0, unique: 0, shared: 0, protected: 0};
    const otherFiles = new Set(plan.capabilities.filter(item => item.id !== id).flatMap(item => item.files || []));
    const protectedFiles = new Set(plan.protected_files || []);
    const cost = {mapped: 0, unique: 0, shared: 0, protected: 0};
    for (const file of new Set(node.files || [])) {
      // A file the owner has carried is measured on neither side: it costs nothing, and is not unknown. How many
      // of the capability's files are so is counted (``carried``, only where there are any), for the page to say.
      const carried = plan.size_measurement?.excluded_files?.[file]?.category === "carried";
      if (carried) cost.carried = (cost.carried || 0) + 1;
      if (plan.size_measurement?.metric === "tokens" && !carried && !Number.isSafeInteger(plan.size_measurement.inventory[file]?.tokens))
        return {mapped: null, unique: null, shared: null, protected: null};
      const lines = Number((plan.size_measurement?.metric === "tokens"
        ? plan.size_measurement.inventory[file]?.tokens : plan.inventory?.[file]?.lines) || 0);
      cost.mapped += lines;
      if (protectedFiles.has(file)) cost.protected += lines;
      else if (otherFiles.has(file)) cost.shared += lines;
      else cost.unique += lines;
    }
    return cost;
  }

  function retentionReason(plan, keptIds, lockedIds, id) {
    const byId = new Map(plan.capabilities.map(node => [node.id, node]));
    const node = byId.get(id), kept = new Set(keptIds), locked = new Set(lockedIds);
    if (!node || !kept.has(id)) return "Outside the selected scope.";
    if (node.required) return "Foundation. Always retained; its implementation may be rewritten.";
    if (locked.has(id)) return "You pinned this capability and its required dependencies.";
    const consumers = plan.capabilities.filter(item => kept.has(item.id) &&
      (item.depends_on || []).includes(id)).map(item => item.label);
    if (consumers.length) return "Required by retained capabilities: " + consumers.join(", ") + ".";
    const children = plan.capabilities.filter(item => item.parent === id && kept.has(item.id));
    if (children.length) return "Groups " + children.length + " retained subcapabilities. Its hierarchy is preserved.";
    return "Kept within the current source budget.";
  }
  return {relations, visibleRelations, layoutGraph, sourceCost, retentionReason, evidenceSummary,
    blockState, blockSummary, submitGate, countSummary, originSummary, indexedSummary, EDGE_KINDS,
    brokenReferences, brokenText, loadDetails, detailsNote, pairSites, restOfPlaces, hintPairs, unindexedFiles, siteLine,
    scopeCheck, scopeSummary, scopeHeld, scopeFindings, SCOPE_CLASSES, SCOPE_BLOCKING, SCOPE_LABELS};
});
