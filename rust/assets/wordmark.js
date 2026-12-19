// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* The project's name is written "nanolize": in lowercase, and in italics wherever a page shows it as a
   word (the sans's italic: .nz-word, theme.css). A page cannot say so of every text it shows: what a run
   recorded names the project too, in its own words. So this script does it for the whole page: each
   "nanolize" of the page's text is put into <i class="nz-word">, in lowercase, when the page is drawn
   and whenever a part of it is drawn again.

   Left as they are: what is typed (fields and lists to pick from), what is code or a path (the word as
   a part of a longer name: nanolize/input-…, test_nanolize_…, nanolize.runners, --nanolize), the page's
   title, and what is no text (labels for a screen reader, tooltips). */
(function (root) {
  "use strict";
  const doc = root.document;
  if (!doc || typeof root.MutationObserver !== "function" || typeof doc.createTreeWalker !== "function") return;
  const WORD = /(^|[^\w./:@#-])nanolize(?![\w/:@#-]|\.\w)/gi, LENGTH = "nanolize".length;
  const SKIP = {SCRIPT: 1, STYLE: 1, TEXTAREA: 1, INPUT: 1, SELECT: 1, OPTION: 1, TITLE: 1, CODE: 1, PRE: 1, NOSCRIPT: 1};
  function kept(node) {
    for (let at = node.parentNode; at && at.nodeType === 1; at = at.parentNode) {
      if (SKIP[at.nodeName] || at.isContentEditable || (at.classList && at.classList.contains("nz-word"))) return true;
    }
    return false;
  }
  function mark(text) {
    const value = text.nodeValue;
    if (!value || value.length < LENGTH || !/nanolize/i.test(value) || !text.parentNode || kept(text)) return;
    const parts = [];
    let found, last = 0;
    WORD.lastIndex = 0;
    while ((found = WORD.exec(value))) {
      const start = found.index + found[1].length;
      if (start > last) parts.push(doc.createTextNode(value.slice(last, start)));
      const word = doc.createElement("i");
      word.className = "nz-word";
      word.textContent = "nanolize";
      parts.push(word);
      last = start + LENGTH;
    }
    if (!parts.length) return;
    if (last < value.length) parts.push(doc.createTextNode(value.slice(last)));
    text.replaceWith(...parts);
  }
  function sweep(node) {
    if (node.nodeType === 3) return mark(node);
    if (node.nodeType !== 1 || SKIP[node.nodeName]) return;
    const walker = doc.createTreeWalker(node, 4), texts = [];  // 4: text nodes
    while (walker.nextNode()) texts.push(walker.currentNode);
    texts.forEach(mark);
  }
  const watch = new root.MutationObserver(records => {
    for (const record of records) {
      if (record.type === "characterData") mark(record.target);
      else record.addedNodes.forEach(sweep);
    }
  });
  function start() {
    sweep(doc.body);
    watch.observe(doc.body, {childList: true, subtree: true, characterData: true});
  }
  if (doc.body) start(); else doc.addEventListener("DOMContentLoaded", start);
})(typeof window === "undefined" ? globalThis : window);
