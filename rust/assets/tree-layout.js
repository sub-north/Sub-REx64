// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Dependency-free, left-to-right geometry for capability hierarchy cards. */
(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  if (root) root.NanolizeTreeLayout = api;
})(typeof globalThis === "object" ? globalThis : this, function () {
  "use strict";

  const defaults = Object.freeze({
    nodeWidth: 224, nodeHeight: 124, levelGap: 76, siblingGap: 28, padding: 44
  });

  function layoutTree(items, options = {}) {
    if (!Array.isArray(items)) throw new TypeError("Tree items must be an array");
    if (!options || typeof options !== "object" || Array.isArray(options)) {
      throw new TypeError("Tree layout options must be an object");
    }
    const settings = {};
    for (const key of Object.keys(defaults)) {
      const value = options[key] === undefined ? defaults[key] : options[key];
      if (typeof value !== "number" || !Number.isFinite(value) || value < 0 ||
          ((key === "nodeWidth" || key === "nodeHeight") && value === 0)) {
        throw new RangeError("Invalid tree layout option: " + key);
      }
      settings[key] = value;
    }
    const {nodeWidth, nodeHeight, levelGap, siblingGap, padding} = settings;
    const records = [], byId = new Map();
    for (const item of items) {
      if (!item || typeof item !== "object" || typeof item.id !== "string" || !item.id) {
        throw new TypeError("Each tree item needs a nonempty string id");
      }
      if (byId.has(item.id)) throw new Error("Duplicate tree id: " + item.id);
      const parent = item.parent === undefined ? null : item.parent;
      if (parent !== null && (typeof parent !== "string" || !parent)) {
        throw new TypeError("Tree parent must be an id or null");
      }
      const record = {id: item.id, parent, children: [], depth: 0};
      records.push(record);
      byId.set(record.id, record);
    }
    const roots = [];
    for (const record of records) {
      if (record.parent === null) roots.push(record);
      else {
        const parent = byId.get(record.parent);
        if (!parent) throw new Error("Missing tree parent: " + record.parent);
        parent.children.push(record);
      }
    }

    // Each node has exactly one parent. A node not reached from a root therefore
    // belongs to a cycle or hangs below one; no recursive traversal is needed.
    const order = [...roots];
    for (let index = 0; index < order.length; index++) {
      const record = order[index];
      for (const child of record.children) {
        child.depth = record.depth + 1;
        order.push(child);
      }
    }
    if (order.length !== records.length) throw new Error("Tree contains a parent cycle");

    // A subtree occupies a vertical block. Align parents with their first child
    // so reading starts at the top; additional leaves extend the tree downward.
    for (let index = order.length - 1; index >= 0; index--) {
      const record = order[index], children = record.children;
      if (!children.length) {
        record.blockHeight = nodeHeight;
      } else {
        let height = siblingGap * (children.length - 1);
        for (const child of children) height += child.blockHeight;
        record.blockHeight = height;
      }
    }
    let nextTop = padding;
    for (const record of roots) {
      record.blockTop = nextTop;
      nextTop += record.blockHeight + siblingGap;
    }
    let maxDepth = 0;
    for (const record of order) {
      record.x = padding + record.depth * (nodeWidth + levelGap);
      record.y = record.blockTop;
      maxDepth = Math.max(maxDepth, record.depth);
      let childTop = record.blockTop;
      for (const child of record.children) {
        child.blockTop = childTop;
        childTop += child.blockHeight + siblingGap;
      }
    }
    const width = records.length
      ? 2 * padding + nodeWidth + maxDepth * (nodeWidth + levelGap)
      : 2 * padding;
    const height = roots.length ? nextTop - siblingGap + padding : 2 * padding;
    if (!Number.isFinite(width) || !Number.isFinite(height)) {
      throw new RangeError("Tree layout dimensions exceed finite coordinates");
    }
    return {
      nodes: records.map(record => ({
        id: record.id, parent: record.parent, x: record.x, y: record.y,
        width: nodeWidth, height: nodeHeight, depth: record.depth
      })),
      links: records.filter(record => record.parent !== null).map(record => {
        const parent = byId.get(record.parent);
        const startX = parent.x + nodeWidth, startY = parent.y + nodeHeight / 2;
        const endX = record.x, endY = record.y + nodeHeight / 2;
        const middleX = startX + (endX - startX) / 2;
        return {
          source: parent.id, target: record.id,
          path: `M ${startX} ${startY} C ${middleX} ${startY} ${middleX} ${endY} ${endX} ${endY}`
        };
      }),
      width, height
    };
  }

  // Broad domains sit in a row under the project. Each domain owns a compact
  // vertical list of modules; deeper details branch to the right within its
  // column. Expanded neighbours reserve their own space, at any depth.
  function layoutBranchingTree(items, options = {}) {
    const result = layoutTree(items, options); // Validate identifiers and geometry.
    if (!result.nodes.length) return result;
    const settings = {...defaults, ...options};
    const {nodeWidth: w, nodeHeight: h, levelGap: gap, siblingGap: space, padding: pad} = settings;
    const byId = new Map(result.nodes.map(node => [node.id, {...node, children: []}]));
    const roots = [];
    for (const node of byId.values()) {
      if (node.parent === null) roots.push(node);
      else byId.get(node.parent).children.push(node);
    }
    const order = [...roots];
    for (let i = 0; i < order.length; i++) order.push(...order[i].children);
    for (let i = order.length - 1; i >= 0; i--) {
      const node = order[i];
      node.blockHeight = Math.max(h, node.children.reduce((sum, child) => sum + child.blockHeight, 0) +
        space * Math.max(0, node.children.length - 1));
      node.maxDepth = node.children.reduce((depth, child) => Math.max(depth, child.maxDepth), node.depth);
    }
    let left = pad, bottom = pad;
    for (const root of roots) {
      const start = left;
      if (!root.children.length) { root.x = left; root.y = pad; left += w + gap; bottom = Math.max(bottom, pad + h); continue; }
      for (const branch of root.children) {
        branch.x = left; branch.y = pad + h + gap;
        const pending = [];
        let top = branch.y + h + gap;
        for (const child of branch.children) {
          pending.push({node: child, top}); top += child.blockHeight + space;
        }
        for (let i = 0; i < pending.length; i++) {
          const {node, top: blockTop} = pending[i];
          node.x = left + (node.depth - branch.depth - 1) * (w + gap);
          node.y = blockTop + (node.blockHeight - h) / 2;
          bottom = Math.max(bottom, node.y + h);
          let childTop = blockTop;
          for (const child of node.children) {
            pending.push({node: child, top: childTop}); childTop += child.blockHeight + space;
          }
        }
        bottom = Math.max(bottom, branch.y + h);
        left += w + Math.max(0, branch.maxDepth - branch.depth - 1) * (w + gap) + gap;
      }
      root.x = (start + left - gap - w) / 2; root.y = pad;
    }
    if (!Number.isFinite(left) || !Number.isFinite(bottom)) throw new RangeError("Tree layout dimensions exceed finite coordinates");
    const links = result.links.map(link => {
      const a = byId.get(link.source), b = byId.get(link.target);
      if (a.parent === null) {
        const x1 = a.x + w / 2, y1 = a.y + h, x2 = b.x + w / 2, y2 = b.y;
        return {...link, path: `M ${x1} ${y1} C ${x1} ${y1 + gap / 2} ${x2} ${y2 - gap / 2} ${x2} ${y2}`};
      }
      if (byId.get(a.parent).parent === null) {
        const rail = a.x - Math.min(24, gap / 2), mid = b.y + h / 2;
        return {...link, path: `M ${a.x + w / 2} ${a.y + h} V ${a.y + h + gap / 3} H ${rail} V ${mid} H ${b.x}`};
      }
      const x1 = a.x + w, y1 = a.y + h / 2, x2 = b.x, y2 = b.y + h / 2, mid = (x1 + x2) / 2;
      return {...link, path: `M ${x1} ${y1} C ${mid} ${y1} ${mid} ${y2} ${x2} ${y2}`};
    });
    return {nodes: result.nodes.map(node => ({...node, x: byId.get(node.id).x, y: byId.get(node.id).y})),
      links, width: left - gap + pad, height: bottom + pad};
  }

  return {layoutTree, layoutBranchingTree};
});
