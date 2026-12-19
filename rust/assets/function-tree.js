// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  root.NanolizeFunctionTree = api;
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";
  function buildNodes(capabilities) {
    const result = [...capabilities];
    for (const capability of capabilities) {
      for (const [index, feature] of (capability.features || []).entries()) {
        const key = feature.id ? "id:" + feature.id : "index:" + index;
        result.push({id: "$function:" + capability.id + ":" + key,
          parent: capability.id, owner: capability.id, detail: true,
          label: feature.label, description: feature.description || "",
          depth: (capability.depth || 0) + 1, depends_on: [], files: [], own_lines: 0});
      }
    }
    return result;
  }
  return {buildNodes};
});
