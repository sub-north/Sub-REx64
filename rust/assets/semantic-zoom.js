// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Camera math and input normalization; navigation never changes selected scope. */
(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  root.NanolizeSemanticZoom = api;
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";
  const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
  const ENTER_RATIO = 1.55, EXIT_RATIO = .64;
  function wheelIntent(event, {width = 800, height = 600} = {}) {
    const xUnit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? width : 1;
    const yUnit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? height : 1;
    const x = Number(event.deltaX || 0) * xUnit, y = Number(event.deltaY || 0) * yUnit;
    if (event.altKey || event.shiftKey || !event.ctrlKey && !event.metaKey && Math.abs(x) > Math.abs(y) * 1.25)
      return {kind: "pan", x: event.shiftKey && !x ? y : x, y: event.shiftKey ? 0 : y};
    return {kind: "zoom", logScale: -clamp(y, -220, 220) * (event.ctrlKey || event.metaKey ? .008 : .0018)};
  }
  function anchoredCamera(camera, nextZoom, point) {
    const zoom = clamp(nextZoom, .005, 3);
    const ratio = zoom / camera.zoom;
    return {zoom, x: point.x - (point.x - camera.x) * ratio,
      y: point.y - (point.y - camera.y) * ratio};
  }
  // The camera a frame of the map opens with. ``fit`` shows the whole frame (Fit frame) and is the
  // opening camera while the map can be read at its zoom, down to ``legible``. A frame too wide or
  // too tall for that opens at ``readable``, the zoom from which a card is drawn in full, on its
  // first node (``first``, which the layouts put in the top row: the root): that node's centre in
  // the middle of the viewport, moved no further than the frame's own edge with a margin of 20.
  // Along an axis the frame fits, it lies where ``fit`` puts it: in the middle of the width, at
  // ``fit.y`` from the top.
  function openingCamera(fit, {frame, viewport, first, legible, readable}) {
    if (fit.zoom >= legible) return fit;
    const place = (centre, size, room, whole) => size * readable <= room - 40 ? whole
      : Math.max(room - 20 - size * readable, Math.min(20, room / 2 - centre * readable));
    return {zoom: readable,
      x: place(first.x + first.width / 2, frame.width, viewport.width, (viewport.width - frame.width * readable) / 2),
      y: place(first.y + first.height / 2, frame.height, viewport.height, fit.y)};
  }
  function depthIntent({zoom, baseZoom, direction, canEnter, canExit}) {
    if (!Number.isFinite(zoom) || !Number.isFinite(baseZoom) || baseZoom <= 0) return null;
    if (direction > 0 && canEnter && zoom / baseZoom >= ENTER_RATIO) return "in";
    if (direction < 0 && canExit && zoom / baseZoom <= EXIT_RATIO) return "out";
    return null;
  }
  function interpolateCamera(from, to, progress) {
    const t = clamp(progress, 0, 1), ease = 1 - (1 - t) ** 3;
    return {x: from.x + (to.x - from.x) * ease, y: from.y + (to.y - from.y) * ease,
      zoom: Math.exp(Math.log(from.zoom) + (Math.log(to.zoom) - Math.log(from.zoom)) * ease)};
  }
  return {wheelIntent, anchoredCamera, openingCamera, depthIntent, interpolateCamera, ENTER_RATIO, EXIT_RATIO,
    GESTURE_IDLE_MS: 160, TRANSITION_MS: 360};
});
