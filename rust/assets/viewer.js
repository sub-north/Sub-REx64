// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

(function () {
  "use strict";
  const payload = JSON.parse(document.getElementById("nanolize-data").textContent);
  const original = payload.plan, verification = payload.verification;
  const explicitScope = original.scope_policy === "explicit";
  const engine = globalThis.NanolizePlanner;
  const tokenBudget = engine.usesTokens(original), unit = engine.sizeUnit(original);
  const mappedSize = value => tokenBudget ? value.tokens : value.lines;
  const capabilityCount = original.capabilities.length;
  const graphView = globalThis.NanolizeUnderstandingGraph;
  const understanding = original.understanding ?? original.manifest?.understanding;  // where the planner reads it too
  // The relationship view, its summary and the submit gate are on when the plan has a structure block
  // (understanding-graph.js blockState): never by a provider's name. A block written by an earlier
  // version is reported and not drawn.
  const blockState = graphView ? graphView.blockState(understanding) : "none";
  const hasUnderstanding = blockState === "current";
  const relationships = hasUnderstanding ? graphView.relations(original.capabilities, understanding) : [];
  // Where the references are (file, line, symbol), the hint pairs and the unindexed files: what this review's
  // own service tells its page on its owner's machine (understanding-graph.js loadDetails), or null. A public
  // page, a report and a page opened from a file never have it, and then no example is offered.
  let structureDetails = null;
  // The scope check of the selection this page opened with, in classes and counts (public_view); null when
  // the plan carries none. Its findings (files, lines, names) are the service's to tell, like the places.
  const scopeChecked = graphView && !payload.report ? graphView.scopeCheck(original) : null;
  // The list of what the selection breaks shows its first rows, the ones that weigh most; a person opens the rest.
  const SCOPE_ROWS = 20;
  let allScopeRows = false;
  const openFindings = new Set();  // the classes of the scope check whose findings a person has opened
  // What the plan keeps as the original's and what this edition will not include, for the selection as it is
  // (planner.js keptView; renderKept reads it again with every choice): the section before the Submit, and
  // what a card and the inspector say of a capability. null for a plan with none of it.
  let keptNow = null;
  let ownListOpen = false;         // whether a person opened the page's own list where it is offered closed
  let viewMode = "tree";
  let relationshipMode = "selected";
  const displayNodes = globalThis.NanolizeFunctionTree.buildNodes(original.capabilities);
  const nodes = new Map(displayNodes.map(node => [node.id, node]));
  const selectionId = id => nodes.get(id)?.owner || id;
  const progressive = globalThis.NanolizeProgressiveGraph;
  const semanticZoom = globalThis.NanolizeSemanticZoom;
  const hierarchy = progressive.createIndex(displayNodes);
  let includeDetails = false, scopeFocus = "", scopePage = 0, showAll = false;
  const initialExpanded = hierarchy.roots.length === 1 &&
    hierarchy.children.get(hierarchy.roots[0]).some(id => !nodes.get(id).detail) ? [hierarchy.roots[0]] : [];
  const expanded = new Set(initialExpanded);
  let currentFrame;
  const children = new Map();
  for (const node of nodes.values()) {
    const parent = node.parent === undefined ? null : node.parent;
    if (!children.has(parent)) children.set(parent, []);
    children.get(parent).push(node.id);
  }
  let requested = {
    mode: original.mode || "rewrite",
    scopePolicy: original.scope_policy || null,
    retainPercent: original.retain_percent,
    locked: [...(original.locked || [])], excluded: [...(original.excluded || [])],
    // The capabilities this page's reader keeps as the original's code (a selection's ``carried``): none until one is ticked.
    carried: []
  };
  /* The plan as the review holds it once it is made again with those capabilities kept (planner.js keeping): their
     files under the manifest's carry as the owner's choice, and out of the sizes on both sides. Everything that
     counts or names kept code reads this plan; the capabilities themselves, their checks and their relations
     are ``original``'s, which keeping does not change. Made once for each choice. */
  let keptPlan = {key: "", plan: original};
  function planned(carried = requested.carried) {
    const key = [...(carried || [])].sort(engine.compare).join("\n");
    if (keptPlan.key !== key) keptPlan = {key, plan: engine.keeping(original, carried || [])};
    return keptPlan.plan;
  }
  // Which capabilities the reader may keep so: one with a file left for an author to write (planner.js canKeep).
  const keepable = engine.canKeep(original);
  let current, activeId = original.capabilities[0] && original.capabilities[0].id;
  let executionController;
  let filter = "all", search = "", toastTimer;
  let checkedSelection, checkedBudget, matchingVerification = false;
  const stageCache = new Map();
  const coreProtected = engine.graph(original).keepClosure(
    original.capabilities.filter(node => node.required).map(node => node.id)
  );
  /* The capabilities the host listed as not in this edition because nothing on this machine can verify them (the
     manifest's dropped_capabilities, as the plan's view or the review's data passes them). A review that can be
     changed opens with them unticked, whatever selection its plan was made with, and a preset leaves them
     unticked: before, a review opened with "All features" had them ticked, and its reader was asked to untick
     each by hand. Whoever ticks one again selects it like any other capability. Never one the core needs. */
  const notInEdition = !explicitScope || payload.report ? [] : [...new Set(
    [original.dropped_capabilities, payload.dropped, (original.manifest || {}).dropped_capabilities]
      .flatMap(list => Array.isArray(list) ? list : []).map(entry => entry && entry.capability)
      .filter(id => typeof id === "string" && !coreProtected.has(id) && original.capabilities.some(node => node.id === id)))];
  const leftOut = excluded => [...new Set([...excluded, ...notInEdition])];
  requested.excluded = leftOut(requested.excluded);
  const $ = id => document.getElementById(id);
  const whole = value => Number.isSafeInteger(value) && value > 0;
  const count = number => Number(number).toLocaleString("en-US");
  const percent = value => Number(value).toLocaleString("en-US", {maximumFractionDigits: 1});
  const equal = (a, b) => JSON.stringify([...a].sort(engine.compare)) === JSON.stringify([...b].sort(engine.compare));
  function element(tag, attrs = {}, text) {
    const result = document.createElement(tag);
    for (const [key, value] of Object.entries(attrs)) result.setAttribute(key, value);
    if (text !== undefined) result.textContent = text;
    return result;
  }
  function badge(text, color) { return element("span", {class: "pill" + (color ? " pill-" + color : "")}, text); }
  // The ways the agent suggests, as the chat panel shows them ([card, selection]), and what marks the one the page shows now.
  let waysShown = [], refreshWays = () => {};
  function mountChat() {
    // The review page's chat (review_chat.py). The agent may return a complete new selection, which is
    // applied at once through update(), so the planner's dependency and foundation rules still hold.
    const MAX_TEXT = 20000;  // review_chat.py's Unicode code-point limit
    const MAX_BODY = 1024 * 1024;  // execution_server.py's complete request limit
    const encoder = new TextEncoder();
    const history = [];
    const log = element("div", {class: "chat-log", "aria-live": "polite"});
    const input = element("textarea", {id: "chat-input", rows: "3", "aria-label": "Message to the agent",
      placeholder: "Ask a question, or say what to keep…"});
    const send = element("button", {type: "button", id: "chat-send", class: "button button-primary"}, "Send");
    const actions = element("div", {class: "chat-actions"});
    const keys = element("span");  // a narrow panel breaks this line only after the "·"
    keys.append(element("span", {}, "Enter to send ·"), " ", element("span", {}, "Shift+Enter for a new line"));
    actions.append(keys, send);
    const panel = element("section", {class: "panel chat-panel", "aria-labelledby": "chat-heading"});
    /* The agent's advice (review_chat.advise, through execution.js createAgent): a switch above the conversation
       asks the review's agent for a few whole selections, each for a use it names: what to rewrite, what to leave
       out and what to keep as the original's. Each is a card with its use, when to take it, what it does and what
       it keeps; a click puts it in the place of the selection on the page, through update() like a tick, and the
       one the page shows is marked. What the agent advised is kept with the review: a page opened again gets it
       back, without a run, when the switch is on. */
    const client = globalThis.NanolizeCapabilityExecution.createAgent ? globalThis.NanolizeCapabilityExecution.createAgent({fetch: (...args) => fetch(...args)}) : null;
    const flip = element("input", {type: "checkbox", id: "advice-switch", class: "advice-box", role: "switch"});
    const flipLabel = element("label", {class: "advice-switch", for: "advice-switch"});
    flipLabel.append(flip, element("i", {class: "advice-knob"}), element("span", {}, "Suggest ways to choose"));
    const again = element("button", {type: "button", class: "advice-again", hidden: ""}, "Ask again");
    const adviceHead = element("div", {class: "advice-head"}), adviceNote = element("p", {class: "advice-note", "aria-live": "polite"});
    const adviceList = element("div", {class: "advice-ways", role: "group", "aria-label": "The agent’s advice"});
    adviceHead.append(flipLabel, again);
    let advised = null, advising = false, adviceStarted = 0, adviceTick = 0;
    const waitingWords = () => "The agent is reading the repository… " + Math.round((Date.now() - adviceStarted) / 1000) + " s";
    /* Capabilities the service did not keep as the original's although the agent listed them (review_chat: unkept):
       their files name code that the selection drops, and kept code is never edited. In a few words, and in a sentence. */
    const unkeptWords = listed => {
      const items = (Array.isArray(listed) ? listed : []).filter(item => item && nodes.has(item.capability));
      if (!items.length) return null;
      const named = id => (nodes.get(id) || {}).label || id, some = ids => { const all = (ids || []).map(named); return all.slice(0, 3).join(", ") + (all.length > 3 ? " and " + (all.length - 3) + " more" : ""); };
      return {short: "Not kept as the original’s: " + items.map(item => named(item.capability)).join(", "),
        why: items.map(item => named(item.capability) + " names code of " + (some(item.names) || "what this selection drops")).join("; ")
          + ". Kept code is never edited, so its files would name files that are not there: an author rewrites it for this selection instead."};
    };
    function showAdvice() {
      again.hidden = !(flip.checked && advised && !advising);
      flip.disabled = advising;
      adviceList.replaceChildren();
      waysShown = [];
      if (advising) { adviceNote.textContent = waitingWords(); return; }
      if (!flip.checked) { adviceNote.textContent = advised ? "" : "The agent reads the repository and suggests a few ways to choose, each for a use: what to rewrite, what to leave out, and what to keep as the original’s."; return; }
      if (!advised) return;
      adviceNote.textContent = "";
      const now = selectionPayload();
      for (const option of advised.options) {
        const counts = ["Selects " + count(option.kept) + " of " + count(option.of), typeof option.share === "number" ? percent(option.share) + "% of the code" : "",
          option.held ? count(option.held) + " kept" : ""].filter(Boolean).join(" · ");
        const card = element("button", {type: "button", class: "advice-way", "aria-pressed": String(globalThis.NanolizeCapabilityExecution.sameSelection(option.selection, now))});
        card.append(element("strong", {}, option.title), element("span", {class: "advice-when"}, option.when),
          element("span", {class: "advice-summary"}, option.summary), element("small", {class: option.held ? "has-kept" : ""}, counts));
        // What the service took out of what this way keeps as the original's: its files name code the way drops.
        const off = unkeptWords(option.unkept);
        if (off) card.append(element("small", {class: "advice-unkept", title: off.why}, off.short));
        card.addEventListener("click", () => {
          if (applySelection(option.selection, "“" + option.title + "” is selected. Adjust it on the map before Submit.")) refreshWays();
        });
        adviceList.append(card);
        waysShown.push([card, option.selection]);
      }
    }
    async function advise(more) {
      if (!client || advising) return;
      advising = true; adviceStarted = Date.now(); adviceTick = setInterval(() => { if (advising) adviceNote.textContent = waitingWords(); }, 1000);
      showAdvice();
      const answer = await client.advice({locked: requested.locked, excluded: requested.excluded, carried: requested.carried}, "en", more);
      clearInterval(adviceTick); advising = false;
      if (answer.status === "done") advised = answer;
      showAdvice();
      if (answer.status !== "done") adviceNote.textContent = answer.error;
    }
    flip.addEventListener("change", () => { if (flip.checked && !advised) advise(false); else showAdvice(); });
    again.addEventListener("click", () => advise(true));
    refreshWays = () => { const now = selectionPayload(); for (const [card, selection] of waysShown) card.setAttribute("aria-pressed", String(globalThis.NanolizeCapabilityExecution.sameSelection(selection, now))); };
    // (Nothing is asked until the switch is on: the service then gives what its agent advised last, or asks it.)
    panel.append(element("div", {class: "section-kicker"}, "ASK THE AGENT"), element("h2", {id: "chat-heading"}, "Chat"),
      element("p", {class: "chat-hint"}, "Ask about the code, or tell the agent which capabilities to keep. It updates the selection on this page; nothing runs until you click Submit & start."),
      ...(client ? [adviceHead, adviceNote, adviceList] : []), log, input, actions);
    showAdvice();
    // The side column's panels move to a row above the tree; the chat takes their column.
    const grid = document.querySelector(".editor-grid");
    const side = grid.querySelector(".side-column");
    side.classList.add("as-row");
    grid.before(side);
    grid.classList.add("has-chat");
    grid.append(panel);
    // The chat sits beside the tree, below the first screen: the preset row at the top points to it.
    const lead = document.querySelector(".scope-presets p");
    if (lead) {
      const jump = element("button", {type: "button", class: "chat-jump"}, "ask the agent");
      jump.addEventListener("click", () => {
        panel.scrollIntoView({behavior: "smooth", block: "start"});
        input.focus({preventScroll: true});
      });
      lead.append(" Or ", jump, " to explain the code and choose with you.");
    }
    // Until the first message, the log offers ways to begin; one click writes the question, Send asks it.
    const starters = element("div", {class: "chat-starters"});
    starters.append(element("span", {}, "Not sure where to start? Try:"));
    for (const text of ["What does this repository do?", "Which capabilities are the largest?", "Keep only what the core needs."]) {
      const starter = element("button", {type: "button"}, text);
      starter.addEventListener("click", () => { if (!input.value.trim()) input.value = text; input.focus(); });  // a draft stays
      starters.append(starter);
    }
    log.append(starters);
    // An agent run takes from seconds to minutes: the wait counts up, for the eye only (the log is a
    // live region, and a count that changed each second would be read out each second).
    const waited = element("span", {"aria-hidden": "true"});
    if (!scopeFocus) frameTree();  // Chat changes the viewport width after the initial graph render.
    const pending = element("p", {class: "chat-message chat-pending"}, "Thinking…");
    pending.append(waited);
    let asked = 0, ticking = 0;
    const tick = () => {
      const seconds = Math.round((Date.now() - asked) / 1000);
      waited.textContent = seconds < 5 ? "" : " " + seconds + " s";
    };
    const say = (role, text, first) => {
      pending.remove();
      starters.remove();
      const item = element("p", {class: "chat-message chat-" + role}, text);
      log.append(item);
      // Show the new message from its first line (first: a refusal notice preceding the answer).
      const bounds = log.getBoundingClientRect();
      const top = bounds.bottom > 0 ? Math.max(0, bounds.top) : bounds.top;
      log.scrollTop += (first || item).getBoundingClientRect().top - top - 10;
      return item;
    };
    input.addEventListener("keydown", event => {
      if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) { event.preventDefault(); send.click(); }
    });
    send.addEventListener("click", async () => {
      const text = input.value.trim();
      if (!text || send.disabled) return;
      if ([...text].length > MAX_TEXT) {
        say("note", "Please shorten your message to 20,000 characters or fewer.");
        return;
      }
      const sent = {locked: requested.locked, excluded: requested.excluded, carried: requested.carried};
      const focused = scopeFocus ? selectionId(activeId) : null;
      const question = {role: "user", text};
      const messages = [...history.slice(-199), question];  // review_chat.py reads at most 200
      let body = JSON.stringify({messages, selection: sent, focused});
      while (encoder.encode(body).length > MAX_BODY) {
        if (messages.length === 1) {
          say("note", "The message and current selection are too large to send. Please shorten the message or reduce the selection.");
          return;
        }
        messages.shift();
        body = JSON.stringify({messages, selection: sent, focused});
      }
      history.push(question); say("user", text); input.value = "";
      if (document.activeElement === send) input.focus();
      asked = Date.now(); tick(); ticking = setInterval(tick, 1000);
      send.disabled = true; log.append(pending); log.scrollTop = log.scrollHeight;
      try {
        const response = await fetch("/api/chat", {method: "POST", credentials: "same-origin", mode: "same-origin",
          redirect: "error", headers: {"Content-Type": "application/json", Accept: "application/json"},
          body});
        const result = await response.json();
        if (!response.ok || result.error) throw new Error(result.error || "The chat request failed");
        const view = result.view || null;  // an empty string is a model's way of naming no place
        const tree = $("capability-tree");
        const navigating = pointers.size > 0 || safariPinch || pendingCamera || performance.now() < panningUntil;
        // A graph of no size is not on screen (the run dashboard is showing another stage). Fitted to
        // that frame the map would shrink to nothing, and stay so when the person comes back.
        const unseen = !(tree.clientWidth > 0 && tree.clientHeight > 0);
        const answer = {role: "assistant", text: result.reply};
        history.push(answer);
        let shown, applied = false, feedback = "";
        // (An answer that says nothing of what is kept as the original's leaves that as it is.)
        const kept = result.selection && Array.isArray(result.selection.carried) ? result.selection.carried.filter(id => keepable.has(id)) : sent.carried;
        if (result.selection && !(equal(new Set(result.selection.locked), new Set(sent.locked)) &&
            equal(new Set(result.selection.excluded), new Set(sent.excluded)) && equal(new Set(kept), new Set(sent.carried)))) {
          const next = {...requested, locked: result.selection.locked, excluded: result.selection.excluded, carried: kept};
          let refused = "";
          // The answer was worked out from the selection that was sent; clicks made on the page since then win.
          if (!equal(requested.locked, sent.locked) || !equal(requested.excluded, sent.excluded) || !equal(requested.carried, sent.carried)) refused = "the selection was changed on the page while the agent was thinking. Ask again if you still want the change.";
          else try { replan(next); } catch (error) { refused = error.message; }
          if (refused) {
            shown = say("note", "Not applied: " + refused);
            // Reserve room in history for the refusal; the displayed answer stays complete.
            const note = "\n[The page did not apply this selection: " + [...refused].slice(0, 1000).join("") + "]";
            feedback += note;
          } else {
            applied = update({locked: next.locked, excluded: next.excluded, carried: next.carried}, "The agent changed your selection. Confirm or adjust it in the chat.");
          }
        }
        // What the service took out of what the answer keeps as the original's is said, to the person and to the agent's next turn.
        const off = unkeptWords(result.unkept);
        if (off) {
          const note = say("note", off.short + ". " + off.why, shown);
          shown ||= note;
          feedback += "\n[The page did not keep these as the original's: " + [...off.why].slice(0, 600).join("") + "]";
        }
        const unknownView = view != null && view !== "overview" && !nodes.has(view);
        if (unknownView) {
          const note = say("note", "Could not show " + view + " on the graph.", shown);
          shown ||= note;
        } else if (view != null && (navigating || unseen)) {
          const note = say("note", unseen ? "View unchanged: the graph was not on screen. Ask again to see it."
            : "View unchanged: you are navigating the graph. Ask again when you are ready.", shown);
          shown ||= note;
          feedback += unseen ? "\n[The page did not move the graph because it was not on screen.]"
            : "\n[The page did not move the graph because the person was navigating it.]";
        }
        if (feedback) answer.text = [...answer.text].slice(0, MAX_TEXT - [...feedback].length).join("") + feedback;
        say("assistant", result.reply, shown);
        // What the page now keeps, by its own count, stays in the conversation below the agent's words.
        if (applied) log.append(element("p", {class: "chat-applied"},
          "Selection updated · " + $("kept-value").textContent + " " + $("total-value").textContent.trim() + " capabilities selected"));
        if (view === "overview" && !navigating && !unseen) focusScope("");
        else if (view != null && !unknownView && !navigating && !unseen) {
          focusScope(view);
          const own = treeGeometry?.nodes.find(node => node.id === view);
          if (own) {
            const fit = box => Math.min(1, (tree.clientWidth - 40) / box.width, (tree.clientHeight - 40) / box.height);
            // The target with its direct children in the middle, while they all fit at a zoom that
            // can be read (a dozen children fitted into one frame are a few pixels each). Else as far
            // out as can be read, around the target itself; one larger than the frame from its top left.
            const boxes = treeGeometry.nodes.filter(node => node.id === view || nodes.get(node.id)?.parent === view);
            const x = Math.min(...boxes.map(box => box.x)), y = Math.min(...boxes.map(box => box.y));
            const family = {x, y, width: Math.max(...boxes.map(box => box.x + box.width)) - x,
              height: Math.max(...boxes.map(box => box.y + box.height)) - y};
            const target = fit(family) < READABLE_ZOOM ? own : family, zoom = Math.max(READABLE_ZOOM, fit(family));
            const place = (start, size, room) => size * zoom <= room - 40 ? room / 2 - (start + size / 2) * zoom : 20 - start * zoom;
            applyCamera({zoom, x: place(target.x, target.width, tree.clientWidth), y: place(target.y, target.height, tree.clientHeight)});
            levelZoom = treeZoom;
          }
        }
      } catch (error) {
        history.pop(); say("note", error.message);  // an unanswered message is not sent again
        if (!input.value) input.value = text;
      } finally {
        clearInterval(ticking); pending.remove(); send.disabled = false;
      }
    });
  }
  function message(text) {
    $("toast").textContent = text;
    $("toast").hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { $("toast").hidden = true; }, 5000);
  }
  function verifiedSelection() {
    if (!verification) return false;
    if (checkedSelection === current.selection && checkedBudget === requested.retainPercent) return matchingVerification;
    checkedSelection = current.selection; checkedBudget = requested.retainPercent;
    matchingVerification = Boolean(equal(current.selection.kept, original.selection.kept) &&
      equal(current.selection.retained_files, original.selection.retained_files) &&
      requested.retainPercent === original.retain_percent &&
      requested.mode === (original.mode || "rewrite") &&
      requested.scopePolicy === (original.scope_policy || null) &&
      equal(requested.locked, original.locked || []) && equal(requested.excluded, original.excluded || []));
    return matchingVerification;
  }
  function mappedChecks(id) {
    return current.checks.retained.filter(check => (check.capabilities || []).includes(id));
  }
  function capabilityStatus(node) {
    if (node.detail) {
      const ownerStatus = capabilityStatus(nodes.get(node.owner));
      return {...ownerStatus, text: "Module: " + ownerStatus.text};
    }
    if (!current.selection.kept.includes(node.id)) return {text: "Dropped", color: "", code: "out_of_scope"};
    if (verifiedSelection()) {
      const result = (verification.capability_results || []).find(item => item.id === node.id);
      if (result) {
        const statuses = {
          passed: ["Passed mapped checks", "green"], regressed: ["Regression", "red"],
          unverified: ["Unverified", "amber"], out_of_scope: ["Dropped", ""]
        };
        const display = statuses[result.status] || ["Unverified", "amber"];
        // Passing checks are not coverage: a leaf without a valid test says so.
        const leaves = verification.leaf_coverage || {};
        const gap = (leaves.missing || []).includes(node.id) ? " · no valid leaf test"
          : (leaves.exempted || []).includes(node.id) ? " · exempted from a valid leaf test" : "";
        return {text: display[0] + gap, color: gap && display[1] === "green" ? "amber" : display[1], code: result.status};
      }
    }
    if (!(node.files || []).length) return {text: "Workflow group", color: "", code: "group"};
    if (!mappedChecks(node.id).length) return {text: "No mapped check", color: "amber", code: "unverified"};
    return {text: "Checks mapped · not run", color: "", code: "not_run"};
  }
  function update(options, explanation) {
    if (!explicitScope) { message("This historical plan is read-only. Generate a current graph review to choose a new scope."); return false; }
    const next = {...requested, ...options};
    try {
      const planned = replan(next);
      const unchangedScope = current && !verification &&
        ((explicitScope && Object.keys(options).every(key => key === "retainPercent")) ||
         (current.steps === planned.steps && current.selection.step === planned.selection.step));
      requested = next;
      current = planned;
      if (unchangedScope) renderSummary(); else render();
      if (explanation) message(explanation);
      return true;
    } catch (error) {
      message(error.message);
      render();
      return false;
    }
  }
  function replan(options) {
    const carried = [...(options.carried || [])].sort(engine.compare), plan = planned(carried);
    const key = JSON.stringify([options.mode, options.scopePolicy, [...options.locked].sort(engine.compare), [...options.excluded].sort(engine.compare), carried]);
    if (!stageCache.has(key)) {
      if (stageCache.size >= 4) stageCache.delete(stageCache.keys().next().value);
      stageCache.set(key, engine.buildStages(plan, options.locked, options.excluded, options.mode, options.scopePolicy));
    }
    return engine.planCapabilities(plan, options, stageCache.get(key));
  }
  /* Kept as the original's by this page's reader. ``keptByReader(id)``: of the functional members under a
     capability that the selection keeps and that can be kept so, whether all of them are (``on``), some
     (``some``), and whether there is any (``can``). ``keepOriginal(id, on)`` ticks or unticks all of them. */
  function keptByReader(id) {
    const selected = new Set(current.selection.kept), mine = hierarchy.members(id).filter(member => selected.has(member) && keepable.has(member));
    const on = mine.filter(member => requested.carried.includes(member)).length;
    return {can: mine.length > 0, on: mine.length > 0 && on === mine.length, some: on > 0 && on < mine.length, members: mine};
  }
  function keepOriginal(id, on) {
    if (!explicitScope || payload.report) return;
    const mine = new Set(keptByReader(id).members), carried = requested.carried.filter(member => !mine.has(member));
    const label = nodes.get(id).label;
    update({carried: on ? [...carried, ...mine] : carried}, on
      ? "“" + label + "” is kept as the original’s: no author rewrites it, and it counts on neither side of the size figure."
      : "“" + label + "” is rewritten again.");
  }
  function pin(id) {
    if (!explicitScope) return;
    const locked = new Set(requested.locked);
    if (locked.has(id)) {
      locked.delete(id);
      update({locked: [...locked]}, "Pin removed. This capability stays selected until you explicitly exclude it.");
      return;
    }
    locked.add(id);
    const graph = engine.graph(original);
    const protectedNodes = graph.keepClosure([...coreProtected, ...locked]);
    const excluded = requested.excluded.filter(exclusion =>
      ![...graph.removeClosure([exclusion])].some(item => protectedNodes.has(item))
    );
    update({locked: [...locked], excluded}, "Pinned “" + nodes.get(id).label + "” with its required dependencies.");
  }
  function groupSummary(id) {
    return progressive.summarize(planned(), hierarchy, id, current.selection.kept, requested.locked);
  }
  function chooseGroup(id, keep) {
    if (!explicitScope || payload.report) return;
    try {
      const next = progressive.selectGroup(original, hierarchy, requested, id, keep, engine);
      const protectedCount = next.protectedCount;
      let explanation = (keep ? "Selected " : "Removed optional features from ") + "“" + nodes.get(id).label + "”.";
      if (!keep && protectedCount) explanation += " " + protectedCount + " core or pinned capabilities remain selected.";
      if (next.affectedOutside.length) explanation += " Dependency rules also change " + next.affectedOutside.length + " capabilities outside this group.";
      const before = new Set(current.selection.kept);
      if (!update({locked: next.locked, excluded: next.excluded}, explanation) || keep || !hasUnderstanding) return;
      // Said at once: what is still kept and references what was just left out (the list above the tree has each).
      const kept = new Set(current.selection.kept);
      const pointing = new Set(graphView.brokenReferences(relationships, kept)
        .filter(row => before.has(row.target)).map(row => row.source));
      if (pointing.size) message(explanation + " " + pointing.size + (pointing.size === 1 ? " kept capability still references" : " kept capabilities still reference") +
        " what was left out; the list above the tree names " + (pointing.size === 1 ? "it." : "them."));
    } catch (error) { message(error.message); render(); }
  }
  function childModules(id) {
    return (children.get(id) || []).filter(child => !nodes.get(child).detail);
  }
  function canDrill(id) { return (children.get(id) || []).length > 0; }
  function rememberNode(id) {
    // Self-contained file:// reports support the same links as hosted reviews.
    try { history.replaceState(null, "", "#node=" + encodeURIComponent(id)); } catch (_) { /* sandboxed preview */ }
  }
  function revealAncestors(id) {
    for (const ancestor of hierarchy.ancestors(id)) expanded.add(ancestor);
  }
  function focusScope(id = "") {
    if (id) {
      if (!nodes.has(id)) return;
      revealAncestors(id); if (canDrill(id)) expanded.add(id);
      scopeFocus = id; inspect(id); return;
    }
    expanded.clear(); initialExpanded.forEach(id => expanded.add(id));
    try { history.replaceState(null, "", location.pathname + location.search); } catch (_) { /* sandboxed preview */ }
    showAll = false; scopeFocus = ""; includeDetails = false;
    search = ""; filter = "all"; $("tree-search").value = ""; syncFilterTabs();
    $("function-focus").value = ""; $("function-depth").value = "modules";
    needsTreeFit = true; renderTree(); renderDetails();
  }
  function toggleBranch(id) {
    if (!canDrill(id)) { inspect(id); return; }
    const before = treeGeometry?.nodes.find(node => node.id === id), previous = camera();
    revealAncestors(id);
    search = ""; filter = "all"; $("tree-search").value = ""; syncFilterTabs();
    if (expanded.has(id)) expanded.delete(id); else expanded.add(id);
    activeId = id; scopeFocus = id; showAll = false; rememberNode(id);
    renderTree(); renderDetails();
    const after = treeGeometry?.nodes.find(node => node.id === id);
    if (before && after) applyCamera({...previous,
      x: previous.x + (before.x - after.x) * previous.zoom,
      y: previous.y + (before.y - after.y) * previous.zoom});
  }
  function inspect(id) {
    if (!nodes.has(id)) return;
    activeId = id; scopeFocus = id; revealAncestors(id); rememberNode(id);
    search = ""; filter = "all"; $("tree-search").value = ""; syncFilterTabs();
    $("function-focus").value = selectionId(id);
    renderTree(); renderDetails(); revealTreeNode(id);
  }
  // The frame the page opens with: nothing searched or filtered, no branch opened or closed since.
  function isOverview() {
    return !search && filter === "all" && expanded.size === initialExpanded.length &&
      initialExpanded.every(id => expanded.has(id));
  }
  function navigationFrame() {
    return progressive.expandedFrame(hierarchy, {expanded, search, filter,
      kept: current.selection.kept, focusId: scopeFocus});
  }
  function renderNavigation(frame) {
    const trail = $("scope-breadcrumbs"); trail.replaceChildren();
    const overview = element("button", {type: "button", "data-scope-id": ""}, "Overview");
    overview.addEventListener("click", () => focusScope("")); trail.append(overview);
    for (const id of frame.breadcrumbs) {
      const button = element("button", {type: "button", "data-scope-id": id}, nodes.get(id).label);
      button.addEventListener("click", () => focusScope(id));
      trail.append(element("span", {"aria-hidden": "true"}, "/"), button);
    }
    const last = trail.querySelector("button:last-child");
    if (last) last.setAttribute("aria-current", "location");
    const atOverview = isOverview();
    $("scope-back").disabled = !scopeFocus;
    $("scope-overview").disabled = atOverview && !scopeFocus;
    $("scope-pagination").hidden = true;
    $("scope-description").textContent = search
      ? "Search reveals matching paths. Your open branches and scope choices are preserved."
      : payload.report ? "Click a node to expand or collapse its branch and inspect recorded evidence. Scope is read-only."
      : "Click a node to expand or collapse its branch. Use checkboxes to choose your scope.";
    $("semantic-depth").textContent = atOverview ? "Overview" : expanded.size + " open branches";
  }

  let treeGeometry, treeZoom = 1, treeOffset = {x: 0, y: 0}, needsTreeFit = true;
  let levelZoom = 1, cameraFrame = 0, pendingCamera, semanticTransition = false;
  let gestureTarget = null, gestureEndTimer, suppressClickUntil = 0, panningUntil = 0;
  const READABLE_ZOOM = .65;  // below it the map draws its overview form: a label on each card and no more
  // The overview form's label is 20 px high where a card's is 14: it can be read as far out as a
  // card's label at READABLE_ZOOM. Further out, nothing on the map can.
  const LEGIBLE_ZOOM = READABLE_ZOOM * 14 / 20;
  const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
  const projectId = "$project";
  const svgNS = "http://www.w3.org/2000/svg";
  function svgElement(tag, attrs = {}) {
    const result = document.createElementNS(svgNS, tag);
    for (const [key, value] of Object.entries(attrs)) result.setAttribute(key, value);
    return result;
  }
  function camera() {
    const viewport = $("capability-tree");
    return {x: treeOffset.x - viewport.scrollLeft, y: treeOffset.y - viewport.scrollTop, zoom: treeZoom};
  }
  function applyCamera(value) {
    const viewport = $("capability-tree"), surface = viewport.querySelector(".tree-surface");
    if (!surface || !treeGeometry) return;
    treeZoom = Math.max(.005, Math.min(3, value.zoom));
    // Padding lets the camera retain a cursor anchor even when a map is smaller
    // than its viewport. Native scroll still supplies accessible panning.
    const padX = viewport.clientWidth, padY = viewport.clientHeight;
    const innerWidth = Math.max(viewport.clientWidth, treeGeometry.width * treeZoom);
    const width = innerWidth + padX * 2, height = Math.max(viewport.clientHeight, treeGeometry.height * treeZoom) + padY * 2;
    treeOffset = {x: padX + (innerWidth - treeGeometry.width * treeZoom) / 2, y: padY};
    surface.style.width = width + "px"; surface.style.height = height + "px";
    surface.firstElementChild.style.transform = `translate(${treeOffset.x}px, ${treeOffset.y}px) scale(${treeZoom})`;
    $("zoom-level").textContent = (treeZoom < .1 ? Math.round(treeZoom * 1000) / 10 : Math.round(treeZoom * 100)) + "%";
    viewport.scrollLeft = treeOffset.x - value.x;
    viewport.scrollTop = treeOffset.y - value.y;
    viewport.style.setProperty("--map-scale", treeZoom);
    viewport.classList.toggle("is-map-overview", treeZoom < READABLE_ZOOM);
  }
  function stopCameraMotion() {
    cancelAnimationFrame(cameraFrame); cameraFrame = 0; pendingCamera = null;
  }

  function fitCamera() {
    const viewport = $("capability-tree");
    const widthFit = Math.min(1, (viewport.clientWidth - 40) / treeGeometry.width);
    const fullFit = Math.min(widthFit, (viewport.clientHeight - 40) / treeGeometry.height);
    const zoom = Math.max(.005, fullFit);
    return {zoom, x: (viewport.clientWidth - treeGeometry.width * zoom) / 2, y: 20};
  }
  function fitTree() {
    if (!treeGeometry) return;
    stopCameraMotion(); applyCamera(fitCamera()); levelZoom = treeZoom;
  }
  // How the map frames its nodes on its own. A frame the person asked for (a search, a filter,
  // every branch) is shown whole, as Fit frame shows any. The frame the page opens with, and the
  // overview returns to, is shown whole only while that can be read: fitted whole, a real report's
  // first frame (a root over ten groups) opened at 28% on a desktop and at 9% on a phone, with
  // labels 7 and 2 px high. Such a frame opens on its root at a zoom that can be read
  // (semanticZoom.openingCamera); Fit frame and the key 0 still show it whole.
  function frameTree() {
    if (!treeGeometry) return;
    const viewport = $("capability-tree"), whole = fitCamera();
    stopCameraMotion();
    applyCamera(!isOverview() ? whole : semanticZoom.openingCamera(whole, {frame: treeGeometry, first: treeGeometry.nodes[0],
      viewport: {width: viewport.clientWidth, height: viewport.clientHeight}, legible: LEGIBLE_ZOOM, readable: READABLE_ZOOM}));
    levelZoom = treeZoom;
  }
  function animateZoom() {
    cameraFrame = 0;
    if (!pendingCamera || semanticTransition) return;
    const previous = camera(), next = pendingCamera;
    const near = Math.abs(previous.zoom - next.zoom) < .0008 && Math.abs(previous.x - next.x) + Math.abs(previous.y - next.y) < 1;
    applyCamera(near || reducedMotion.matches ? next : semanticZoom.interpolateCamera(previous, next, .12));
    // Native scroll coordinates may be rounded or clamped. Finish with the
    // requested camera rather than running an endless subpixel easing tail.
    const actual = camera(), stalled = Math.abs(previous.zoom - next.zoom) < .0008 &&
      Math.abs(actual.x - previous.x) + Math.abs(actual.y - previous.y) < .01;
    if (stalled && !near) applyCamera(next);
    if (pendingCamera && !semanticTransition && !near && !stalled && !reducedMotion.matches) cameraFrame = requestAnimationFrame(animateZoom);
    else pendingCamera = null;
  }
  function gestureZoom(logScale, point) {
    if (!treeGeometry || !logScale) return;
    clearTimeout(gestureEndTimer); $("capability-tree").classList.add("is-gesture-active");
    gestureEndTimer = setTimeout(() => $("capability-tree").classList.remove("is-gesture-active"), 400);
    const start = pendingCamera || camera();
    pendingCamera = semanticZoom.anchoredCamera(start, start.zoom * Math.exp(logScale), point);
    if (!cameraFrame) cameraFrame = requestAnimationFrame(animateZoom);
  }
  function revealTreeNode(id) {
    const box = treeGeometry && treeGeometry.nodes.find(item => item.id === id);
    if (!box) return;
    const viewport = $("capability-tree"), left = box.x * treeZoom + treeOffset.x,
      top = box.y * treeZoom + treeOffset.y;
    if (left < viewport.scrollLeft || left + box.width * treeZoom > viewport.scrollLeft + viewport.clientWidth)
      viewport.scrollLeft = left + box.width * treeZoom / 2 - viewport.clientWidth / 2;
    if (top < viewport.scrollTop || top + box.height * treeZoom > viewport.scrollTop + viewport.clientHeight)
      viewport.scrollTop = top + box.height * treeZoom / 2 - viewport.clientHeight / 2;
  }
  function renderTree() {
    const viewport = $("capability-tree"), previousCamera = treeGeometry ? camera() : null;
    stopCameraMotion();
    const horizontal = viewMode === "tree";
    viewport.classList.toggle("horizontal-tree", horizontal);
    $("fit-tree").textContent = "Fit frame";
    $("tree-navigation-help").textContent = "Click to expand · Scroll / pinch to zoom · Drag to pan · 0 to fit";
    const focusKey = document.activeElement && document.activeElement.dataset.focusKey;
    const selected = new Set(current.selection.kept);
    currentFrame = navigationFrame(); scopePage = currentFrame.page;
    renderNavigation(currentFrame);
    const visible = new Set(currentFrame.ids);
    const matching = new Set(currentFrame.levelIds);
    const filtered = Boolean(search || filter !== "all");
    const frameRoots = currentFrame.ids.filter(id => !visible.has(nodes.get(id).parent));
    const hasProjectRoot = horizontal && !currentFrame.contextId && frameRoots.length > 1;
    const items = hasProjectRoot ? [{id: projectId, parent: null}] : [];
    for (const id of currentFrame.ids) {
      const parent = nodes.get(id).parent;
      items.push({id, parent: visible.has(parent) ? parent : hasProjectRoot ? projectId : null});
    }
    if (!currentFrame.ids.length || filtered && !currentFrame.total) {
      viewport.replaceChildren(element("p", {class: "empty-tree"}, "No capabilities match this view."));
      $("tree-map-summary").textContent = "No matching capabilities";
      treeGeometry = undefined;
      return;
    }
    const frameRelations = progressive.projectRelations(hierarchy, currentFrame.ids, relationships);
    for (const item of items) {
      if (item.parent && item.parent !== projectId && !frameRelations.some(edge => edge.source === item.parent && edge.target === item.id && edge.kind === "hierarchy"))
        frameRelations.push({source: item.parent, target: item.id, kind: "hierarchy", evidence: "manifest", count: 1});
    }
    treeGeometry = viewMode === "graph"
      ? graphView.layoutGraph(items.filter(item => item.id !== projectId).map(item => ({...nodes.get(item.id), parent: item.parent})), frameRelations,
          {nodeWidth: 254, nodeHeight: payload.report ? 220 : 176, columns: 3})
      : globalThis.NanolizeTreeLayout.layoutBranchingTree(items, {nodeWidth: 254, nodeHeight: payload.report ? 220 : 176});
    viewport.classList.toggle("relationship-graph", viewMode === "graph");
    const surface = element("div", {class: "tree-surface"}), stage = element("div", {class: "tree-stage"});
    stage.style.width = treeGeometry.width + "px"; stage.style.height = treeGeometry.height + "px";
    const connectors = svgElement("svg", {class: "tree-connectors", width: treeGeometry.width,
      height: treeGeometry.height, "aria-hidden": "true"});
    const activePath = new Set([activeId]);
    let ancestor = nodes.get(activeId) && nodes.get(activeId).parent;
    while (ancestor !== null && ancestor !== undefined) {
      activePath.add(ancestor); ancestor = nodes.get(ancestor).parent;
    }
    activePath.add(projectId);
    if (viewMode === "graph") {
      const definitions = svgElement("defs");
      for (const kind of ["hierarchy", "depends_on", "related", "tested_by"]) {
        const marker = svgElement("marker", {id: "arrow-" + kind, viewBox: "0 0 10 10",
          refX: 9, refY: 5, markerWidth: 7, markerHeight: 7, orient: "auto-start-reverse"});
        marker.append(svgElement("path", {d: "M 0 1 L 9 5 L 0 9 z", class: "relationship-marker " + kind}));
        definitions.append(marker);
      }
      connectors.append(definitions);
    }
    const visibleLinks = viewMode === "graph"
      ? graphView.visibleRelations(treeGeometry.links, relationshipMode, selectionId(activeId))
      : treeGeometry.links;
    for (const link of visibleLinks) {
      const kept = selected.has(selectionId(link.target));
      if (viewMode === "graph") {
        const kind = link.advisory ? "related" : link.kind;
        // Kept code that references a capability the selection leaves out: of this line's own pairs, any one.
        // Not on a report, whose scope nobody chooses any more.
        const broken = !payload.report && link.kind === "related" && whole(link.references) &&
          (link.members || [link]).some(pair => selected.has(pair.source) && !selected.has(pair.target));
        const path = svgElement("path", {d: link.path, class: "relationship-edge edge-" + kind +
          (broken ? " is-broken" : !kept || !selected.has(link.source) ? " is-removed" : "") +
          ([link.source, link.target].includes(selectionId(activeId)) ? " is-active" : "") +
          (link.advisory ? " is-advisory" : ""), "marker-end": "url(#arrow-" + kind + ")",
          "data-source": link.source, "data-target": link.target, "data-kind": link.kind,
          "data-evidence": graphView.evidenceSummary(link)});
        path.append(svgElement("title"));
        path.firstElementChild.textContent = nodes.get(link.source).label + " → " + nodes.get(link.target).label +
          " · " + (link.advisory ? "Suggested dependency, not a selection constraint" : kind.replaceAll("_", " ")) +
          (graphView.countSummary(link) ? " · " + graphView.countSummary(link) : "") +
          (graphView.originSummary(link) ? " · " + graphView.originSummary(link) : "") +
          " · " + graphView.evidenceSummary(link) + (link.count > 1 ? " · " + link.count + " capability pairs" : "") +
          (broken ? " · Kept code references a capability outside the selection" : "") +
          (link.aggregated ? " · Group summary; expand branches for exact endpoints" : "");
        if (link.references) path.setAttribute("data-references", link.references);
        connectors.append(path);
      } else connectors.append(svgElement("path", {d: link.path, class: "tree-link" +
        (!kept ? " is-removed" : activePath.has(link.source) && activePath.has(link.target) ? " is-active" : ""),
        "data-source": link.source, "data-target": link.target}));
    }
    const positions = new Map(treeGeometry.nodes.map(node => [node.id, node]));
    const active = positions.get(activeId);
    for (const id of viewMode === "tree" ? (nodes.get(activeId) || {}).depends_on || [] : []) {
      const target = positions.get(id);
      if (!active || !target || nodes.get(activeId).parent === id) continue;
      const direction = target.x >= active.x ? 1 : -1;
      const startX = active.x + (direction > 0 ? active.width : 0), endX = target.x + (direction > 0 ? 0 : target.width);
      const startY = active.y + active.height / 2, endY = target.y + target.height / 2;
      const bend = Math.max(50, Math.abs(endX - startX) / 2);
      connectors.append(svgElement("path", {class: "dependency-edge", "data-source": activeId, "data-target": id,
        d: `M ${startX} ${startY} C ${startX + direction * bend} ${startY}, ${endX - direction * bend} ${endY}, ${endX} ${endY}`}));
    }
    stage.append(connectors);
    for (const position of treeGeometry.nodes) {
      const id = position.id;
      const item = element("div", {class: "tree-item" + (id === projectId ? " project-node" : ""),
        ...(id === projectId ? {} : {"data-capability-id": id, "data-node-kind": nodes.get(id).detail ? "function" : "module", role: "group", "aria-label": nodes.get(id).label})});
      Object.assign(item.style, {left: position.x + "px", top: position.y + "px",
        width: position.width + "px", height: position.height + "px"});
      if (id === projectId) {
        item.append(element("span", {class: "project-kicker"}, "PROJECT SCOPE"),
          element("span", {class: "project-title"}, original.name || "Capability map"),
          element("span", {class: "project-meta"}, current.selection.kept.length + " / " + capabilityCount + " capabilities retained"));
        stage.append(item); continue;
      }
      const node = nodes.get(id), kept = selected.has(selectionId(id)), pinned = requested.locked.includes(id);
      const summaryState = node.detail ? null : groupSummary(id);
      const isGroup = Boolean(summaryState && summaryState.descendantCount);
      const anyKept = node.detail ? kept : summaryState.kept > 0;
      // Kept as the original's, all of it (this page's reader chose so, or the run's settings do): the card says so
      // in place of the word for a capability an author rewrites, in the color of kept code.
      const readerKeeps = !node.detail && anyKept ? keptByReader(id) : null;
      const wholeKept = Boolean(readerKeeps) && (readerKeeps.on || (tokenBudget && summaryState.carriedFiles > 0 && mappedSize(summaryState) === 0));
      const row = element("div", {class: "node-row" + (node.detail ? " function-node" : "") + (anyKept ? "" : " is-removed") +
        (wholeKept ? " kept-original-node" : "") +
        (summaryState?.indeterminate ? " is-mixed" : "") +
        (position.parent === null && kept ? " root-capability" : "") +
        ((viewMode === "graph" ? selectionId(activeId) : activeId) === id ? " inspected" : "") + (matching.has(id) ? "" : " is-context"), "data-capability-id": id});
      const top = element("div", {class: "node-top"});
      const checkbox = element("input", {type: "checkbox", class: "node-check", "aria-label": "Keep " + node.label,
        "data-focus-key": id + ":keep"});
      checkbox.checked = summaryState?.checked ?? kept;
      checkbox.indeterminate = Boolean(summaryState?.indeterminate);
      checkbox.setAttribute("aria-checked", checkbox.indeterminate ? "mixed" : String(checkbox.checked));
      checkbox.disabled = !explicitScope || Boolean(payload.report) || Boolean(summaryState && summaryState.protectedCount === summaryState.total);
      checkbox.title = isGroup ? "Choose all functional members in this group, including hidden descendants. Core and pinned capabilities stay protected." : "Select this capability";
      if (checkbox.disabled) checkbox.title = !explicitScope
        ? "Historical selection; generate a current graph review to change it" : "Foundation, pinned feature, or dependency required by another selected feature";
      checkbox.addEventListener("change", () => chooseGroup(id, checkbox.checked));
      const label = element("button", {type: "button", class: "node-label-button", "data-focus-key": id + ":inspect",
        "aria-label": "Inspect " + node.label, title: node.label});
      label.append(element("span", {class: "node-label"}, node.label));
      if (canDrill(id)) label.setAttribute("aria-expanded", String(expanded.has(id)));
      label.addEventListener("click", () => toggleBranch(id));
      if (!node.detail) top.append(checkbox);
      top.append(label); row.append(top);
      const summary = node.description || ((node.depends_on || []).length
        ? "Requires " + node.depends_on.map(dep => nodes.get(dep).label).join(", ") : "Part of the project workflow");
      row.append(element("div", {class: "node-summary", title: summary}, summary));
      if (isGroup) row.append(element("div", {class: "group-selection", "data-group-selection": id},
        summaryState.kept + " / " + summaryState.total + " selected · " + summaryState.descendantCount + " nested modules"));
      const footer = element("div", {class: "node-footer"});
      // What is kept as the original's of this capability (its own files; a group's count is its whole branch's).
      const keptHere = node.detail || !keptNow ? null : keptNow.capabilities.get(id), keptFiles = tokenBudget && summaryState?.carriedFiles || 0;
      let stateBadge;
      if (node.detail) stateBadge = badge(kept ? "Function detail" : "Dropped", kept ? "purple" : "");
      else if (summaryState?.indeterminate) stateBadge = badge("Partly selected", "amber");
      // Left out because nothing on this machine can verify it: said, where the card once read like any module its user removed.
      else if (!anyKept && keptHere?.dropped) stateBadge = badge("Not in this edition", "amber");
      else if (!anyKept) stateBadge = badge("Dropped", "");
      else if (node.required) stateBadge = badge("Foundation", "purple");
      else if (coreProtected.has(id) || summaryState?.protectedCount === summaryState?.total) stateBadge = badge("Required", "purple");
      else if (pinned) stateBadge = badge("Pinned", "purple");
      else stateBadge = badge("To rewrite", "purple");
      // (The words of a capability's state are the overview page's: to rewrite, dropped, and kept for code that
      // stays the original's.)
      if (wholeKept && !summaryState?.indeterminate) stateBadge = badge("Kept", "blue");
      const status = capabilityStatus(node);
      if (kept && status.code === "regressed") stateBadge = badge("Regression", "red");
      const metrics = element("span", {class: "node-metrics"});
      if (kept && ["passed", "regressed", "unverified"].includes(status.code)) {
        metrics.append(element("span", {class: "verification-dot " + status.color,
          title: status.text, role: "img", "aria-label": status.text}));
      }
      const sizeText = node.detail ? "Follows module" : mappedSize(summaryState) == null ? "Unmapped " + unit
        : count(mappedSize(summaryState)) + (isGroup ? " group " : " ") + (tokenBudget ? "source tokens" : "LOC");
      // A file kept as the original's is measured on neither side, so it adds no token here. Before, a capability
      // whose every file is kept read "0 source tokens" without a word; now the card says how many files are kept.
      const keptText = !keptFiles ? "" : count(keptFiles) + (keptFiles === 1 ? " file" : " files") + " kept as the original’s";
      metrics.append(element("span", {class: "node-lines" + (keptFiles ? " has-kept" : ""),
        title: node.detail ? "Follows the owning module; no independent source cost or check result" : "Mapped original source in this group; shared files count once within the group. Groups may overlap." +
          // Of the capability's own files; a group's figure is its whole branch, which the count is not about.
          (hasUnderstanding && !isGroup && graphView.indexedSummary(understanding, id) ? " " + graphView.indexedSummary(understanding, id) + "." : "") +
          (keptFiles ? " " + keptText + ", byte for byte: no author rewrites them, and they count on neither side of the size figure"
            + (keptHere?.why ? " (" + keptHere.why + ")" : "") + "." : "") +
          (keptHere?.dropped ? " Not in this edition: it cannot be verified on this machine" + (keptHere.dropped.why ? " (" + keptHere.dropped.why + ")" : "") + "." : "")},
        !keptFiles ? sizeText : mappedSize(summaryState) === 0 ? keptText : sizeText + " + " + keptText));
      footer.append(stateBadge, metrics);
      row.append(footer); item.append(row);
      if (canDrill(id)) {
        const drill = element("button", {type: "button", class: "node-drill", "data-expand-node": id,
          "aria-expanded": String(expanded.has(id)), "aria-label": (expanded.has(id) ? "Collapse " : "Expand ") + node.label,
          "data-focus-key": id + ":drill"},
          expanded.has(id) ? "− Collapse branch" : "+ Expand " + (childModules(id).length ? "modules" : "steps"));
        drill.addEventListener("click", () => toggleBranch(id)); row.append(drill);
      }
      stage.append(item);
    }
    surface.append(stage); viewport.replaceChildren(surface);
    if (needsTreeFit) {
      frameTree(); needsTreeFit = false;
      if (filtered) revealTreeNode(matching.values().next().value);
    }
    else applyCamera(previousCamera || fitCamera());
    const shown = treeGeometry.nodes.length - Number(hasProjectRoot);
    $("tree-map-summary").textContent = (search ? "Search: " + currentFrame.total + (currentFrame.total === 1 ? " match · " : " matches · ") : showAll ? "Full view: " : "Tree: ") +
      shown + " visible nodes · " + capabilityCount + " total modules" +
      (viewMode === "graph" ? " · " + visibleLinks.length + " relationship summaries" : "") +
      (payload.report ? " · Frozen scope" : " · Hidden nodes keep their choices");
    if (focusKey) {
      const replacement = [...viewport.querySelectorAll("[data-focus-key]")].find(item => item.dataset.focusKey === focusKey);
      if (replacement) replacement.focus({preventScroll: true});
    }
  }
  function syncFilterTabs() {
    for (const tab of document.querySelectorAll("[data-filter]")) {
      const active = tab.dataset.filter === filter;
      tab.classList.toggle("active", active); tab.setAttribute("aria-pressed", String(active));
    }
  }
  function syncViewMode() {
    const graph = viewMode === "graph";
    if ($("relationship-controls")) $("relationship-controls").hidden = !graph;
    for (const button of document.querySelectorAll("[data-view-mode]")) {
      const active = button.dataset.viewMode === viewMode;
      button.classList.toggle("active", active); button.setAttribute("aria-pressed", String(active));
    }
    if ($("tree-heading")) $("tree-heading").textContent = graph ? "Your functional relationship graph" : "Your capability tree";
    if ($("map-description")) $("map-description").textContent = requested.mode === "rewrite"
      ? "Choose the functional modules to reimplement; the code target never changes this scope."
      : graph
      ? "Explore the core, optional capabilities, and the connections between them."
      : "The same functional scope, arranged as a tree.";
    if ($("function-depth")) {
      $("function-depth").value = includeDetails ? "detailed" : "modules";
    }
    $("capability-tree").setAttribute("aria-label", graph ? "Interactive functional relationship graph" : "Interactive capability tree");
    const legend = $("relationship-legend");
    if (legend) {
      legend.replaceChildren();
      for (const [label, style] of graph
        ? [["Contains →", ""], ["Requires →", " graph-dependency-line"], ["Related →", " related-line"]]
        : [["Hierarchy", ""], ["Selected dependency", " dependency-line"]]) {
        legend.append(element("i", {class: "caption-line" + style}), document.createTextNode(label));
      }
    }
  }
  function changeViewMode(mode) {
    if (!hasUnderstanding || !["graph", "tree"].includes(mode) || viewMode === mode) return;
    viewMode = mode; needsTreeFit = true; syncViewMode(); renderTree();
    revealTreeNode(mode === "graph" ? selectionId(activeId) : activeId);
  }
  function renderUnderstanding() {
    const summary = $("understanding-summary"), text = graphView && graphView.blockSummary(understanding);
    if (summary && text) {
      summary.hidden = false;
      const heading = element("div", {class: "understanding-heading"}, text.heading);
      text.badges.forEach((label, position) => heading.append(badge(label, position ? "" : "purple")));
      summary.append(heading);
      for (const line of text.lines) summary.append(element("p", {}, line));
    }
    if (!hasUnderstanding) return;
    const controls = $("understanding-controls");
    if (controls) controls.hidden = false;
    if ($("relationship-filter")) $("relationship-filter").addEventListener("change", event => {
      relationshipMode = ["selected", "required", "all"].includes(event.target.value) ? event.target.value : "selected";
      renderTree();
    });
    syncViewMode();
  }
  function detailBlock(title, content) {
    const block = element("section", {class: "detail-block"});
    block.append(element("h3", {}, title), content);
    return block;
  }
  /* The inspector's button that keeps a capability (or all that stands under a group) as the original's code, or has
     it rewritten again. Disabled where nothing of it is kept in the selection, or nothing of it can be kept so
     (its files are carried already, or it maps none). */
  function keepButton(id) {
    const keeps = keptByReader(id);
    const button = element("button", {type: "button", class: "button keep-original-button" + (keeps.on ? " active" : ""), "data-scope-action": "keep-original",
      "aria-pressed": keeps.on ? "true" : keeps.some ? "mixed" : "false",
      title: "Kept as the original’s, the code stays as it is: no author rewrites it, and it counts on neither side of the size figure."},
      keeps.on ? "Rewrite again" : "Keep");
    button.disabled = !explicitScope || Boolean(payload.report) || !keeps.can;
    button.addEventListener("click", () => keepOriginal(id, !keeps.on));
    return button;
  }
  function renderDetails() {
    const node = nodes.get(activeId);
    if (!node) return;
    const owner = nodes.get(selectionId(node.id));
    const kept = current.selection.kept.includes(owner.id), status = capabilityStatus(node);
    $("detail-heading").textContent = node.label;
    $("detail-description").textContent = node.description || "Inspect this function’s purpose and dependencies.";
    $("detail-badges").replaceChildren(badge(kept ? "Selected" : "Dropped", kept ? "purple" : ""),
      badge(node.detail ? "Function detail" : "Capability module", ""), badge(status.text, status.color),
      ...(!node.detail && node.surface ? [badge(node.surface !== "external" ? "Internal"
        : node.interface_proposed === true ? "External contract (proposed)" : "External contract", "")] : []));
    const actions = $("detail-actions"); actions.replaceChildren();
    if (node.detail) {
      const back = element("button", {type: "button", class: "button"}, "Inspect owning module");
      back.addEventListener("click", () => inspect(owner.id)); actions.append(back);
    } else if (childModules(node.id).length) {
      const summary = groupSummary(node.id);
      const selectButton = element("button", {type: "button", class: "button", "data-scope-action": "select-group"}, "Select whole group");
      const removeButton = element("button", {type: "button", class: "button", "data-scope-action": "remove-group"}, "Remove optional features");
      selectButton.disabled = !explicitScope || Boolean(payload.report) || summary.checked;
      removeButton.disabled = !explicitScope || Boolean(payload.report) || !summary.kept || summary.protectedCount === summary.total;
      selectButton.addEventListener("click", () => chooseGroup(node.id, true));
      removeButton.addEventListener("click", () => chooseGroup(node.id, false));
      actions.append(selectButton, removeButton, keepButton(node.id));
    } else {
      const pinButton = element("button", {type: "button", class: "button" + (requested.locked.includes(node.id) ? " active" : "")},
        requested.locked.includes(node.id) ? "Unpin" : "Pin to keep");
      const excludeButton = element("button", {type: "button", class: "button"}, kept ? "Exclude module" : "Select module");
      pinButton.disabled = !explicitScope || Boolean(payload.report) || coreProtected.has(node.id);
      excludeButton.disabled = !explicitScope || Boolean(payload.report) || groupSummary(node.id).protectedCount > 0;
      pinButton.addEventListener("click", () => pin(node.id));
      excludeButton.addEventListener("click", () => chooseGroup(node.id, !kept));
      actions.append(pinButton, excludeButton, keepButton(node.id));
    }
    const content = $("detail-content"); content.replaceChildren();
    let why = node.detail ? "This function follows “" + owner.label + "” in the selected scope. It is not independently pruned, measured, or verified." :
      owner.required ? "Core capability. It remains selected at every budget." :
      coreProtected.has(owner.id) ? "Required by the core workflow." :
      requested.locked.includes(owner.id) ? "You pinned this module and its dependencies." :
      kept ? "Kept within the current source budget." : "Outside the selected scope.";
    if (hasUnderstanding && !node.detail) why = graphView.retentionReason(original, current.selection.kept, requested.locked, node.id);
    if (explicitScope && !node.detail && !owner.required && !coreProtected.has(owner.id) && !requested.locked.includes(owner.id) && !groupSummary(owner.id).protectedCount) why = kept
      ? "Selected for independent rewriting. The code target cannot remove this capability."
      : "Outside the selected scope. This capability will not be part of the rewrite contract.";
    if (!node.detail && kept && !owner.required && !coreProtected.has(owner.id) && !requested.locked.includes(owner.id)) {
      const consumers = original.capabilities.filter(item => current.selection.kept.includes(item.id) && (item.depends_on || []).includes(owner.id));
      if (consumers.length) why = "Necessary dependency of: " + consumers.map(item => item.label).join(", ") + ". Deselect these consumers before removing this dependency.";
    }
    content.append(detailBlock("SELECTION", element("p", {}, why)));
    // What is kept as the original's of this capability and why, and why it is not in this edition where nothing
    // here can verify it (planner.js keptView): the inspector said nothing of either.
    const about = !node.detail && keptNow ? keptNow.capabilities.get(owner.id) : null;
    if (about && about.kept) content.append(detailBlock("KEPT AS THE ORIGINAL’S", element("p", {},
      (about.kept === about.files ? (about.files === 1 ? "Its file is" : "All " + count(about.files) + " of its files are")
        : count(about.kept) + " of its " + count(about.files) + " files " + (about.kept === 1 ? "is" : "are"))
      + " kept as the original’s, byte for byte: no author rewrites " + (about.kept === 1 ? "it, and it counts" : "them, and they count")
      + " on neither side of the size figure. Reason: " + (about.why || "none recorded") + (about.note ? " (" + about.note + ")" : "") + "."
      + (kept ? "" : " The selection leaves this capability out, so nothing of it is kept."))));
    if (about && about.dropped) content.append(detailBlock("NOT IN THIS EDITION", element("p", {},
      "Left out because it cannot be verified on this machine" + (about.dropped.why ? ": " + about.dropped.why : "")
      + (about.dropped.note ? " (" + about.dropped.note + ")" : "") + ". To keep it, write untested=keep or put its path into carry=.")));
    if (!node.detail && node.surface) {
      // A graph-contract manifest: what the rewrite keeps of this capability's interface.
      const entries = node.interface || [], body = element("div");
      body.append(element("p", {}, node.surface === "external"
        ? "External. Whoever uses the project relies on these " + entries.length + " entries, and the rewrite keeps each of them. Everything behind them (files, classes, helpers) is free to change."
        : "Internal. Only its behavior is kept: its names, files and structure are the rewrite’s to decide, and it is tested through the external capabilities."));
      if (node.surface === "external" && node.interface_proposed === true) {
        // The conversion found nothing that shows which names users rely on and listed the public names
        // the modules define; whoever started the run accepted that list. Said here, so that the owner
        // can tell these entries from the ones something showed.
        body.append(element("p", {class: "contract-proposed"}, "These entries are a proposal without evidence: "
          + "the package declares no __all__, and no test, example or check in the repository uses it from outside, so "
          + "the public names its modules define were listed. Helper functions may be among them. Each entry is kept "
          + "by the rewrite and gets tests designed for it; review them against what the project documents."));
      }
      if (entries.length) {
        const list = element("ul", {class: "contract-entries"});
        for (const entry of entries) list.append(element("li", {}, entry));
        body.append(list);
      }
      content.append(detailBlock("EXTERNAL CONTRACT", body));
    }
    if (!node.detail && childModules(node.id).length) {
      const summary = groupSummary(node.id);
      content.append(detailBlock("GROUP SCOPE", element("p", {}, summary.kept + " of " + summary.total +
        " functional members selected, including hidden descendants. " + summary.protectedCount +
        " core or pinned members are protected. Browse deeper without changing these choices.")));
    }
    if (!node.detail && childModules(node.id).length) {
      const cost = groupSummary(node.id), metrics = element("dl", {class: "source-costs"});
      for (const [label, value] of [[tokenBudget ? "Group source tokens" : "Group LOC", mappedSize(cost) == null ? "Unmapped" : count(mappedSize(cost))],
        ["Mapped files", count(cost.files.length)], ["Protected members", count(cost.protectedCount)]]) {
        const item = element("div"); item.append(element("dt", {}, label), element("dd", {}, value)); metrics.append(item);
      }
      const block = detailBlock("GROUP SOURCE FOOTPRINT", metrics);
      block.append(element("p", {}, "Original mapped source across this group and all descendants, counting shared files once within the group. Groups can overlap; these figures are not predicted rewrite size or deletion savings." + (tokenBudget ? " Configuration tokens remain a global cost." : "")));
      if (tokenBudget && cost.carriedFiles) block.append(element("p", {}, count(cost.carriedFiles) + (cost.carriedFiles === 1 ? " file is" : " files are")
        + " kept as the original’s and counted in none of these figures."));
      content.append(block);
    } else if (hasUnderstanding && !node.detail) {
      const cost = graphView.sourceCost(original, node.id), metrics = element("dl", {class: "source-costs"});
      for (const [label, value] of [["Mapped " + unit, cost.mapped], ["Unique " + unit, cost.unique], ["Shared " + unit, cost.shared]]) {
        const item = element("div"); item.append(element("dt", {}, label), element("dd", {}, value == null ? "Unmapped" : count(value))); metrics.append(item);
      }
      const block = detailBlock("SOURCE FOOTPRINT", metrics);
      block.append(element("p", {}, "Unique means mapped only to this capability. Shared source counts once in the budget; these figures are not a promise of deletion savings." + (tokenBudget ? " Configuration tokens are counted globally, outside these source mappings." : "")));
      if (cost.protected) block.append(element("p", {}, count(cost.protected) + " mapped " + unit + " are protected independently."));
      if (tokenBudget && cost.carried) block.append(element("p", {}, count(cost.carried) + (cost.carried === 1 ? " file is" : " files are")
        + " kept as the original’s and counted in none of these figures."));
      content.append(block);
    }
    if (!node.detail && (node.files || []).length) {
      // The files the manifest gives this capability, as the plan lists them, and how many of them the
      // structure index holds: a file without an index entry has no relationship drawn.
      const files = [...new Set(node.files)], list = element("ul", {class: "capability-files"});
      const lacking = graphView ? graphView.unindexedFiles(structureDetails) : new Set();
      for (const file of files) list.append(element("li", {}, file + (lacking.has(file) ? " · no index entry" : "")));
      const block = detailBlock("FILES · " + count(files.length), list);
      const indexed = hasUnderstanding ? graphView.indexedSummary(understanding, node.id) : "";
      if (indexed) list.before(element("p", {class: "files-indexed"}, indexed + "."));
      content.append(block);
    }
    if (owner.depends_on?.length) {
      const list = element("ul");
      for (const id of owner.depends_on) {
        const li = element("li"), link = element("button", {type: "button", class: "dependency-link"}, "↳ " + nodes.get(id).label);
        link.addEventListener("click", () => inspect(id)); li.append(link); list.append(li);
      }
      content.append(detailBlock("REQUIRES", list));
    }
    if (!node.detail) {
      const sub = (children.get(node.id) || []).filter(id => nodes.get(id).detail);
      if (sub.length) {
        const list = element("ul");
        for (const id of sub) {
          const child = nodes.get(id), li = element("li"), link = element("button", {type: "button", class: "dependency-link"}, child.label);
          link.addEventListener("click", () => inspect(id)); li.append(link);
          if (child.detail) li.append(element("p", {}, child.description));
          list.append(li);
        }
        content.append(detailBlock("FUNCTION DETAILS · " + sub.length + " items", list));
      }
    }
    if (hasUnderstanding) {
      const related = relationships.filter(edge => [edge.source, edge.target].includes(owner.id) &&
        (["related", "tested_by"].includes(edge.kind) || edge.advisory));
      if (related.length) {
        const list = element("ul");
        for (const edge of related) {
          const outgoing = edge.source === owner.id, id = outgoing ? edge.target : edge.source;
          // The pair crosses the selection the way that breaks something: its source is kept, its target is not.
          const crossing = !payload.report && edge.kind === "related" && whole(edge.references) &&
            current.selection.kept.includes(edge.source) && !current.selection.kept.includes(edge.target);
          const item = element("li", crossing ? {class: "crosses-scope"} : {}), link = element("button", {type: "button", class: "dependency-link"}, nodes.get(id).label);
          link.addEventListener("click", () => inspect(id)); item.append(link);
          const counted = [graphView.countSummary(edge), graphView.originSummary(edge)].filter(Boolean).join(" · ");
          item.append(element("p", {}, (edge.kind === "tested_by" ? "Candidate test association"
            : edge.advisory ? "Suggested dependency" : outgoing ? "This capability references it" : "It references this capability") +
            (counted ? ": " + counted : "") + ". " + graphView.evidenceSummary(edge) +
            "; selection follows only the dependencies the manifest declares." +
            (crossing ? (outgoing ? " This capability is kept and the one it references is left out." : " That capability is kept and this one is left out.") : "")));
          const places = edge.kind === "related" ? sitesBlock(graphView.pairSites(structureDetails, edge.source, edge.target)) : null;
          if (places) item.append(places);
          list.append(item);
        }
        content.append(detailBlock("RELATED CAPABILITIES", list));
      }
      // Pairs the index only guessed at, by a name or a type and not through an import. Shown on the owner's
      // machine alone, under a heading of their own, and never counted as a relationship.
      const hints = node.detail ? [] : graphView.hintPairs(structureDetails, owner.id).filter(hint => nodes.has(hint.source) && nodes.has(hint.target));
      if (hints.length) {
        const list = element("ul");
        for (const hint of hints) {
          const outgoing = hint.source === owner.id, id = outgoing ? hint.target : hint.source;
          const item = element("li"), link = element("button", {type: "button", class: "dependency-link"}, nodes.get(id).label);
          link.addEventListener("click", () => inspect(id)); item.append(link);
          const counted = graphView.countSummary(hint);
          item.append(element("p", {}, (outgoing ? "This capability may reference it" : "It may reference this capability") +
            (counted ? ": " + counted : "") + ". Matched by a name or a type, not through an import: inferred, may be wrong."));
          const places = sitesBlock(hint, site => " · " + (site.resolved_by || "other"));
          if (places) item.append(places);
          list.append(item);
        }
        const block = detailBlock("HINTS · INFERRED, MAY BE WRONG", list);
        list.before(element("p", {}, "Never a dependency, and never a reason to keep or to refuse anything. Read the places before believing one."));
        content.append(block);
      }
    }
    const checks = mappedChecks(owner.id);
    content.append(detailBlock("VERIFICATION", element("p", {}, !kept ? "Outside scope. Retired checks do not count as passes." :
      checks.length ? "Mapped to " + checks.length + " retained check groups. Planning does not mean these checks have run." : "No retained check group is mapped to this module.")));
    // Original check groups of this module that did not stay in acceptance as the owner wrote them.
    const left = engine.leftOut(original, [owner.id], current.selection.kept);
    if (kept && left.groups) content.append(detailBlock("ORIGINAL CHECKS NOT KEPT AS WRITTEN", element("p", {}, engine.leftOutText(left))));
    const obligation = verifiedSelection() && verification.obligation_ledger?.records?.find(item => item.capability === owner.id);
    if (obligation) {
      const list = element("ul");
      list.append(element("li", {}, "Capability evidence: " + obligation.status));
      const labels = {declared_check: "Declared check", coverage: "Check coverage",
        retained_child: "Retained subcapability", adapted_scope: "Adapted check scope",
        external_contract: "Through the external contract",
        installation: "Installation", scope: "Selected scope"};
      for (const item of obligation.obligations || []) {
        const child = item.capability && nodes.get(item.capability);
        const label = item.check || (child ? child.label : labels[item.kind]) || "Declared obligation";
        list.append(element("li", {}, label + ": " + item.status));
      }
      content.append(detailBlock("VERIFICATION OBLIGATIONS", list));
    }
  }
  function renderChecks() {
    const groups = current.checks, sameScope = verifiedSelection();
    const totals = $("check-totals"); totals.replaceChildren();
    for (const [key, title] of [["retained", "Retained"], ["retired", "Retired"], ["needs_adaptation", "Need adaptation"]]) {
      const item = element("div"); item.append(element("strong", {}, groups[key].length), element("span", {}, title)); totals.append(item);
    }
    const list = $("check-list"); list.replaceChildren();
    for (const [key, label, color] of [["retained", "Retained", "purple"], ["needs_adaptation", "Adapt", "amber"], ["retired", "Retired", ""]]) {
      for (const check of groups[key]) {
        const row = element("div", {class: "check-item"}), name = element("span", {class: "check-name"}, check.name);
        name.append(element("span", {class: "check-role"}, (check.role || "original") + " check group"));
        row.append(name, badge(label, color)); list.append(row);
      }
    }
    if (!list.children.length) list.append(element("p", {class: "check-name"}, "No check groups were supplied in this manifest."));
    const note = $("verification-note"); note.replaceChildren();
    if (sameScope && verification.obligation_ledger?.summary) {
      const ledger = verification.obligation_ledger.summary;
      note.append(element("p", {class: "obligation-summary"}, "Capability evidence: " +
        count(ledger.verified || 0) + " verified · " + count(ledger.failed || 0) + " failed · " +
        count(ledger.partial || 0) + " partial · " + count(ledger.unknown || 0) + " unknown · " +
        count(ledger.retired || 0) + " outside scope. " +
        (ledger.complete ? "Declared obligations are satisfied; this is bounded evidence." : "Some declared obligations remain unresolved.")));
    }
    const leaves = sameScope && verification.leaf_coverage;
    if (leaves) {
      const total = leaves.valid.length + leaves.missing.length + leaves.exempted.length;
      note.append(element("p", {class: "leaf-coverage-summary"}, "Leaf tests: valid for " + count(leaves.valid.length) +
        " of " + count(total) + " selected leaves" + (leaves.missing.length ? " · " + count(leaves.missing.length) + " without one" : "") +
        (leaves.exempted.length ? " · " + count(leaves.exempted.length) + " owner-exempted" : "") +
        ". Passing checks alone are not coverage."));
    }
    if (sameScope && verification.tests) {
      note.append(element("strong", {}, count(verification.tests.passed || 0) + " passed · " + count(verification.tests.failed || 0) + " failed · " + count(verification.tests.not_run || 0) + " not run."));
      note.append(document.createTextNode(" Retired checks are outside scope; they are not passes."));
      if (verification.tests.fixed_baseline_failure) {
        note.append(element("p", {class: "baseline-repair-summary"},
          count(verification.tests.fixed_baseline_failure) +
          " original baseline failures repaired in the candidate; excluded from passed equivalence checks."));
      }
      if (verification.actual_size) {
        const actual = verification.actual_size;
        const outcome = verification.budget_status === "met" ? "Actual source budget met. "
          : verification.budget_status === "unmet" ? "Actual source budget not met. " : "Actual source budget unverified. ";
        note.append(element("p", {}, outcome + count(engine.budgetValue(original, actual)) + " " + (tokenBudget ? "source + configuration tokens" : "source lines") +
          " in the implementation against a " + percent(requested.retainPercent) + "% target."));
      }
    } else if (verification && !sameScope) {
      note.textContent = "Selection changed. The attached verification belongs to the original scope. Export and verify this selection separately.";
    } else if (sameScope) {
      note.textContent = "Attached verification has no check totals. Missing coverage remains unverified.";
    } else {
      note.textContent = "Planning only. Retained checks are eligible, not passed. Mixed-scope checks need adaptation; missing coverage remains unverified.";
    }
    const install = sameScope && verification.installation_evidence;
    const installationSummary = element("p", {class: "installation-summary", id: "installation-summary"});
    installationSummary.textContent = verification && !sameScope
      ? "Fresh installation: attached evidence belongs to the previous selection."
      : install ? "Fresh installation: " + install.status + " · " + count(install.checks_passed) +
        " / " + count(install.checks_total) + " checks · environment metadata " +
        (install.environment_metadata_complete ? "complete" : "incomplete") + "."
      : "Fresh installation: not run.";
    installationSummary.append(document.createTextNode(" Separate from original check-group counts."));
    note.append(installationSummary);
  }
  function renderSummary() {
    const core = [...coreProtected], kept = current.selection.kept;
    // A preset is what its button selects: every feature, or the core, without what is not in this edition.
    const without = ids => ids.filter(id => !notInEdition.includes(id));
    const everything = kept.length === capabilityCount || equal(kept, without(original.capabilities.map(node => node.id)));
    const coreOnly = equal(kept, core) || equal(kept, without(core));
    const label = coreOnly ? "Core features" : everything ? "All features" : "Custom selection";
    $("scope-selection-label").textContent = label;
    for (const preset of ["core", "all"]) {
      const button = $("scope-" + preset);
      button.disabled = !explicitScope || Boolean(payload.report);
      button.setAttribute("aria-pressed", String(preset === "core" ? coreOnly : everything));
    }
    const selection = current.selection, baseline = planned().baseline;
    const rewriting = requested.mode === "rewrite";
    const attached = verifiedSelection();
    const actual = attached && verification.actual_size;
    const displayed = actual || selection;
    $("source-stat-label").textContent = actual ? "Actual code retained" : "Code simplification";
    $("retained-value").textContent = actual ? percent(actual.retained_percent) : "Automatic";
    $("retained-value").classList.toggle("automatic-value", !actual);
    $("retained-value").nextElementSibling.hidden = !actual;
    $("target-badge").textContent = "Functionality first";
    $("line-summary").textContent = actual
      ? count(engine.budgetValue(original, actual)) + " of " + count(engine.budgetValue(original, baseline)) + " " + unit
      : "Choose features; the agent simplifies their implementation.";
    $("estimate-summary").textContent = actual ? "Measured after rewriting. Behavior is evaluated separately." : "Repairs may add code to preserve the selected behavior.";
    if (tokenBudget && !original.size_measurement.complete) $("estimate-summary").textContent += " Incomplete measurement: token values are observed subtotals, not a verified budget.";
    if (tokenBudget) $("estimate-summary").textContent += " Deterministic code-size tokens, not model usage. " + count(baseline.configuration_tokens) + " original configuration tokens remain in every scope estimate; " + count(displayed.source_lines) + " source lines are informational.";
    $("estimate-summary").hidden = !tokenBudget && !actual && !rewriting;
    $("kept-value").textContent = selection.kept.length;
    $("total-value").textContent = "/ " + capabilityCount;
    $("removed-summary").textContent = selection.removed.length + " outside scope · " + coreProtected.size + " required by the core";
    $("check-value").textContent = current.checks.retained.length;
    const state = $("check-state");
    state.className = "pill";
    state.textContent = attached ? "Results attached" : verification ? "Scope changed" : "Not run";
    if (attached) state.classList.add("pill-purple");
    $("check-summary").textContent = current.unverified_capabilities.length
      ? current.unverified_capabilities.length + " kept capabilities have no retained mapped checks."
      : "Selection and verification are separate.";
    for (const [id, value] of [["all-count", capabilityCount], ["kept-count", selection.kept.length], ["removed-count", selection.removed.length]]) $(id).textContent = value;
    $("workflow-heading").textContent = explicitScope ? "Select capabilities and rewrite" : "Historical scope record";
    $("workflow-description").textContent = explicitScope
      ? "Choose which capabilities to keep. A fresh implementing agent automatically rewrites the selected scope; it may read the original's source of the capabilities it works on and never sees a test. Passing behavior takes priority over code size."
      : "This saved plan uses an earlier planning policy and is read-only. Generate a current graph review before starting a new rewrite.";
    for (const id of ["reset-button", "export-button"]) $(id).disabled = !explicitScope;
    $("map-description").textContent = rewriting
      ? "Choose the functional modules to reimplement; the code target never changes this scope."
      : hasUnderstanding && viewMode === "graph" ? "Explore the core, optional capabilities, and the connections between them."
      : "From the core workflow to every optional branch.";
    const unreachable = current.status === "budget_unreachable";

    const notices = [];
    if (!explicitScope) notices.push("Historical plan: scope and evidence are displayed unchanged. Regenerate the review to choose a scope for graph rewriting.");
    if (blockState === "earlier") notices.push("The structure information of this plan was written by an earlier version of nanolize and is not shown. To see how the capabilities relate, remove that block from the manifest, bind the manifest to a structure index and plan it again.");
    // Said before anything is submitted: what the conversion took out of acceptance in this scope.
    const left = engine.leftOut(original, selection.kept, selection.kept);
    if (left.groups) {
      const labels = [...new Set(left.capabilities.map(id => (original.capabilities.find(node => node.id === id) || {label: id}).label))];
      notices.push(engine.leftOutText(left) + (labels.length ? " Modules: " + labels.join(", ") + "." : ""));
    }
    if (original.complete === false) notices.push(tokenBudget ? "The token inventory is incomplete. Displayed source + configuration tokens are observed subtotals, not a verified budget." : "The inventory is incomplete. This budget is an estimate over the captured source only.");
    if (unreachable) notices.push("The requested " + percent(requested.retainPercent) + "% source budget is below the minimum for this scope.");
    if (verification && !attached) notices.push("Scope changed: attached verification no longer applies to this selection.");
    if (actual && verification.budget_status === "unmet") notices.push("Initial size target exceeded: " + percent(actual.retained_percent) + "% remains against a " + percent(requested.retainPercent) + "% target. Functional repairs may require more code.");
    if (actual && (verification.budget_status === "unverified" || !actual.complete)) notices.push("Actual source size or budget is unverified; review the attached verification limitations.");
    $("plan-notice").textContent = notices.join(" ");
    $("plan-notice").hidden = !notices.length;
    renderKept();
    renderScopeReferences();
    if (executionController) executionController.selectionChanged();
    refreshWays();
  }
  /* What the plan keeps as the original's, what else it could keep, and what this edition will not include,
     said before anything is submitted (planner.js keptView, for the selection as it is): a row for each group
     of kept files with its files, tokens, share of the source and reason; a row for each candidate with the
     text to type; the percent the whole repository can shrink to at most; and a row for each
     capability that is left out because nothing on this machine can verify it. Before, the page knew a kept
     file only as one that costs nothing, and nothing told a capability nobody could verify from one its user
     removed. A plan with none of these has no section. */
  function renderKept() {
    const section = $("kept-original");
    keptNow = engine.keptView(planned(), current.selection.kept, payload, current.selection, requested.retainPercent);
    if (!section) return;
    section.replaceChildren();
    section.hidden = !keptNow;
    if (!keptNow) return;
    const label = id => nodes.has(id) ? nodes.get(id).label : id;
    const sized = entry => [entry.files != null ? count(entry.files) + (entry.files === 1 ? " file" : " files") : "",
      entry.tokens != null ? count(entry.tokens) + " tokens" : "", entry.share != null ? percent(entry.share) + "% of the source" : ""].filter(Boolean);
    const row = (kind, title, what, why, attrs = {}) => {
      const item = element("li", {"data-row": kind, ...attrs});
      item.append(element("strong", {}, title), element("span", {class: "kept-what"}, what));
      if (why) item.append(element("span", {class: "kept-why"}, why));
      return item;
    };
    const list = element("ul", {class: "kept-rows"}), total = keptNow.total;
    // (Files no record gives a reason for have no group to name: their row says how many, and that no reason is on record.)
    for (const group of keptNow.rows) list.append(row("kept", "Kept", [group.group === "unstated" ? "" : group.label, ...sized(group)].filter(Boolean).join(" · "),
      "Reason: " + (group.why || "none recorded") + (group.capabilities.length ? " · " + group.capabilities.map(label).join(", ") : ""), {"data-group": group.group}));
    // All of it in one row where there is more than one group, or no group has its files (a plan that only counts them).
    if (total.files && keptNow.rows.length !== 1) list.append(row("kept", "Kept", [keptNow.rows.length ? "all of it" : "", ...sized(total)].filter(Boolean).join(" · "),
      "No author rewrites these files, and they count on neither side of the size figure a job reports.", {"data-group": "all"}));
    for (const candidate of keptNow.candidates.slice(0, 20)) list.append(row("candidate", "Candidate, not kept",
      [candidate.kind, candidate.paths.slice(0, 3).join(", ") + (candidate.paths.length + candidate.pathsLeftOut > 3
        ? ", +" + (candidate.paths.length - Math.min(3, candidate.paths.length) + candidate.pathsLeftOut) + " more" : ""), ...sized(candidate)].filter(Boolean).join(" · "),
      ["To keep it, write " + candidate.type, candidate.hint,
        candidate.dropped.length ? "as the settings are, this edition will not include " + candidate.dropped.map(label).join(", ") : ""].filter(Boolean).join(" · "),
      {"data-by-rule": String(candidate.byRule)}));
    if (keptNow.candidates.length > 20) list.append(row("candidate", "Candidate, not kept", "+" + (keptNow.candidates.length - 20) + " more", ""));
    // What the kept files mean for the whole repository, which the size figure a job reports does not show: they
    // stay whatever is rewritten, and count on both sides.
    // The base is this selection (the run page's "Whole repository" is of the whole original): said in the label.
    if (keptNow.floor != null) list.append(row("whole", "Whole repository (of this selection)", "can shrink to " + percent(keptNow.floor) + "% at most",
      "The kept files stay as they are and count on both sides: they are " + percent(keptNow.floor) + "% of what this selection holds of the original."
        + (keptNow.atTarget != null ? " With the rewritten part at its target of " + percent(keptNow.target) + "%, the repository comes to " + percent(keptNow.atTarget) + "%." : "")));
    // The kept files that go with capabilities this selection leaves out: on the keep list, and in no candidate.
    if (keptNow.leftOut) list.append(row("left", "Kept files this selection leaves out", sized(keptNow.leftOut).join(" · "),
      "They belong to capabilities that are not selected, so no candidate holds them and they count nowhere. Select the capability to keep them."));
    // What the host listed as not in this edition and the selection keeps (ticked here, or needed by a capability that stays).
    if (keptNow.stillSelected.length) list.append(row("selected", "Listed as not in this edition, but selected", keptNow.stillSelected.map(label).join(", "),
      "Nothing on this machine can verify " + (keptNow.stillSelected.length === 1 ? "it" : "them") + ", and the selection keeps "
        + (keptNow.stillSelected.length === 1 ? "it" : "them") + ": in this edition, and the job settles " + (keptNow.stillSelected.length === 1 ? "it" : "them") + " when its freeze ends."));
    for (const gone of keptNow.dropped) list.append(row("dropped", "Not in this edition", [label(gone.id), ...sized(gone)].join(" · "),
      "It cannot be verified on this machine" + (gone.why ? ": " + gone.why : "") + (gone.note ? " (" + gone.note + ")" : "")
        + ". To keep it, write untested=keep or put its path into carry=."
        + (notInEdition.includes(gone.id) ? " It is unticked here; tick it in the tree to include it in this edition all the same." : ""),
      {"data-capability": gone.id}));
    const parts = [total.files ? "kept as the original’s" : "", keptNow.candidates.length ? "candidates to keep" : "", keptNow.dropped.length ? "not in this edition" : ""].filter(Boolean).join(", ");
    section.append(element("h2", {}, parts.charAt(0).toUpperCase() + parts.slice(1)),
      element("p", {}, "A file kept as the original’s goes into every candidate byte for byte: no author rewrites it, and neither side of the size figure a job reports counts it."
        + " A capability that is not in this edition is left out like one you deselect, and its code is not counted as made smaller."), list);
  }
  // The places of a relationship as a list a person opens: "file:line kind -> file (symbol)". ``entry`` is
  // {total, sites}; ``suffix`` adds to a line (how a hint was matched). The lines are made when the list is
  // opened: a page draws its lists again with every choice, and most of them are never opened.
  function sitesBlock(entry, suffix = () => "") {
    if (!entry || !entry.total) return null;
    const block = element("details", {class: "relation-sites"});
    block.append(element("summary", {}, count(entry.total) + (entry.total === 1 ? " place" : " places")));
    block.addEventListener("toggle", () => {
      if (block.children.length > 1) return;  // made once
      if (entry.sites.length) {
        const list = element("ul");
        for (const site of entry.sites) list.append(element("li", {}, graphView.siteLine(site) + suffix(site)));
        block.append(list);
      }
      const rest = graphView.restOfPlaces(structureDetails, entry);
      if (rest) block.append(element("p", {}, rest));
    });
    return block;
  }
  // The findings of one class of the scope check, as a list a person opens (made then, like the places). The
  // section is drawn again with every choice: a list that was open stays open (openFindings).
  function findingsBlock(name) {
    const found = graphView.scopeFindings(structureDetails, name, id => nodes.has(id) ? nodes.get(id).label : id);
    if (!found) return null;
    const block = element("details", {class: "relation-sites scope-findings"});
    // Of the uses, how many are guarded: those hold no submission back, and are listed after the others.
    block.append(element("summary", {}, count(found.count) + (found.count === 1 ? " finding" : " findings") +
      (found.guarded ? ", " + (found.guarded === found.count ? (found.count === 1 ? "guarded" : "all guarded") : count(found.guarded) + " of them guarded") : "")));
    const fill = () => {
      if (block.children.length > 1) return;  // made once
      for (const entry of found.entries) {
        const finding = element("div", {class: "scope-finding"});
        if (entry.title) finding.append(element("p", {class: "scope-finding-title"}, entry.title));
        if (entry.lines.length) {
          const list = element("ul");
          for (const line of entry.lines) list.append(element("li", {}, line));
          finding.append(list);
        }
        // A record lists the first places of a finding and counts them all: the rest are counted, not listed.
        if (entry.more) finding.append(element("p", {}, count(entry.more) + " more " + (entry.more === 1 ? "is" : "are") + " counted and not listed."));
        block.append(finding);
      }
      if (found.rest) block.append(element("p", {}, count(found.rest) + (found.rest === 1 ? " more finding is" : " more findings are") + " in the review's own record of the check."));
    };
    block.addEventListener("toggle", () => {
      if (block.open) { openFindings.add(name); fill(); } else openFindings.delete(name);
    });
    if (openFindings.has(name)) { block.open = true; fill(); }
    return block;
  }
  // The scope check, in the page's section for what a selection breaks: its classes with their counts and a
  // sentence each. It is of the selection the page opened with; ``opening`` says whether that is still chosen.
  function scopeCheckBlock(check, opening, ownList) {
    const text = graphView.scopeSummary(check), block = element("div", {class: "scope-check"});
    block.append(element("h2", {}, text.heading));
    for (const line of text.lines) block.append(element("p", {}, line));
    if (!opening) block.append(element("p", {class: "scope-check-stale"}, "You changed the selection. The check is of the selection this page opened with; " +
      "a submission makes it again for what it sends." + (ownList ? " The list after it is the page's own, from the structure index's counts, for the selection as it is now." : "")));
    if (text.rows.length) {
      const list = element("ul", {class: "scope-classes"});
      for (const row of text.rows) {
        const item = element("li", {"data-class": row.name});
        item.append(element("strong", {}, row.label + ". "), row.sentence);
        if (row.blocks) item.append(" ", element("span", {class: "scope-blocks" + (check.mode === "block" ? " is-blocking" : "")}, row.blocks));
        // After what the switch does with the pairs that count: the pairs the class counts apart (guarded ones).
        if (row.apart) item.append(" ", row.apart);
        const findings = findingsBlock(row.name);
        if (findings) item.append(findings);
        list.append(item);
      }
      block.append(list);
    }
    if (text.quiet) block.append(element("p", {class: "scope-quiet"}, text.quiet));
    // After what was found and what was not: what no finding and no "nothing found" of this check can say.
    if (text.limit) block.append(element("p", {class: "scope-limit"}, text.limit));
    return block;
  }
  // What the selection breaks, in the page's own list: the kept capabilities whose code references a
  // capability the selection leaves out, from the block's relations. Display only: the selection is what
  // the planner computed, and this list changes nothing of it.
  // ``folded``: the scope check above says the same of the same selection, so the list is offered closed, for
  // the capabilities it names (a page without the check's findings has no other word of which they are).
  function ownReferencesBlock(rows, folded) {
    const block = element(folded ? "details" : "div", {class: "scope-own"});
    const sources = new Set(rows.map(row => row.source)).size, targets = new Set(rows.map(row => row.target)).size;
    if (folded) {
      block.append(element("summary", {}, "By capability, from the structure index's counts: " + count(sources) +
        (sources === 1 ? " kept capability references " : " kept capabilities reference ") + count(targets) + " left out"));
      block.open = ownListOpen;
      block.addEventListener("toggle", () => { ownListOpen = block.open; });
    }
    block.append(element("h2", {}, "Kept code references what this selection leaves out"),
      element("p", {}, count(sources) + (sources === 1 ? " kept capability references " : " kept capabilities reference ") +
        count(targets) + (targets === 1 ? " capability" : " capabilities") + " outside the selection, by the structure index. " +
        "The manifest declares none of these as a dependency, so the selection did not follow them: either the target belongs " +
        "in the scope, or the kept code has to do without it. References written in ordinary files come first; one written in " +
        "a package's __init__.py is listed after them."));
    const list = element("ul");
    for (const row of allScopeRows ? rows : rows.slice(0, SCOPE_ROWS)) {
      const item = element("li", {"data-source": row.source, "data-target": row.target, "data-ordinary": row.ordinary});
      const from = element("button", {type: "button", class: "dependency-link"}, nodes.get(row.source).label);
      const to = element("button", {type: "button", class: "dependency-link"}, nodes.get(row.target).label);
      from.addEventListener("click", () => inspect(row.source)); to.addEventListener("click", () => inspect(row.target));
      item.append(from, " (kept) references ", to, " (left out): " + graphView.brokenText(row) + ".");
      const places = sitesBlock(graphView.pairSites(structureDetails, row.source, row.target));
      if (places) item.append(places);
      list.append(item);
    }
    block.append(list);
    if (rows.length > SCOPE_ROWS) {
      const rest = element("p", {class: "scope-references-rest"}, allScopeRows ? "All " + count(rows.length) + " pairs are listed. "
        : "The first " + SCOPE_ROWS + " of " + count(rows.length) + " pairs are listed, those with the most references in ordinary files. ");
      const toggle = element("button", {type: "button", class: "text-button"}, allScopeRows ? "Show the first " + SCOPE_ROWS : "Show all " + count(rows.length));
      toggle.addEventListener("click", () => { allScopeRows = !allScopeRows; renderScopeReferences(); });
      rest.append(toggle); block.append(rest);
    }
    return block;
  }
  // The page's section for what a selection breaks. Two things can say it. The scope check (a review that
  // asked for it carries its classes and counts) is made from the import table and the index, file by file,
  // and it is what a submission is held to: while the selection is the one it was made for, its classes
  // stand here and the page's own list does not repeat them in other numbers beside them (it is left out
  // where the check's findings name the files, and offered closed where they did not come). The page's own
  // list is made from the block's counts for the selection as it is now: it stands when there is no check,
  // when the check could not be made or was made without the index, and as soon as the selection is another
  // one than the check's.
  function renderScopeReferences() {
    const section = $("scope-references");
    if (!section) return;
    const rows = hasUnderstanding && !payload.report ? graphView.brokenReferences(relationships, current.selection.kept) : [];
    const opening = equal(current.selection.kept, original.selection.kept);
    // The check says what the list says while it is of the chosen selection and was made with the index (one
    // made from the import table alone does not stand in for a list made from the index)...
    const said = Boolean(scopeChecked && scopeChecked.status === "checked" && scopeChecked.index === "read" && opening);
    // ...and where its findings came (the review's own page on its owner's machine) they name the files and
    // the capabilities: the list has nothing to add. Elsewhere it is offered closed, for the capabilities.
    const named = said && graphView.scopeFindings(structureDetails, "kept_uses_removed") !== null;
    const ownList = rows.length > 0 && !named;
    section.replaceChildren();
    if (scopeChecked) section.append(scopeCheckBlock(scopeChecked, opening, ownList));
    if (ownList) section.append(ownReferencesBlock(rows, said));
    section.hidden = !scopeChecked && !ownList;
  }
  /* Inside the run page (its stage 02 frames this page) the page opens on the capability graph alone: the
     graph is what the scope is chosen on. The summary, the checks, the scope check, the notes and the chat
     are one click away (the button says how many notes wait there), and whatever holds a submission back
     is still said beside the Submit, which stays. A page opened by itself shows everything, as before. */
  const framed = (() => { try { return window.self !== window.top; } catch (_) { return true; } })();
  let graphOnly = false, detailToggle = null, keptPill = null;
  /* What the planning notes say of performance acceptance, where a job measures what the project declares:
     one line a claim, or one line that says the project declares none and nothing will be measured. It is the
     owner's one look, before Submit, at what will be measured, and the notes wait behind the button with the
     rest: so the button says how many claims are listed there, or that none is declared. The server sends the
     lines as planning notes like any other (performance_claims.review_notes writes them), and the page knows
     them by how they begin: a test holds these beginnings to the sentences. A review that measures every
     selected leaf, and one without the setting, has neither line, and its button is as it was. */
  const PERFORMANCE_NOTES = {claim: "Performance claim ", none: "Performance acceptance is on, and the project declares no performance"};
  function performanceNotes() {
    // Whatever is no list holds no line, and whatever is no string in one is none (a review sends a list of strings).
    const lines = (Array.isArray(original.limitations) ? original.limitations : []).filter(line => typeof line === "string");
    const claims = lines.filter(line => line.startsWith(PERFORMANCE_NOTES.claim)).length;
    return {claims, none: !claims && lines.some(line => line.startsWith(PERFORMANCE_NOTES.none))};
  }
  function syncGraphOnly() {
    if (!detailToggle) return;
    document.body.classList.toggle("graph-only", graphOnly);
    // How much the selection keeps, beside the Submit that sends it: the summary that says so is folded away.
    keptPill.hidden = !graphOnly;
    keptPill.textContent = "Selected " + $("kept-count").textContent + " of " + $("all-count").textContent;
    const notes = ["plan-notice", "scope-references"].filter(id => $(id) && !$(id).hidden).length;
    const declared = performanceNotes();
    // What the edition will not include and what is kept as the original's are said beside the Submit, in the
    // button's own words: the section that lists them is one click away with the rest.
    const left = keptNow ? keptNow.dropped.length : 0, held = keptNow ? keptNow.total.files : 0;
    const waiting = [notes ? notes + (notes === 1 ? " note" : " notes") : "",
      left ? left + " not in this edition" : "", held ? held + (held === 1 ? " file" : " files") + " kept as the original’s" : "",
      declared.claims ? declared.claims + (declared.claims === 1 ? " performance claim" : " performance claims")
        : declared.none ? "no performance declared" : ""].filter(Boolean);
    detailToggle.textContent = graphOnly ? ["Show details", ...waiting].join(" · ") : "Graph only";
    detailToggle.setAttribute("aria-pressed", String(!graphOnly));
    detailToggle.classList.toggle("has-notes", graphOnly && waiting.length > 0);
  }
  function mountGraphOnly() {
    const first = $("export-button");
    if (!framed || !first || !payload.execution || payload.report) return;
    detailToggle = element("button", {type: "button", id: "detail-toggle", class: "button"});
    // What it opens, by name: the performance claims too, where the notes list them.
    const declared = performanceNotes();
    detailToggle.title = "The selection summary, the test scope, the scope check, the planning notes"
      + (declared.claims ? " with the project's " + (declared.claims === 1 ? "performance claim" : declared.claims + " performance claims") + ","
        : declared.none ? ", which say that the project declares no performance," : "") + " and the chat";
    // The graph's panel changes its width with what stands beside it: the tree is fitted to it again.
    const refit = () => (typeof requestAnimationFrame === "function" ? requestAnimationFrame : run => run())(() => fitTree());
    detailToggle.addEventListener("click", () => { graphOnly = !graphOnly; syncGraphOnly(); refit(); });
    first.before(detailToggle);
    keptPill = element("span", {id: "kept-pill", class: "pill kept-pill"});
    keptPill.title = "Capabilities the selection keeps, of all that were mapped";
    detailToggle.before(keptPill);
    graphOnly = true;
    syncGraphOnly();
    refit();
  }
  function render() {
    const focused = document.activeElement && document.activeElement.dataset.focusKey;
    renderSummary(); renderTree(); renderDetails(); renderChecks(); syncGraphOnly();
    if (focused) {
      const replacement = [...document.querySelectorAll("[data-focus-key]")].find(item => item.dataset.focusKey === focused);
      if (replacement) replacement.focus({preventScroll: true});
    }
  }

  for (const capability of original.capabilities) {
    $("function-focus").append(element("option", {value: capability.id}, "　".repeat(capability.depth || 0) + capability.label));
  }
  $("function-depth").addEventListener("change", event => {
    includeDetails = event.target.value === "detailed";
    for (const node of displayNodes) {
      if ((children.get(node.id) || []).some(id => nodes.get(id).detail)) {
        if (includeDetails) { revealAncestors(node.id); expanded.add(node.id); }
        else expanded.delete(node.id);
      }
    }
    if (!includeDetails && nodes.get(activeId)?.detail) activeId = selectionId(activeId);
    needsTreeFit = true; renderTree(); renderDetails();
  });
  $("function-focus").addEventListener("change", event => focusScope(event.target.value));
  $("clear-function-focus").addEventListener("click", () => {
    focusScope("");
  });
  $("project-name").textContent = original.name || "Capability plan";
  $("project-goal").textContent = original.goal || "Choose the smallest complete scope for your project.";
  $("snapshot-label").textContent = original.git_head ? "Snapshot " + original.git_head.slice(0, 10) : "Local source snapshot";
  $("tree-search").addEventListener("input", event => {
    search = event.target.value.trim().toLowerCase(); scopePage = 0; needsTreeFit = true; renderTree();
  });
  for (const button of document.querySelectorAll("[data-filter]")) {
    button.addEventListener("click", () => {
      filter = button.dataset.filter; scopePage = 0;
      syncFilterTabs(); needsTreeFit = true;
      renderTree();
    });
  }
  for (const button of document.querySelectorAll("[data-view-mode]")) {
    button.addEventListener("click", () => changeViewMode(button.dataset.viewMode));
  }
  function controlZoom(direction) {
    const viewport = $("capability-tree"), box = treeGeometry?.nodes.find(node => node.id === activeId && canDrill(node.id));
    const currentCamera = camera();
    const point = box ? {x: Math.max(20, Math.min(viewport.clientWidth - 20, currentCamera.x + (box.x + box.width / 2) * treeZoom)),
      y: Math.max(20, Math.min(viewport.clientHeight - 20, currentCamera.y + (box.y + box.height / 2) * treeZoom))}
      : {x: viewport.clientWidth / 2, y: viewport.clientHeight / 2};
    gestureZoom(direction * Math.log(1.25), point);
  }
  $("zoom-in").addEventListener("click", () => controlZoom(1));
  $("zoom-out").addEventListener("click", () => controlZoom(-1));
  $("fit-tree").addEventListener("click", () => fitTree());
  $("expand-all").addEventListener("click", () => {
    showAll = true; scopeFocus = ""; scopePage = 0; includeDetails = true;
    for (const id of nodes.keys()) if (canDrill(id)) expanded.add(id);
    search = ""; filter = "all"; $("tree-search").value = ""; syncFilterTabs();
    $("function-focus").value = ""; $("function-depth").value = "detailed";
    needsTreeFit = true; renderTree();
  });
  $("collapse-all").addEventListener("click", () => focusScope(""));
  $("scope-overview").addEventListener("click", () => focusScope(""));
  $("scope-back").addEventListener("click", () => {
    const parent = nodes.get(scopeFocus)?.parent;
    if (parent) inspect(parent); else focusScope("");
  });
  const treeViewport = $("capability-tree"), pointers = new Map();
  let dragging, pinch, safariPinch;
  function pointInViewport(x, y) {
    const bounds = treeViewport.getBoundingClientRect(); return {x: x - bounds.left, y: y - bounds.top};
  }
  function pinchState() {
    const [a, b] = [...pointers.values()];
    return a && b ? {distance: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)),
      point: pointInViewport((a.x + b.x) / 2, (a.y + b.y) / 2)} : null;
  }
  treeViewport.addEventListener("pointerdown", event => {
    if (event.button !== 0) return;
    const interactive = Boolean(event.target.closest("button,input,a"));
    if (event.pointerType === "mouse" && interactive) return;
    pointers.set(event.pointerId, {x: event.clientX, y: event.clientY, type: event.pointerType});
    if (pointers.size === 2) {
      pinch = pinchState(); dragging = null; stopCameraMotion(); suppressClickUntil = performance.now() + 400;
      for (const id of pointers.keys()) treeViewport.setPointerCapture(id);
      event.preventDefault(); return;
    }
    if (pointers.size === 1) dragging = {id: event.pointerId, x: event.clientX, y: event.clientY,
      left: treeViewport.scrollLeft, top: treeViewport.scrollTop, moved: false, interactive};
  });
  treeViewport.addEventListener("pointermove", event => {
    if (!pointers.has(event.pointerId)) return;
    pointers.set(event.pointerId, {x: event.clientX, y: event.clientY, type: event.pointerType});
    if (pointers.size >= 2) {
      const next = pinchState();
      if (pinch && next) {
        event.preventDefault(); suppressClickUntil = performance.now() + 400;
        if (!semanticTransition) {
          const before = pendingCamera || camera();
          const dx = next.point.x - pinch.point.x, dy = next.point.y - pinch.point.y;
          pendingCamera = {...before, x: before.x + dx, y: before.y + dy};
          const logScale = Math.log(next.distance / pinch.distance);
          if (logScale) gestureZoom(logScale, next.point);
          else if (!cameraFrame) cameraFrame = requestAnimationFrame(animateZoom);
        }
      }
      pinch = next; return;
    }
    if (!dragging || dragging.id !== event.pointerId) return;
    const dx = event.clientX - dragging.x, dy = event.clientY - dragging.y;
    if (!dragging.moved && Math.hypot(dx, dy) < 6) return;
    if (!dragging.moved) { stopCameraMotion(); dragging.moved = true; treeViewport.setPointerCapture(event.pointerId); }
    event.preventDefault(); suppressClickUntil = performance.now() + 300;
    treeViewport.classList.add("is-dragging");
    treeViewport.scrollLeft = dragging.left - dx; treeViewport.scrollTop = dragging.top - dy;
  }, {passive: false});
  function endPointer(event) {
    pointers.delete(event.pointerId); pinch = null;
    if (dragging?.moved) suppressClickUntil = performance.now() + 300;
    dragging = null; treeViewport.classList.remove("is-dragging");
    if (treeViewport.hasPointerCapture(event.pointerId)) treeViewport.releasePointerCapture(event.pointerId);
    if (pointers.size === 1) {
      const [id, remaining] = pointers.entries().next().value;
      dragging = {id, x: remaining.x, y: remaining.y, left: treeViewport.scrollLeft, top: treeViewport.scrollTop, moved: true};
    }
  }
  treeViewport.addEventListener("pointerup", endPointer);
  treeViewport.addEventListener("pointercancel", endPointer);
  // A press that leaves the graph before it has become a drag is not captured: its release
  // elsewhere is not heard here, and it would count as held (and drag on re-entry) from then on.
  treeViewport.addEventListener("pointerleave", event => {
    if (pointers.has(event.pointerId) && !treeViewport.hasPointerCapture(event.pointerId)) endPointer(event);
  });
  treeViewport.addEventListener("lostpointercapture", event => {
    // Touch starts with implicit capture on the original card/control. Its
    // bubbling lost event is expected when we transfer capture to the canvas.
    if (event.target === treeViewport && !treeViewport.hasPointerCapture(event.pointerId) && pointers.has(event.pointerId)) endPointer(event);
  });
  treeViewport.addEventListener("click", event => {
    if (performance.now() < suppressClickUntil) { event.preventDefault(); event.stopImmediatePropagation(); }
  }, true);
  treeViewport.addEventListener("click", event => {
    if (event.target.closest("button,input,a") || performance.now() < suppressClickUntil) return;
    const id = event.target.closest("[data-capability-id]")?.dataset.capabilityId;
    if (id) toggleBranch(id);
  });
  treeViewport.addEventListener("wheel", event => {
    if (!treeGeometry) return;
    event.preventDefault();
    if (safariPinch) return;
    const intent = semanticZoom.wheelIntent(event, {width: treeViewport.clientWidth, height: treeViewport.clientHeight});
    if (intent.kind === "pan") {
      panningUntil = performance.now() + 400;  // as long as a zoom gesture counts as active after its last event
      stopCameraMotion(); treeViewport.scrollLeft += intent.x; treeViewport.scrollTop += intent.y; return;
    }
    gestureZoom(intent.logScale, pointInViewport(event.clientX, event.clientY));
  }, {passive: false});
  // Safari exposes trackpad pinch as GestureEvents rather than ctrl+wheel.
  // Ignore its duplicate wheel stream only while that canvas gesture is active.
  treeViewport.addEventListener("gesturestart", event => {
    if (!treeGeometry) return;
    event.preventDefault(); stopCameraMotion();
    safariPinch = {scale: Number(event.scale) || 1};
  }, {passive: false});
  treeViewport.addEventListener("gesturechange", event => {
    if (!safariPinch) return;
    event.preventDefault();
    const scale = Number(event.scale) || 1, point = pointInViewport(event.clientX, event.clientY);
    if (!Number.isFinite(point.x) || point.x < 0 || point.x > treeViewport.clientWidth ||
        !Number.isFinite(point.y) || point.y < 0 || point.y > treeViewport.clientHeight) {
      point.x = treeViewport.clientWidth / 2; point.y = treeViewport.clientHeight / 2;
    }
    gestureZoom(Math.log(scale / safariPinch.scale), point);
    safariPinch.scale = scale;
  }, {passive: false});
  treeViewport.addEventListener("gestureend", event => {
    if (safariPinch) event.preventDefault();
    safariPinch = null;
  }, {passive: false});
  treeViewport.addEventListener("keydown", event => {
    if (event.target !== treeViewport || event.ctrlKey || event.metaKey || event.altKey) return;
    if (["+", "=", "-", "0"].includes(event.key)) {
      event.preventDefault();
      if (event.key === "0") fitTree(); else controlZoom(event.key === "-" ? -1 : 1);
    }
  });
  const fullscreenButton = $("toggle-canvas-fullscreen"), treePanel = treeViewport.closest(".tree-panel");
  function fullscreenState() {
    const expanded = document.fullscreenElement === treePanel || treePanel?.classList.contains("is-expanded");
    if (fullscreenButton) {
      fullscreenButton.setAttribute("aria-pressed", String(expanded));
      fullscreenButton.setAttribute("aria-label", expanded ? "Exit expanded graph" : "Expand graph");
      fullscreenButton.title = expanded ? "Exit expanded graph" : "Expand graph";
    }
    document.body.classList.toggle("graph-expanded", Boolean(treePanel?.classList.contains("is-expanded")));
    requestAnimationFrame(() => { if (treeGeometry) applyCamera(camera()); });
  }
  async function toggleFullscreen() {
    if (!treePanel) return;
    try {
      if (document.fullscreenElement === treePanel) await document.exitFullscreen();
      else if (treePanel.classList.contains("is-expanded")) treePanel.classList.remove("is-expanded");
      else if (treePanel.requestFullscreen) await treePanel.requestFullscreen();
      else treePanel.classList.add("is-expanded");
    } catch (_) { treePanel.classList.toggle("is-expanded"); }
    fullscreenState();
  }
  fullscreenButton?.addEventListener("click", toggleFullscreen);
  document.addEventListener("fullscreenchange", fullscreenState);
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && treePanel?.classList.contains("is-expanded")) {
      treePanel.classList.remove("is-expanded"); fullscreenState();
    }
  });
  let resizeTimer;
  new ResizeObserver(() => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      // A Fit or navigation may have happened since the resize was queued.
      // Recompute padding around the current camera, never restore stale input.
      const currentCamera = camera(); stopCameraMotion(); applyCamera(currentCamera);
    }, 100);
  }).observe(treeViewport);
  $("reset-button").addEventListener("click", () => update({mode: original.mode || "rewrite", retainPercent: original.retain_percent,
    locked: [...(original.locked || [])], excluded: leftOut(original.excluded || []), carried: []}, "Restored the original scope choices."));
  function selectionPayload() {
    if (!explicitScope) throw new Error("Generate a current graph review before exporting a new selection");
    // (What its reader keeps as the original's, of the capabilities the selection keeps: named only where there is any.)
    const kept = new Set(current.selection.kept), carried = requested.carried.filter(id => kept.has(id)).sort(engine.compare);
    return {schema_version: 3, manifest_sha256: original.manifest_sha256,
      retain_percent: requested.retainPercent, locked: [...current.locked], excluded: [...current.excluded],
      ...(carried.length ? {carried} : {})};
  }
  for (const preset of ["core", "all"]) $("scope-" + preset).addEventListener("click", () => {
    if (!explicitScope || payload.report) return;
    const choice = engine.scopePreset(original, preset);
    update({...choice, excluded: leftOut(choice.excluded)}, (preset === "core" ? "Core features and their dependencies selected." : "All features selected.")
      + (notInEdition.length ? " " + notInEdition.length + (notInEdition.length === 1 ? " capability that cannot be verified on this machine stays" : " capabilities that cannot be verified on this machine stay")
        + " unticked (not in this edition); tick one to include it." : "")
      + " Adjust individual choices before Submit. Previous pins were cleared; foundations remain protected.");
  });
  $("export-button").addEventListener("click", () => {
    const selection = selectionPayload();
    const blob = new Blob([JSON.stringify(selection, null, 2) + "\n"], {type: "application/json"});
    const url = URL.createObjectURL(blob), link = element("a", {href: url, download: "nanolize-selection.json"});
    document.body.append(link); link.click(); link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    message("Selection exported. Use it with nanolize plan --selection nanolize-selection.json; the backend recomputes the scope.");
  });
  const notes = [...(original.warnings || []), ...(original.limitations || [])];
  if ((original.protected_files || []).length) notes.unshift(count(original.protected_files.length) + " unmapped original source files count toward the baseline; review their capability mapping before rewriting.");
  // A run goes on without a structure index (none could be built, or the manifest could not be bound to it),
  // never without saying so: a plan without a block shows the capability tree alone.
  if (blockState === "none") notes.push("This plan is not bound to a structure index: references between capabilities are not shown.");
  if (verification && verification.limitations) notes.push(...verification.limitations);
  if (notes.length) {
    $("limitations-panel").hidden = false;
    for (const note of notes) $("limitations-list").append(element("li", {}, note));
  }
  /* A whole selection put in the place of the one on the page: what the agent's answer, or one of the ways it
     proposes, names (``locked``, ``excluded`` and, where it says so, ``carried``: the capabilities kept as the
     original's; left out, what is kept so stays). It goes through update() like a click, so the planner's rules
     hold; false where they refuse it, with why in the page's message. */
  function applySelection(choice, explanation) {
    const carried = Array.isArray(choice.carried) ? choice.carried.filter(id => keepable.has(id)) : requested.carried;
    return update({locked: [...choice.locked], excluded: [...choice.excluded], carried}, explanation);
  }
  globalThis.NanolizeCapabilityView = {inspect, fitTree, activeId: () => activeId, viewMode: () => viewMode, changeViewMode,
    selection: () => selectionPayload(), applySelection,
    focus: focusScope, overview: () => focusScope(""), camera: () => ({...camera(), baseZoom: levelZoom, transitioning: semanticTransition, gestureTarget}), navigation: () => ({focusId: scopeFocus, page: scopePage,
      showAll, search, expandedIds: [...expanded], visibleIds: [...(currentFrame?.ids || [])]})};
  globalThis.NanolizeFunctionalTree = {modules: capabilityCount, functions: displayNodes.length - capabilityCount,
    allExpanded: () => showAll};
  try {
    renderUnderstanding(); syncViewMode();
    try {
      current = replan(requested);
    } catch (error) {
      // A selection that cannot leave out what the host listed opens as its plan was made.
      if (!notInEdition.length) throw error;
      requested = {...requested, excluded: [...(original.excluded || [])]};
      current = replan(requested);
    }
    render();
    // The examples are asked for once the page stands, and shown when they come: a page that gets none is whole.
    if ((hasUnderstanding || scopeChecked) && !payload.report) graphView.loadDetails(typeof fetch === "function" ? fetch.bind(globalThis) : null, location, payload.execution)
      .then(details => {
        if (!details) return;
        // What came is shown where the page stands now: in the list as the selection is, in the inspector as it is open.
        structureDetails = details; renderScopeReferences(); renderDetails(); syncGraphOnly();
        const note = graphView.detailsNote(details), summary = $("understanding-summary");
        if (note && summary) summary.append(element("p", {class: "structure-details-note"}, note));
      });
    function openLinkedNode() {
      const id = new URLSearchParams(location.hash.slice(1)).get("node");
      if (id && nodes.has(id)) inspect(id);
    }
    openLinkedNode(); window.addEventListener("hashchange", openLinkedNode);
    // The link a local review is opened with carries the page's key. The cookie it brought is what
    // counts from here on, so the key leaves the address bar (a reload is served for the cookie).
    if (new URLSearchParams(location.search).has("key")) {
      try { window.history.replaceState(null, "", location.pathname + location.hash); } catch (_) { /* sandboxed preview */ }
    }
    if (payload.execution) {
      mountGraphOnly();
      if (!explicitScope) {
        const button = $("submit-button"); button.hidden = false; button.disabled = true; button.textContent = "Refresh review needed";
        return;
      }
      const gate = graphView && graphView.submitGate(understanding, original.manifest);
      if (gate) {
        const button = $("submit-button"), panel = $("execution-panel");
        button.hidden = false; button.disabled = true; button.textContent = gate.button;
        panel.hidden = false;
        panel.append(element("p", {}, gate.message));
        return;
      }
      executionController = globalThis.NanolizeCapabilityExecution.mount({config: payload.execution,
        getSelection: selectionPayload, button: $("submit-button"), panel: $("execution-panel"),
        // What a refusal of the service's scope check holds a submission back for, in the page's words.
        // (and, where kept code names code the selection drops, which kept capability names what: the service's kept_names)
        describeRefusal: (refused, names) => [...(refused && graphView ? graphView.scopeHeld(graphView.scopeCheck({scope_check: refused})) : []),
          ...(names || []).map(item => {
            const named = id => (nodes.get(id) || {}).label || id, all = (item.names || []).map(named);
            const some = all.slice(0, 4).join(", ") + (all.length > 4 ? " and " + (all.length - 4) + " more" : "");
            return item.capability == null ? "A file that is kept as the original’s names code of " + some + ", which this selection drops. Kept code is never edited: select what it names."
              : "“" + named(item.capability) + "” is kept as the original’s and names code of " + some + ", which this selection drops. Kept code is never edited: stop keeping it (it is then rewritten for this selection), or select what it names.";
          })]});
      // Only the loopback page has the chat route; a public review serves the same page without it.
      if (payload.execution.mode === "api" && ["127.0.0.1", "localhost"].includes(location.hostname)) mountChat();
      $("export-button").classList.remove("button-primary");
      document.querySelector(".local-badge").textContent = payload.execution.mode === "portal"
        ? "REVIEW · EXECUTION PORTAL" : "REVIEW · EXECUTION SERVICE";
      document.querySelector(".trust-note p").textContent = payload.execution.mode === "portal"
        ? "Submit & start opens the execution page with your selected scope and shows its progress."
        : "Submit & start sends your selection to the authorized execution service. Later changes do not alter a running job.";
    }
  }
  catch (error) {
    $("plan-notice").textContent = "This plan could not be displayed: " + error.message;
    $("plan-notice").hidden = false; $("export-button").disabled = true;
  }
})();
