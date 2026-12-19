// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Routing and progress only: the service owns authorization and execution policy. Routing comes from
   the page payload (viewer._execution_config) and job status from the service's public record
   (execution.py); the page shows them as text, opens only https links and keeps browser storage and
   the operation contract from authorizing anything on their own. */
(function (root, factory) {
  "use strict";
  const api = factory(root);
  if (typeof module === "object" && module.exports) module.exports = api;
  root.NanolizeCapabilityExecution = api;
})(typeof globalThis !== "undefined" ? globalThis : this, function (root) {
  "use strict";
  // Statuses that end a run. A paused job (it waits for its owner) has not ended: it is still polled
  // and it still blocks a new submission from this page.
  const terminal = new Set(["succeeded", "completed_with_gaps", "delivered_with_failures", "failed", "cancelled"]);
  const identifier = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,159}$/;
  // A status route from the service's reply or browser storage: a same-origin, root-relative path.
  function statusPath(value) {
    if (typeof value !== "string" || !/^\/(?![/\\])[^\s?#\\]*$/.test(value) || value.split("/").includes(".."))
      throw new Error("Invalid execution status route.");
    return value;
  }
  // Links open only over https; anything else is not rendered as a link.
  function safeHref(value) {
    try { return new URL(value).protocol === "https:" ? value : ""; } catch { return ""; }
  }
  /* A selection as the service takes it (modes.py). ``carried`` is the one field it may leave out: the
     capabilities their owner keeps as the original's code; a selection that keeps none is sent, and known,
     as it always was. */
  function selectionPayload(value) {
    const fields = ["schema_version", "manifest_sha256", "retain_percent", "locked", "excluded"];
    if (value && value.schema_version !== 3) throw new Error("Legacy selection: reopen the current graph review before starting a rewrite.");
    if (!value || Object.keys(value).filter(key => key !== "carried").sort().join() !== [...fields].sort().join() || value.schema_version !== 3 ||
      typeof value.manifest_sha256 !== "string" || !/^[a-fA-F0-9]{64}$/.test(value.manifest_sha256) ||
      typeof value.retain_percent !== "number" || !Number.isFinite(value.retain_percent) || value.retain_percent <= 0 || value.retain_percent > 100)
      throw new Error("Invalid capability selection.");
    for (const key of ["locked", "excluded", ...("carried" in value ? ["carried"] : [])]) {
      if (!Array.isArray(value[key]) || value[key].length > 500 || new Set(value[key]).size !== value[key].length ||
        value[key].some(item => typeof item !== "string" || !/^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$/.test(item)))
        throw new Error("Invalid capability references.");
    }
    return {schema_version: value.schema_version,
      manifest_sha256: value.manifest_sha256, retain_percent: value.retain_percent,
      locked: [...value.locked], excluded: [...value.excluded], ...(value.carried && value.carried.length ? {carried: [...value.carried]} : {})};
  }
  function fingerprint(selection) {
    const value = selectionPayload(selection);
    value.locked.sort(); value.excluded.sort();
    if (value.carried) value.carried.sort();
    return JSON.stringify(value);
  }
  function requestKey(crypto = root.crypto) {
    if (crypto && typeof crypto.randomUUID === "function") return crypto.randomUUID();
    if (!crypto || typeof crypto.getRandomValues !== "function") throw new Error("Secure request identifiers are unavailable in this browser.");
    return [...crypto.getRandomValues(new Uint8Array(16))].map(value => value.toString(16).padStart(2, "0")).join("");
  }
  function portalURL(config, selection, key) {
    if (config.mode !== "portal" || typeof key !== "string" || !identifier.test(key)) throw new Error("Invalid execution portal request.");
    if (!config.operation_contract_digest) throw new Error("This review has an unknown operation contract. Reload the current review before starting a run.");
    const handoff = new URLSearchParams({"nanolize-selection": JSON.stringify(selectionPayload(selection)), "nanolize-request": key,
      "nanolize-contract": config.operation_contract_digest});
    return config.portal_url + "?" + handoff.toString();
  }
  function reportPending(job) { return job?.result?.report_site?.publication_status === "pending"; }
  function needsPolling(job) { return !terminal.has(job.status) || reportPending(job); }
  // Every status, phase and reason the service records (execution.py) has its words here.
  const statusLabels = {queued: "Queued", running: "Running", cancel_requested: "Cancellation requested", cancelling: "Cancelling",
    cleanup_pending: "Cleanup pending", succeeded: "Succeeded", completed_with_gaps: "Completed with verification gaps",
    delivered_with_failures: "Delivered with unresolved test failures", failed: "Failed", cancelled: "Cancelled", paused: "Paused",
    draft_ready: "Draft ready"};
  // Why a paused job waits (job.pause.reason, execution._pause); {ids} are the requests it waits on.
  const pauseReasons = {
    owner_hold: "Paused for the owner between two steps. Resume the job to continue.",
    awaiting_clarification: "Paused: the controller waits for the owner's answer to {ids} (nanolize job-answer). Resume the job after answering.",
    awaiting_authorization: "Paused: the controller waits for the owner to authorize {ids} (nanolize job-authorize). Resume the job after authorizing.",
    budget_exhausted: "Paused: the job's run time is spent and no accepted candidate can be delivered. Add run time to continue (nanolize job-resume --add-seconds N); the job's last event says what else it can do.",
    token_budget_exhausted: "Paused: the owner's token limit is spent and no accepted candidate can be delivered. Add tokens to continue (nanolize job-resume --add-tokens N); the job's last event says what else it can do.",
    check_executor_unavailable: "Paused: this job's checks cannot be run where they are to run (a compute node that cannot be used, or a machine without the GPUs they ask for). The job's last event says what its owner can do.",
    checks_unrunnable: "Paused: some of this job's checks need a GPU and none can be used here. Exclude them (nanolize job-resume --exclude-unrunnable) or resume where a GPU is available.",
    original_changed: "Paused: what the original's checks read changed while the job's first baseline was captured, and nothing of that capture was kept. Resume the job once the cause is gone: its baseline is captured again. The job's last event says what changed.",
    runner_trial_failed: "Paused: a runner of this job did not pass the trial that a launch begins with, before anything else was run in that launch. Repair the runner or its settings, then resume the job: the trial is made again. The job's last event says which runner failed and how. If its only fault is that it reports no usage, a job started without the trial runs it as before, with its usage uncounted (nanolize review --no-runner-trial, or runner_trial=false).",
    controller_unavailable: "Paused at a stop that only the job's controller may override (an original baseline that is no usable behavior oracle, or a comparison that saw frozen inputs change). Either its agent did not answer, or the stop came where no controller round is held: before the job's first full comparison, or in a draft job. Resume the job once the cause is gone: the agent is asked again, or the step is taken again. What the job has made so far is kept; its last event says which of the two it was.",
    // execution.ScopeFailures, raised in a controller job's freeze (job_tools.freeze._scope_baseline). The same words as on the run page.
    scope_failures: "Paused in its freeze: one run of the scope baseline found more than a job goes on with by itself. Each finding is a check of a kept capability that the run newly shows failing on the original once what the selection removes is taken out, twice and the same way, and passing on the original unchanged; such a check is a finding also where the baseline's tree attributes no check. The job has called no author since. Either cancel it and start a job with a corrected selection (keep the capability, declare the dependency, move the file to a kept capability or carry it), or resume it: it goes on with what it found. A check that a candidate then fails only as the scope baseline shows it failing is never sent to an author, and a delivery carries it as a gap; where a kept file cannot be imported in the baseline's tree, no check is attributed to the scope and each stays its author's to make pass. The job's events say how many findings and for which capabilities; its scope-baseline.json names the checks with what each misses, the places in kept code that use a removed name, and the kept files that cannot be imported."};
  const phaseLabels = {task_optimization:"Optimizing the candidate and rerunning behavior checks",
    // only a job whose owner turned performance acceptance on is ever in these two
    performance:"Measuring the candidate against the original on the frozen performance benchmarks",
    performance_repair:"Repairing performance and rerunning behavior checks"};
  const repairReasons = {
    frozen_evidence_changed: "Repair stopped because frozen verification evidence changed.",
    frozen_inputs_changed: "Repair stopped because a candidate's checks changed frozen inputs; the behavior-accepted candidate was restored, verified again and delivered.",
    attempt_limit_reached: "Repair stopped at the owner's author-attempt limit; the candidate with the fewest failures is delivered with them listed.",
    repair_limit_reached: "Repair stopped at the owner's limit on behavior repairs; the candidate with the fewest failures is delivered with them listed.",
    time_exhausted: "Repair stopped with too little job time left for another author call; the candidate with the fewest failures is delivered with them listed.",
    token_limit_reached: "Repair stopped at the owner's token limit; the candidate with the fewest failures is delivered with them listed.",
    inconclusive_checks: "Repair stopped with checks the candidate left inconclusive; the candidate with the fewest failures is delivered with them listed.",
    nonbehavior_delivery_failure: "Behavior repair stopped; other delivery requirements remain unresolved.",
    no_executed_failures: "No completed failing behavior checks remain. Unverified checks are not counted as passed.",
    retrying_failed_checks: "Repairing failed capabilities before rerunning all retained checks.",
    retrying_delivery_checks: "Repairing delivery checks within the configured attempt limit.",
    retrying_rejected_output: "The author's output was rejected; the author runs again within the configured attempt limit.",
    retrying_performance: "The candidate keeps the behavior but ran slower than the owner allows; performance is repaired, then every behavior check and the measurement run again.",
    performance_repair_limit_reached: "Performance repair stopped at the owner's limit. The checked candidate is delivered with the gap performance_not_preserved, never as a failure.",
    restoring_accepted_candidate: "The simplification did not help; the saved behavior-accepted candidate is restored.",
    repair_stalled: "Repair stopped after 3 rounds without fewer failing tests; the candidate with the fewest failures is delivered with them listed.",
    controller_stopped: "Repair stopped on the controller's advice; the candidate with the fewest failures is delivered with them listed."};
  // A job with performance acceptance on (its result has `performance`) restores its accepted candidate
  // in two more cases than any other job: after an optimization that made a benchmark fail which had
  // passed, and after a performance repair that broke behavior. For it the reason is worded for all
  // three; any other job reads what it always read. So does a job whose project declares no
  // performance (not_declared): nothing of it is measured, so neither case can occur.
  const restoredAfterPerformance = "The last change broke what had passed; the saved behavior-accepted candidate is restored.";
  /* The progress panel's content for one job record: paragraphs ({text, className}), the event
     list ({list}) and links ({link, href}); every value is shown as text. */
  function progressLines(job) {
    const lines = [], result = job.result || {}, line = (text, className) => lines.push({text, className});
    line("Status: " + (statusLabels[job.status] || job.status) + " · Phase: " + (phaseLabels[job.phase] || job.phase || job.status), "execution-status");
    if (job.attempt !== null && job.attempt !== undefined) line("Attempt: " + job.attempt + (job.max_attempts ? " / " + job.max_attempts : ""));
    if (job.executor && job.executor.kind) line("Executor: " + job.executor.kind + (job.executor.state ? " · " + job.executor.state : ""));
    if (job.error) line(job.error, "execution-error");
    if (job.status === "paused") {
      const pause = job.pause || {};
      line((pauseReasons[pause.reason] || "Paused: the job waits for its owner.").replace("{ids}", (pause.awaiting || []).join(", ")), "execution-paused");
    }
    lines.push({list: (job.events || []).slice(-20).map(event => event.message).filter(Boolean)});
    if (job.branch || result.branch) line("Branch: " + (job.branch || result.branch));
    if (result.summary) line(result.summary);
    if (result.verification_status || result.budget_status) line("Verification: " + (result.verification_status || "unverified") + " · Initial size target: " + (result.budget_status || "unverified"));
    const repair = result.repair;
    if (repair) {
      line("Automatic repair: " + repair.completed_repairs + " rounds · " + repair.failed_checks.length + " remaining failed check groups · " + repair.unverified_checks + " unverified check groups");
      const held = result.performance && result.performance.status !== "not_declared";
      line(held && repair.reason === "restoring_accepted_candidate" ? restoredAfterPerformance
        : repairReasons[repair.reason] || "Repair status: " + String(repair.reason).replaceAll("_", " ") + ".");
    }
    const progress = result.rewrite_progress;
    if (progress) {
      // A job with performance acceptance on says how it ended and what it spent on it, between behavior and size.
      // Where the project declares no performance (not_declared) nothing was held: no acceptance is named, which
      // would read as one that failed, and no performance repair is counted, since none could be asked for.
      const undeclared = progress.performance_acceptance === "not_declared";
      const measured = typeof progress.performance_acceptance === "string" && !undeclared;
      line("Functionality first · Behavior acceptance: " + progress.behavior_acceptance.replaceAll("_", " ")
        + (undeclared ? " · Performance: none declared" : measured ? " · Performance acceptance: " + progress.performance_acceptance.replaceAll("_", " ") : "")
        + " · Token target: " + progress.size_acceptance);
      line((measured && progress.performance_repair_attempts != null ? progress.performance_repair_attempts
          + (progress.max_performance_repairs != null ? " of " + progress.max_performance_repairs : "") + " performance repairs · " : "")
        + progress.optimization_attempts + " optimization rounds · " + progress.restorations + " restorations. Repair may increase code size.");
    }
    const install = result.installation;
    if (install) line("Fresh installation: " + install.status.replaceAll("_", " ") + (install.checks_total ? " · " + install.checks_passed + "/" + install.checks_total + " checks passed" : ""));
    if (safeHref(result.url)) lines.push({link: "Open result branch", href: safeHref(result.url)});
    const site = result.report_site;
    if (site) {
      line(site.status === "failed" ? "Graph report generation failed; private diagnostics are available to the owner." :
        site.publication_status === "pending" ? "Graph report deployment is pending. Status will update automatically; the rewrite is complete." :
        site.publication_status === "published" ? "Graph report is publicly available." :
        site.publication_status === "failed" ? "Public hosting failed. The generated local graph report is retained." :
        site.publication_status === "not_attempted" ? "Graph report generated locally. Public hosting was not attempted." :
        "Graph report generated locally. Public hosting was not requested.", "execution-report-status");
      const publication = site.publication || {};
      const href = safeHref(site.publication_status === "published" ? publication.url : site.publication_status === "pending" ? publication.expected_url : null);
      if (href) lines.push({link: site.publication_status === "published" ? "Open graph report" : "Expected graph report URL (deployment pending)", href});
    }
    if (terminal.has(job.status)) line("Review the verification report for coverage and limitations.");
    return lines;
  }
  // The service's own record lists the controls it offers (execution.ExecutionController.status).
  function canControl(job, action) { return Boolean(job && (job.actions || []).includes(action)); }
  function createClient(options) {
    const config = options.config;
    if (config.mode !== "api") throw new Error("A progress client requires API routing.");
    const fetcher = options.fetch || root.fetch.bind(root), schedule = options.schedule || root.setTimeout.bind(root);
    const cancel = options.cancel || root.clearTimeout.bind(root), storage = options.storage;
    // Scoped to one review: another run on the same origin must never resume this record.
    const storageKey = "nanolize:execution:" + (config.review_id || "") + ":" + config.submit_url + ":" + options.manifestHash;
    // scope: what the service said when its scope check refused a selection, kept with that selection.
    let state = {record: null, job: null, error: "", busy: false, scope: null}, timer, destroyed = false;
    function emit() { if (!destroyed && options.onChange) options.onChange(state); }
    function save() { try { if (storage) state.record ? storage.setItem(storageKey, JSON.stringify(state.record)) : storage.removeItem(storageKey); } catch { /* In-page idempotency still applies. */ } }
    function failure(error) { state.error = error.message || "Execution service unavailable."; state.busy = false; emit(); }
    async function poll() {
      if (destroyed || !state.record || !state.record.status_url || state.busy) return;
      state.busy = true; state.error = ""; emit();
      try {
        const response = await fetcher(state.record.status_url, {method: "GET", credentials: "same-origin", mode: "same-origin", redirect: "error", headers: {Accept: "application/json"}});
        if (!response.ok) throw new Error("Status request failed: HTTP " + response.status + ".");
        const job = await response.json();
        if (destroyed) return;
        state.job = job; state.busy = false; emit();
        if (needsPolling(job)) timer = schedule(poll, options.pollInterval || 1000);
      } catch (error) { if (!destroyed) failure(error); }
    }
    // reason: the written reason for a selection the service's scope check refused; it goes beside the
    // selection and is no part of it. The service decides whether it needs one and keeps it with the job.
    async function submit(selection, reason) {
      if (destroyed || state.busy || state.record && state.record.job_id && !terminal.has(state.job && state.job.status)) return false;
      const written = typeof reason === "string" ? reason.trim().slice(0, 2000) : "";
      try {
        const digest = state.record && !state.record.job_id ? state.record.operation_contract_digest : config.operation_contract_digest;
        if (!digest || digest !== config.operation_contract_digest) throw new Error("This saved selection has an unknown or stale operation contract. Reload the current review before starting a run; no submission was sent.");
        const value = state.record && !state.record.job_id ? state.record.selection : selectionPayload(selection);
        const key = state.record && !state.record.job_id ? state.record.request_key : requestKey(options.crypto);
        cancel(timer);
        state.record = {request_key: key, selection: value, operation_contract_digest: digest}; state.job = null; state.error = ""; state.busy = true;
        save(); emit();
        const response = await fetcher(config.submit_url, {method: "POST", credentials: "same-origin", mode: "same-origin", redirect: "error",
          headers: {"Content-Type": "application/json", Accept: "application/json", "Idempotency-Key": key},
          body: JSON.stringify({...value, operation_contract_digest: digest, ...(written ? {scope_reason: written} : {})})});
        if (response.status !== 202) {
          // A 4xx refusal is definite: forget it, so the next press sends the current selection with a fresh key.
          if (response.status >= 400 && response.status < 500) { state.record = null; save(); }
          let message = "", refusal = null;
          try { refusal = await response.json(); message = refusal.code === "operation_contract_mismatch" ?
            "Operation contract changed; reload the current review before retrying." :
            typeof (refusal.message || refusal.error) === "string" ? (refusal.message || refusal.error).slice(0, 2000) : ""; } catch { /* Keep the HTTP status. */ }
          if (response.status === 422 && refusal && refusal.code === "scope_check_blocked") {
            // The scope check refuses this selection. No job was started: the page asks for a written
            // reason and sends the same selection again with it (mount).
            if (destroyed) return false;
            // ``check``: the check in classes and counts, as the refusal carries it; the page says from it
            // which findings hold the submission back (mount's describeRefusal).
            // ``names``: where kept code of the selection names code that it drops (the service's kept_names), which
            // kept capability names which dropped ones, in ids; the page says that in its own words too.
            state.scope = {selection: fingerprint(value), message: message || "The scope check refuses this selection.",
              check: refusal.scope_check && typeof refusal.scope_check === "object" ? refusal.scope_check : null,
              names: Array.isArray(refusal.kept_names) ? refusal.kept_names.filter(item => item && typeof item === "object")
                .map(item => ({capability: typeof item.capability === "string" ? item.capability : null, names: Array.isArray(item.names) ? item.names.filter(name => typeof name === "string") : []})) : null};
            state.error = ""; state.busy = false; emit();
            return false;
          }
          throw new Error("Submission failed: HTTP " + response.status + ". " + (message || "No successful start has been confirmed."));
        }
        const accepted = await response.json();
        if (!accepted || typeof accepted.job_id !== "string" || !identifier.test(accepted.job_id)) throw new Error("The service did not confirm a valid job identifier.");
        const statusURL = statusPath(accepted.status_url);
        if (destroyed) return false;
        state.record = {...state.record, job_id: accepted.job_id, status_url: statusURL};
        state.job = {job_id: accepted.job_id, status: "queued", phase: "queued", events: [], result: {}};
        state.scope = null; state.busy = false; save(); emit(); poll();
        return true;
      } catch (error) { if (!destroyed) failure(error); return false; }
    }
    try {
      const record = storage && JSON.parse(storage.getItem(storageKey));
      if (record && typeof record.request_key === "string" && identifier.test(record.request_key) && selectionPayload(record.selection).manifest_sha256 === options.manifestHash) {
        if (record.job_id) {
          if (!identifier.test(record.job_id)) throw new Error("Invalid saved job.");
          statusPath(record.status_url);
        }
        state.record = {request_key: record.request_key, selection: selectionPayload(record.selection),
          operation_contract_digest: record.operation_contract_digest,
          ...(record.job_id ? {job_id: record.job_id, status_url: record.status_url} : {})};
      }
    } catch { /* Corrupt browser state never authorizes a request. */ }
    async function control(action) {
      if (destroyed || state.busy || !state.record?.job_id || !canControl(state.job, action)) return false;
      cancel(timer); state.busy = true; state.error = ""; emit();
      try {
        if (!config.operation_contract_digest || state.record.operation_contract_digest !== config.operation_contract_digest)
          throw new Error("This saved run has an unknown or stale operation contract. Reload the current review before controlling this job.");
        const response = await fetcher(state.record.status_url + "/" + action, {
          method: "POST", credentials: "same-origin", mode: "same-origin", redirect: "error",
          headers: {"Content-Type": "application/json", Accept: "application/json"},
          body: JSON.stringify({operation_contract_digest: config.operation_contract_digest})});
        const value = await response.json();
        if (!response.ok) throw new Error(value.code === "operation_contract_mismatch" ?
          "Operation contract changed; reload the current review before controlling this job." :
          typeof (value.message || value.error) === "string" ? value.message || value.error : "Job control failed: HTTP " + response.status + ".");
        state.job = value; state.busy = false; emit();
        if (needsPolling(state.job)) timer = schedule(poll, options.pollInterval || 1000);
        return true;
      } catch (error) { if (!destroyed) failure(error); return false; }
    }
    return {submit, control, resume: () => { cancel(timer); return poll(); }, getState: () => state,
      destroy: () => { destroyed = true; cancel(timer); }, notifySelection: emit};
  }
  function mount(options) {
    const config = options.config, button = options.button, panel = options.panel;
    const doc = button.ownerDocument, location = options.location || root.location;
    // reason: what the owner typed after the scope check refused; reasonFor: the selection it was typed for.
    // A reason is said of one selection: another selection that is refused starts with an empty field.
    let client, redirecting = false, reason = "", reasonFor = null;
    const element = (tag, text, className) => {
      const node = doc.createElement(tag); if (text) node.textContent = text;
      if (className) node.className = className; return node;
    };
    button.hidden = false;
    // The refusal of the service's scope check, while the choices are still the ones it was said of.
    const refused = state => state.scope && !state.record && state.scope.selection === fingerprint(options.getSelection()) ? state.scope : null;
    function render(state = {record: null, job: null, busy: false}) {
      const {record, job, error, busy} = state;
      const unknownIdentity = !config.operation_contract_digest || record &&
        record.operation_contract_digest !== config.operation_contract_digest;
      const changed = record && fingerprint(record.selection) !== fingerprint(options.getSelection());
      const complete = job && terminal.has(job.status);
      const blocked = refused(state);
      if (blocked && blocked.selection !== reasonFor) { reason = ""; reasonFor = blocked.selection; }
      if (record && record.job_id) { reason = ""; reasonFor = null; }  // a job started: the reason went with it
      button.textContent = busy ? "Contacting service…" : error && record && record.job_id ? "Resume status" :
        job && job.status === "paused" ? "Run paused" : job && !complete ? "Run in progress" : record && !record.job_id ? "Retry original selection" :
        complete && !changed ? "Run complete" : blocked ? "Submit with this reason" : "Submit & start";
      // A reason that says nothing starts nothing: the service refuses it, so the button waits for one.
      const idle = busy || Boolean(unknownIdentity) || Boolean(job && !complete && !error) || Boolean(complete && !changed);
      button.disabled = idle || Boolean(blocked && !reason.trim());
      panel.hidden = !record && !error && !unknownIdentity && !blocked; panel.replaceChildren();
      if (panel.hidden) return;
      panel.append(element("h2", blocked ? "The scope check holds this selection back" : "Execution progress"));
      if (error) panel.append(element("p", error, "execution-error"));
      if (blocked) {
        // Only after the service refused a submission for its scope check (a review that only reports refuses
        // none, and then none of this is shown). What holds the submission back is said in the page's own
        // words where the page can say it, from the classes and counts the refusal carries; the service's
        // sentence otherwise.
        const held = typeof options.describeRefusal === "function" && (blocked.check || (blocked.names && blocked.names.length)) ? options.describeRefusal(blocked.check, blocked.names || []) : [];
        if (held.length) {
          panel.append(element("p", "No job was started. This selection is held back for:"));
          const list = element("ul", null, "execution-holds");
          for (const sentence of held) list.append(element("li", sentence));
          panel.append(list);
        } else panel.append(element("p", blocked.message, "execution-error"));
        panel.append(element("p", "Changing the choices and submitting again makes the check again, for the selection that is then sent. " +
          "What no choice changes needs a corrected manifest and a new review. To start this selection as it is, say why: " +
          "the reason is kept with the job, and the job's record says that one was given."));
        // The reason is the owner's own words, shown and sent as text beside the unchanged selection.
        const label = element("label", "Why this selection should start as it is", "execution-reason-label");
        const field = element("textarea", null, "execution-reason");
        field.id = "execution-reason"; label.htmlFor = "execution-reason";
        field.maxLength = 2000; field.rows = 4; field.value = reason;
        field.addEventListener("input", () => { reason = field.value; button.disabled = idle || !reason.trim(); });
        panel.append(label, field, element("p", "At most 2,000 characters. Press “Submit with this reason” when it is written.", "execution-reason-hint"));
      }
      if (unknownIdentity) panel.append(element("p", "This review or saved run has an unknown or stale operation contract. Reload the current review to start or control a run. Offline export and reading status remain available.", "execution-error"));
      if (record) panel.append(element("p", "This run is bound to the submitted " +
        "selected graph rewrite: " +
        "automatic simplification with behavior-first repair."));
      if (changed) panel.append(element("p", "Your current choices changed. They do not modify or restart this run.", "execution-binding"));
      if (job) {
        for (const item of progressLines(job)) {
          if (item.list) { const events = element("ol"); for (const message of item.list) events.append(element("li", message)); panel.append(events); }
          else if (item.link) { const link = element("a", item.link); link.href = item.href; link.target = "_blank"; link.rel = "noopener noreferrer"; panel.append(link); }
          else panel.append(element("p", item.text, item.className));
        }
        if (client && !unknownIdentity) {
          const controls = element("div", null, "detail-actions");
          const addControl = (action, label) => {
            const control = element("button", label, "button"); control.type = "button"; control.disabled = busy;
            control.addEventListener("click", () => client.control(action)); controls.append(control);
          };
          if (canControl(job, "cancel")) addControl("cancel", "Cancel run");
          if (canControl(job, "resume")) addControl("resume", "Resume checkpoint");
          if (canControl(job, "cleanup")) addControl("cleanup", "Retry cleanup");
          if (controls.children.length) panel.append(controls);
        }
      }
    }
    if (config.mode === "api") {
      if (!["http:", "https:"].includes(location.protocol)) {
        button.disabled = true; button.textContent = "Execution service unavailable";
        render({error: "Open this review through its execution service to start a run. Offline export remains available."});
        button.disabled = true; button.textContent = "Execution service unavailable";
        return {selectionChanged() {}, destroy() {}};
      }
      let storage;
      try { storage = options.storage || root.sessionStorage; } catch { /* Browser storage may be unavailable. */ }
      client = createClient({config, manifestHash: options.getSelection().manifest_sha256,
        fetch: options.fetch, storage, crypto: options.crypto, pollInterval: options.pollInterval, onChange: render});
      button.addEventListener("click", () => {
        const state = client.getState();
        if (state.error && state.record && state.record.job_id) client.resume();
        else client.submit(options.getSelection(), refused(state) ? reason : undefined);
      });
      render(client.getState());
      if (client.getState().record && client.getState().record.job_id) client.resume();
    } else {
      button.textContent = "Submit & start";
      button.addEventListener("click", () => {
        if (redirecting) return;
        try {
          redirecting = true; button.disabled = true;
          const target = portalURL(config, options.getSelection(), requestKey(options.crypto));
          panel.hidden = false; panel.replaceChildren(element("p", "Opening the execution page with your selected scope."));
          location.assign(target);
        } catch (error) { redirecting = false; render({error: error.message}); }
      });
    }
    return {selectionChanged: () => { if (client) client.notifySelection(); },
      destroy: () => { if (client) client.destroy(); }};
  }
  /* ------------------------------ the review's agent, as a page asks it ------------------------------
     A review's service answers two questions of its page with a read-only run of its agent (review_chat.py):
     a message of a conversation (POST /api/chat: a reply, a whole new selection where one was asked for, a place
     to look at), and a request for advice (POST /api/advice: a few whole selections, each for a use it names;
     GET /api/advice: what it advised last, with no run). Both pages where a scope is chosen ask the same way,
     so the request, its bounds and what counts as the same selection are here once; what a page draws of an
     answer is its own.

     ``createAgent({fetch, chatUrl, adviceUrl})`` gives:
       ask(text, selection, focused)   one message: the conversation so far goes with it (the newest 200 messages,
                                       fewer where the body would pass the service's bound). Resolves to
                                       {reply, selection, view} and keeps the exchange; rejects with the service's
                                       words, and keeps nothing of a message that got no answer.
       advice(selection, language, again)   the agent's advice: {status: "done", options, language} or
                                       {status: "failed", error}. ``again`` asks for another though it has answered.
       known()                         what it advised last: {status: "done" | "running" | "none", ...}; {status:
                                       "none"} where the service cannot be asked.
       history()                       the conversation: [{role, text}].
     ``sameSelection(a, b)``: whether two selections keep, pin and hold the same (their lists as sets; a
     selection that names nothing kept as the original's keeps none). */
  const AGENT_TEXT = 20000, AGENT_BODY = 1024 * 1024, AGENT_MESSAGES = 200;   // review_chat.py's bounds
  const asSet = list => new Set(Array.isArray(list) ? list : []);
  const sameSet = (a, b) => { const left = asSet(a), right = asSet(b); return left.size === right.size && [...left].every(item => right.has(item)); };
  function sameSelection(a, b) {
    return Boolean(a && b) && sameSet(a.locked, b.locked) && sameSet(a.excluded, b.excluded) && sameSet(a.carried, b.carried);
  }
  function createAgent(options = {}) {
    const fetcher = options.fetch || root.fetch.bind(root), chatUrl = options.chatUrl || "/api/chat", adviceUrl = options.adviceUrl || "/api/advice";
    const encoder = new TextEncoder(), history = [];
    const lists = selection => ({locked: [...(selection.locked || [])], excluded: [...(selection.excluded || [])], carried: [...(selection.carried || [])]});
    async function send(url, body) {
      const response = await fetcher(url, {method: "POST", credentials: "same-origin", mode: "same-origin", redirect: "error",
        headers: {"Content-Type": "application/json", Accept: "application/json"}, body});
      const result = await response.json().catch(() => ({}));
      if (!response.ok || result.error) throw new Error(result.error || "The agent could not be reached (HTTP " + response.status + ").");
      return result;
    }
    return {
      history: () => history.map(item => ({...item})),
      async ask(text, selection, focused = null) {
        const said = String(text || "").trim();
        if (!said) throw new Error("Write a message first.");
        if ([...said].length > AGENT_TEXT) throw new Error("Please shorten your message to 20,000 characters or fewer.");
        const question = {role: "user", text: said}, messages = [...history.slice(-(AGENT_MESSAGES - 1)), question];
        const body = () => JSON.stringify({messages, selection: lists(selection), focused});
        while (encoder.encode(body()).length > AGENT_BODY) {
          if (messages.length === 1) throw new Error("The message and the selection are too large to send. Please shorten the message.");
          messages.shift();
        }
        const result = await send(chatUrl, body());
        history.push(question, {role: "assistant", text: String(result.reply || "")});
        // (`unkept`: the capabilities the service took out of what the answer keeps as the original's, since their
        // files name code that the selection drops, each with the capabilities it names: the page says so.)
        return {reply: String(result.reply || ""), selection: result.selection && typeof result.selection === "object" ? lists(result.selection) : null,
          view: typeof result.view === "string" && result.view ? result.view : null,
          unkept: Array.isArray(result.unkept) ? result.unkept.filter(item => item && typeof item.capability === "string").map(item => ({capability: item.capability, names: Array.isArray(item.names) ? item.names.filter(name => typeof name === "string") : []})) : []};
      },
      async advice(selection, language = "en", again = false) {
        // (A run that gave no advice, and a service that refuses or cannot be reached, are an answer here: why not.)
        let result;
        try { result = await send(adviceUrl, JSON.stringify({selection: lists(selection), language, again: Boolean(again)})); }
        catch (error) { return {status: "failed", error: error.message}; }
        if (result.status === "done" && Array.isArray(result.options)) return {...result, options: result.options.filter(item => item && item.selection).map(item => ({...item, selection: lists(item.selection)}))};
        return {status: "failed", error: String(result.error || "The agent gave no advice.")};
      },
      async known() {
        try {
          const response = await fetcher(adviceUrl, {method: "GET", credentials: "same-origin", mode: "same-origin", redirect: "error", headers: {Accept: "application/json"}});
          const result = response.ok ? await response.json() : null;
          if (result && result.status === "done" && Array.isArray(result.options)) return {...result, options: result.options.filter(item => item && item.selection).map(item => ({...item, selection: lists(item.selection)}))};
          return {status: result && result.status === "running" ? "running" : "none"};
        } catch { return {status: "none"}; }
      },
    };
  }

  return {selectionPayload, fingerprint, portalURL, progressLines, canControl, createClient, statusLabels, pauseReasons, repairReasons, phaseLabels, mount,
    createAgent, sameSelection};
});
