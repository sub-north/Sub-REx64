// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* The overview page's sky: a repository's capability tree drawn as a cloud of light points in space (3D) and as a
   flat tree while the owner chooses a scope (2D). The pure parts come first (tree, quota, layout3d, layout2d: no
   DOM, tested in Node); then the view (mount), which draws on a 2D canvas with its own perspective projection and
   no library. A capability is a star; its public classes and callables are the small stars round it. */
(function (root) {
  "use strict";

  /* The sky's own light: the one place colors are written as values (the exception docs/theme.md allows). They are
     the homepage's (design 9): star white, a dimmer white, the brand green, three tints of it on the way to white,
     the red of a failed capability and the yellow of the ring round one that cannot be verified; "moss" is the brand
     green darkened, for a capability that is written and does not pass yet: it must read as clearly darker than one
     that passes, by its color as well as by its light. "ice" is the theme's blue (its step 11), for a capability
     that is kept as the original's code: nobody writes it, so it takes none of the colors of the way from white
     to green, and stands as it is from the Submit to the delivery. */
  const LIGHT = {star: "230,236,255", dim: "206,214,232", green: "118,185,0", moss: "70,118,8", t5: "187,220,128", t7: "214,234,178",
    t9: "241,248,230", fail: "230,54,78", ring: "253,213,6", ice: "122,182,255"};

  /* A state's look. spot: the sprite of its point; a: how bright; g: how wide its glow; d: how much of its distance
     from the eye shows in that brightness (see shine); line, la: the ink and strength of its line to its parent;
     sat, sa: the sprite and strength of its small stars, well under the point's, so that a capability is the
     brightest thing of its own tuft; over, oa: a second, whiter ink laid on that line; halo: a soft band of light
     along it; name: the ink of its name. "cloud" is every capability before Submit (no states at all); "picked"
     and "unpicked" are the 2D tree's while a scope is chosen, and "held" there is one that is picked and kept as
     the original's code. "kept" is such a capability once a job exists: it stays what it is. A run's tree that
     is laid flat keeps the looks it has in space, and shows what the selection left out as "unpicked". */
  const LOOKS = {
    cloud: {spot: "star", a: .95, g: 1, d: 1, line: "dim", la: .3, sat: "star", sa: .46, name: "dim"},
    dim: {spot: "dim", a: .5, g: .7, d: .3, line: "dim", la: .19, sat: "dim", sa: .2, name: "dim"},
    ready: {spot: "star", a: 1, g: 1.3, d: .3, line: "star", la: .6, halo: .07, sat: "star", sa: .52, name: "star"},
    wrote: {spot: "moss", a: .6, g: .8, d: .3, line: "moss", la: .34, sat: "moss", sa: .26, name: "green"},
    pass: {spot: "pass", a: 1, g: 1.4, d: .3, line: "green", la: .66, over: "t5", oa: .3, halo: .13, sat: "pass", sa: .54, name: "t7"},
    fail: {spot: "fail", a: 1, g: 1.1, d: .3, line: "fail", la: .46, sat: "fail", sa: .4, name: "dim"},
    kept: {spot: "ice", a: .86, g: 1, d: .3, line: "ice", la: .4, sat: "ice", sa: .34, name: "ice"},
    picked: {spot: "star", a: 1, g: .9, d: 0, line: "t5", la: .4, sat: "star", sa: .5, name: "star"},
    held: {spot: "ice", a: 1, g: .9, d: 0, line: "ice", la: .4, sat: "ice", sa: .5, name: "ice"},
    unpicked: {spot: "dim", a: .36, g: .7, d: 0, line: "dim", la: .11, sat: "dim", sa: .2, name: "dim"}
  };
  /* Brightness says one thing. By its distance alone a star would be drawn from half as bright (the farthest,
     `near` 0) to a fifth brighter (the nearest, `near` 1): the white cloud, where there is no state to tell, shows
     all of that. A state's look shows only a part of it (d) in its point, and half of the rest more in its line
     and its small stars, so the nearest "selected" star is still clearly darker than the farthest "tests ready"
     one and a few dim leaves are found among bright ones; depth is then told by size and by the lines.
     shine(look, near) is how bright the point of that look is drawn at that distance, 1 at most; with `soft`,
     the factor its line and its small stars are drawn by. */
  const DEPTH = [.5, 1.2];
  const depthOf = near => DEPTH[0] + (DEPTH[1] - DEPTH[0]) * near;
  const shade = (look, b, soft) => 1 + (b - 1) * (soft ? (1 + look.d) / 2 : look.d);
  function shine(name, near, soft) {
    const look = LOOKS[name] || LOOKS.dim, b = depthOf(clamp(finite(near, 1), 0, 1));
    return soft ? shade(look, b, true) : Math.min(1, look.a * shade(look, b, false));
  }
  /* What a group shows when the page gives no state of its own for it (the made-up root above several roots has
     none): the least advanced state among its children. */
  const ADVANCE = {dim: 0, ready: 1, wrote: 2, pass: 3, kept: 4};   // (kept as the original's: nothing of it is still to come)

  /* A name in at most `limit` columns (a CJK character takes two): whole when it fits, else cut after a whole word
     and ended with "…". The cut is at a space; a name with no space in its second half is cut at one of _ - / .
     or beside a CJK character, and one long word where it must be. What the cut leaves dangling (a comma, an
     opening bracket) goes too. */
  const WIDE = /[\u2E80-\uA4CF\uAC00-\uD7AF\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFF60\uFFE0-\uFFE6]/;
  function brief(label, limit) {
    const chars = Array.from(text(label)), most = Math.max(2, finite(limit, 30)), at = [0];
    for (const ch of chars) at.push(at[at.length - 1] + (WIDE.test(ch) ? 2 : 1));     // at[i]: the columns of the first i characters
    if (at[chars.length] <= most) return chars.join("");
    let room = 0;
    while (room < chars.length && at[room + 1] <= most - 1) room++;
    const least = Math.max(1, Math.ceil(room / 2));
    let cut = -1;
    for (let i = room; i >= least && cut < 0; i--) if (/\s/.test(chars[i])) cut = i;
    for (let i = room; i >= least && cut < 0; i--) if (/[_\-/.]/.test(chars[i - 1]) || /[_\-/.]/.test(chars[i]) || WIDE.test(chars[i - 1]) || WIDE.test(chars[i])) cut = i;
    if (cut < 0) cut = room;
    return (chars.slice(0, cut).join("").replace(/[\s,;:\u00B7\u3001\uFF0C\uFF1B\uFF1A(\[{\uFF08_\-/.]+$/, "") || chars.slice(0, room).join("")) + "…";
  }
  /* The sprites: a bright point with a wide skirt in one color (rim), whiter at its heart where it has one (core);
     "bloom" is a bell with no point in it, the light that travels a line. A passing capability is green to its
     heart, so a leaf reads green and not grey-white; only the root's heart ("crown") and the wave are near white. */
  const SPRITES = {
    star: {rim: LIGHT.star}, dim: {rim: LIGHT.dim}, green: {rim: LIGHT.green}, moss: {rim: LIGHT.moss}, ice: {rim: LIGHT.ice},
    pass: {rim: LIGHT.green, core: LIGHT.t5}, crown: {rim: LIGHT.green, core: LIGHT.t9}, fail: {rim: LIGHT.fail}, hot: {rim: LIGHT.t7, core: LIGHT.t9},
    bloom: {rim: LIGHT.t5, core: LIGHT.t9, bell: true}
  };
  const INKS = Object.keys(LIGHT);

  const TAU = Math.PI * 2, GOLD = Math.PI * (3 - Math.sqrt(5));
  const SATS = 1200, PER = 40;      // small stars drawn in all, and at most round one capability
  const clamp = (value, low, high) => value < low ? low : value > high ? high : value;
  const lerp = (a, b, t) => a + (b - a) * t;
  const ease = t => t <= 0 ? 0 : t >= 1 ? 1 : t * t * t * (t * (6 * t - 15) + 10);
  const bare = () => Object.create(null);     // a lookup that an id such as "constructor" cannot break
  const finite = (value, otherwise) => typeof value === "number" && isFinite(value) ? value : otherwise;
  const text = value => typeof value === "string" ? value : "";
  const asSet = value => value instanceof Set ? value : Array.isArray(value) ? new Set(value) : null;

  // A seed (a number, or any text such as the plan's manifest_sha256) as 32 bits, and the dice it starts.
  function seedOf(seed) {
    if (typeof seed === "number" && isFinite(seed)) return seed >>> 0;
    const s = String(seed == null ? "nanolize" : seed);
    let h = 0x811c9dc5;
    for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 0x01000193); }
    return h >>> 0;
  }
  function dice(seed) {
    let a = seed >>> 0;
    return () => {
      a = a + 0x6D2B79F5 | 0;
      let t = Math.imul(a ^ a >>> 15, 1 | a);
      t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
      return ((t ^ t >>> 14) >>> 0) / 4294967296;
    };
  }

  /* The tree of an /api/plan answer (capabilities) or an /api/graph answer (nodes), or of a bare list of either.
     It takes anything: an item that is no object or has no id is left out, a second item with an id is left out,
     a parent that does not exist makes a root, a cycle is cut at the node first met twice, and several roots hang
     from one made-up root (synthetic: true) named after the project. nodes: the root first, every parent before
     its children. weight: the leaves below a node (1 for a leaf). sats: its small stars, the count of its
     interface (or of its features, in a graph answer). relations: the pairs of capabilities that one of
     `relations` or a `depends_on` ties. */
  function tree(source) {
    const src = source && typeof source === "object" ? source : {};
    const list = Array.isArray(src) ? src : Array.isArray(src.capabilities) ? src.capabilities
      : Array.isArray(src.nodes) ? src.nodes : [];
    const byId = bare(), found = [];
    const stars = item => {
      const n = Array.isArray(item.interface) ? item.interface.length : typeof item.interface === "number" ? item.interface
        : typeof item.n_interface === "number" ? item.n_interface : Array.isArray(item.features) ? item.features.length : 0;
      return isFinite(n) && n > 0 ? Math.floor(n) : 0;
    };
    const idOf = value => typeof value === "string" ? value : typeof value === "number" && isFinite(value) ? String(value) : "";
    for (const item of list) {
      if (!item || typeof item !== "object") continue;
      const id = idOf(item.id);
      if (!id || byId[id]) continue;
      byId[id] = {id, parent: idOf(item.parent) || null, label: text(item.label) || id, description: text(item.description),
        depth: 0, leaf: true, weight: 1, sats: stars(item), required: item.required === true, children: []};
      found.push(byId[id]);
    }
    for (const node of found) if (node.parent !== null && (!byId[node.parent] || node.parent === node.id)) node.parent = null;
    const walked = bare();                      // 1: on the walk in hand; 2: known to end at a root
    for (const node of found) {
      const path = [];
      let at = node;
      while (at && !walked[at.id]) { walked[at.id] = 1; path.push(at); at = at.parent === null ? null : byId[at.parent]; }
      if (at && walked[at.id] === 1) at.parent = null;
      for (const seen of path) walked[seen.id] = 2;
    }
    const tops = found.filter(node => node.parent === null);
    let rootId = tops.length === 1 ? tops[0].id : null;
    if (tops.length > 1) {
      rootId = "$root";
      while (byId[rootId]) rootId += "$";
      const project = src.project && typeof src.project === "object" ? src.project.name : src.project;
      byId[rootId] = {id: rootId, parent: null, label: text(project) || text(src.name), description: "", depth: 0, leaf: false,
        weight: 1, sats: 0, required: false, children: [], synthetic: true};
      for (const top of tops) top.parent = rootId;
    }
    for (const node of found) byId[node.parent] && byId[node.parent].children.push(node.id);
    const nodes = [], stack = rootId === null ? [] : [rootId];
    while (stack.length) {
      const node = byId[stack.pop()];
      node.depth = node.parent === null ? 0 : byId[node.parent].depth + 1;
      node.leaf = !node.children.length;
      nodes.push(node);
      for (let i = node.children.length - 1; i >= 0; i--) stack.push(node.children[i]);
    }
    for (let i = nodes.length - 1; i >= 0; i--) {
      const node = nodes[i];
      node.weight = node.leaf ? 1 : node.children.reduce((sum, id) => sum + byId[id].weight, 0);
    }
    const relations = [], tied = bare();
    const tie = (a, b) => {
      a = idOf(a); b = idOf(b);
      const key = a < b ? a + "\n" + b : b + "\n" + a;
      if (!a || !b || a === b || !byId[a] || !byId[b] || tied[key]) return;
      tied[key] = true; relations.push([a, b]);
    };
    for (const one of Array.isArray(src.relations) ? src.relations : []) if (one && typeof one === "object") tie(one.source, one.target);
    for (const item of list) {
      if (item && typeof item === "object" && Array.isArray(item.depends_on)) for (const other of item.depends_on) tie(item.id, other);
    }
    return {root: rootId, nodes, byId, relations};
  }

  /* The kept part of a tree as a tree of its own: every kept node hangs from its nearest kept ancestor (up), and
     those with none are the tops. Both layouts and the view read a selection through this, so a selection that
     keeps a child without its parent still gives one connected picture. */
  function family(tree, keep) {
    const nodes = tree && Array.isArray(tree.nodes) ? tree.nodes : [], byId = (tree && tree.byId) || bare();
    const kept = keep ? id => keep.has(id) : () => true;
    const ids = [], up = bare(), kids = bare(), weight = bare(), tops = [];
    for (const node of nodes) {
      if (!kept(node.id)) continue;
      let parent = node.parent, steps = 0;
      while (parent != null && !kept(parent) && steps++ < nodes.length) parent = byId[parent] ? byId[parent].parent : null;
      up[node.id] = parent == null || !byId[parent] ? null : parent;
      kids[node.id] = []; ids.push(node.id);
    }
    for (const id of ids) (up[id] === null ? tops : kids[up[id]]).push(id);
    for (let i = ids.length - 1; i >= 0; i--) {       // a parent comes before its children
      const id = ids[i];
      weight[id] = Math.max(1, weight[id] || 0);
      if (up[id] !== null) weight[up[id]] = (weight[up[id]] || 0) + weight[id];
    }
    return {ids, up, kids, weight, tops};
  }

  /* How many small stars each kept capability shows. Every capability may show up to PER of its own; when the
     kept ones together would show more than `cap` (1,200), all of them are thinned by the same share, so the
     cloud stays in proportion, and one that has any keeps at least one. */
  function quota(tree, keep, cap) {
    const limit = finite(cap, SATS), out = bare(), nodes = tree && Array.isArray(tree.nodes) ? tree.nodes : [];
    let total = 0;
    for (const node of nodes) if (!keep || keep.has(node.id)) total += Math.min(node.sats || 0, PER);
    const share = total > limit ? limit / total : 1;
    for (const node of nodes) {
      if (keep && !keep.has(node.id)) continue;
      const own = Math.min(node.sats || 0, PER);
      out[node.id] = own ? Math.max(1, Math.floor(own * share)) : 0;
    }
    return out;
  }

  const norm = v => { const l = Math.hypot(v[0], v[1], v[2]) || 1; return [v[0] / l, v[1] / l, v[2] / l]; };
  const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];

  /* The 3D layout is a weighted cone tree, of the kind called a balloon tree. Its numbers, in one place. Lengths
     are in the unit of a capability's level: the root's is 1 and each level's is a little smaller. */
  const CONE = {
    squash: .4,             // the scene's half height against its radius seen from above, on a wide stage
    spindle: .8,            // the same on a tall stage, times the stage's height over its width: a phone's sky is filled downward too
    flat: [.55, .7],        // the least and the most the heights are scaled by to get it
    round: 1.6,             // the most a scene that is long seen from above is widened across, toward a disc
    deep: .5,               // the unit at the deepest level against the root's (each level shrinks alike, by .88 to .97)
    damp: .7,               // a balloon claims room as this power of its size, so a deep tree stays compact
    dampTop: .76,           // the same for the root's groups on a big tree, where the middle would crowd
    trunk: .4,              // on a big tree a group of the root stands at least this many of its balloon's radii away
    limb: 1.15,             // a group stands no farther than this times its parent's shells of leaves and its own balloon
    leaf: .85,              // the radius a leaf claims
    first: 2, shell: 1.5,   // the first shell of leaves round their parent, and from one shell to the next
    pitch: 1.7,             // between two leaves on one shell
    gap: .5,                // between a group's shells of leaves and the balloon of one of its groups
    capLeaf: 2.2,           // half-angle of the cap a group's leaves take (the root's take the whole sphere)
    capGroup: [.8, 1.75],   // half-angle of the cone a group's own groups take, from two groups to ten
    fill: .72,              // the share of a cap that round balloons can cover
    widen: 1.6,             // how far the groups under a group may be spread beyond what they need
    bend: .46,              // the angle an only child turns from its parent's heading (less with every link of a chain)
    swirl: .22,             // the angle a group's heading turns round the vertical axis, so heavy limbs wind round the middle
    near: .7,               // the closest two capabilities may stand, in pitches
    stars: .8,              // the shell of small stars round a capability
    centre: [.8, .22],      // the origin of a small tree: this far from the root toward the footprint's middle, at most this much of the radius
    small: [40, 150],       // up to where a tree counts as small, and from where it does not at all
    big: [150, 300],        // where a tree begins to count as big, and where it fully does
    close: .35,             // how much less a subtree that is all of its parent's claims: the trunk stays close
    few: 3,                 // up to this many leaves among groups stand between the groups, each in its own direction
    climb: .12, unwind: .09,   // a chain: how much each link climbs, and how much less each turns than the one before
    apart: [16, 6, .3, .013, 120],   // a scene of more capabilities than the last is cleared on the screen: from this many sides, this many times, by this part of what is missing, to this share of the scene's radius between two leaves
    light: 3,               // a group of up to this many leaves and nothing else sits on its parent's shell of leaves
    ring: [6, .16, 20]      // up to this many leaves round the root stand evenly on one level ring, this much above it, in a tree of up to the last of these
  };
  const HUB = "\u0000hub";                      // what several tops hang from; it has no place
  const far3 = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

  /* Directions for balloons of angular radius `want` inside the cap of half-angle `cap` round +z (the whole sphere:
     cap = PI): a phyllotaxis start, the widest first (at the cap's axis, or round the sphere's equator, to one side
     and the other in turn, so the heaviest limbs oppose each other), then every pair that claims the same
     directions is eased apart, a wide balloon moving less than a narrow one. */
  function spread(want, cap, turn) {
    const n = want.length, whole = cap > 3.1, low = Math.cos(cap), by = want.map((_, k) => k).sort((a, b) => want[b] - want[a] || a - b), out = new Array(n);
    for (let rank = 0; rank < n; rank++) {
      const slot = whole ? (n >> 1) + (rank % 2 ? -1 : 1) * ((rank + 1) >> 1) : rank, at = clamp(slot, 0, n - 1);
      const c = 1 - (1 - low) * (at + .5) / n, s = Math.sqrt(Math.max(0, 1 - c * c)), a = at * GOLD + turn;
      out[by[rank]] = [s * Math.cos(a), s * Math.sin(a), c];
    }
    for (let round = 0; round < 40; round++) {
      for (let i = 0; i < n; i++) for (let j = i + 1; j < n; j++) {
        const p = out[i], q = out[j], dx = p[0] - q[0], dy = p[1] - q[1], dz = p[2] - q[2], far = Math.hypot(dx, dy, dz);
        const need = 2 * Math.sin(Math.min(Math.PI, want[i] + want[j]) / 2);
        if (far >= need) continue;
        const push = (need - far) * .5, wi = want[j] / (want[i] + want[j]), wj = 1 - wi;
        const sx = far > 1e-9 ? dx / far : Math.cos(i + j), sy = far > 1e-9 ? dy / far : Math.sin(i + j), sz = far > 1e-9 ? dz / far : 0;
        p[0] += sx * push * wi; p[1] += sy * push * wi; p[2] += sz * push * wi; q[0] -= sx * push * wj; q[1] -= sy * push * wj; q[2] -= sz * push * wj;
      }
      for (let i = 0; i < n; i++) {
        let d = norm(out[i]);
        if (!whole && d[2] < low) { const s = Math.sin(cap), l = Math.hypot(d[0], d[1]) || 1; d = [d[0] / l * s, d[1] / l * s, low]; }
        out[i] = d;
      }
    }
    return out;
  }

  // No two capabilities on top of each other: a pair nearer than the two need is eased apart; `still` (an index) stays.
  function easeApart(P, need, still) {
    const n = P.length;
    for (let round = 0; round < 12; round++) {
      let moved = false;
      for (let i = 0; i < n; i++) for (let j = i + 1; j < n; j++) {
        const p = P[i], q = P[j], dx = p[0] - q[0], dy = p[1] - q[1], dz = p[2] - q[2], far = Math.hypot(dx, dy, dz), least = (need[i] + need[j]) / 2;
        if (far >= least) continue;
        moved = true;
        let sx = dx / far, sy = dy / far, sz = dz / far;
        if (!(far > 1e-9)) { const a = (i * 7 + j) * GOLD; sx = Math.cos(a); sy = .3; sz = Math.sin(a); }
        const push = (least - far) * .55, wp = i === still ? 0 : j === still ? 1 : .5, wq = 1 - wp;
        p[0] += sx * push * wp * 2; p[1] += sy * push * wp * 2; p[2] += sz * push * wp * 2;
        q[0] -= sx * push * wq * 2; q[1] -= sy * push * wq * 2; q[2] -= sz * push * wq * 2;
      }
      if (!moved) break;
    }
  }

  /* No capability in front of another as the sky turns. A crowded scene is looked at from every side in turn (as
     the camera sees it: turned round the vertical axis, tilted, without perspective), and two capabilities that
     stand within `need` of each other on the screen are moved apart across it, each by a part of what is missing,
     so the picture changes little and a dense middle opens up. `still` (an index) stays where it is. */
  function clearOnScreen(P, need, still, tilt) {
    const n = P.length, ct = Math.cos(tilt), st = Math.sin(tilt), sx = new Float64Array(n), sy = new Float64Array(n), K = CONE.apart;
    for (let round = 0; round < K[1]; round++) {
      for (let turn = 0; turn < K[0]; turn++) {
        const a = (turn + (round % 2) / 2) * TAU / K[0], c = Math.cos(a), s = Math.sin(a);
        for (let i = 0; i < n; i++) { const p = P[i]; sx[i] = p[0] * c + p[2] * s; sy[i] = p[0] * s * st + p[1] * ct - p[2] * c * st; }
        for (let i = 0; i < n; i++) for (let j = i + 1; j < n; j++) {
          const least = (need[i] + need[j]) / 2, dx = sx[i] - sx[j];
          if (dx >= least || -dx >= least) continue;
          const dy = sy[i] - sy[j], far = Math.hypot(dx, dy);
          if (far >= least) continue;
          const ux = far > 1e-9 ? dx / far : Math.cos((i * 7 + j) * GOLD), uy = far > 1e-9 ? dy / far : Math.sin((i * 7 + j) * GOLD);
          const push = (least - far) * K[2], wi = i === still ? 0 : j === still ? 2 : 1, wj = 2 - wi;
          // across the screen: its x axis is (c, 0, s) in space and its y axis (s st, ct, -c st)
          const mx = (ux * c + uy * s * st) * push, my = uy * ct * push, mz = (ux * s - uy * c * st) * push, p = P[i], q = P[j];
          p[0] += mx * wi; p[1] += my * wi; p[2] += mz * wi; q[0] -= mx * wj; q[1] -= my * wj; q[2] -= mz * wj;
          sx[i] += (ux * push) * wi; sy[i] += (uy * push) * wi; sx[j] -= (ux * push) * wj; sy[j] -= (uy * push) * wj;
        }
      }
    }
  }

  /* Where a scene turns: seen from above, the middle of the smallest circle that holds every capability, at mid
     height (`free` = 1); a small tree (`free` = 0) turns near its root (`heart`, an index, or -1 when there is no
     one root), which is the heart of the picture: most of the way from it to that middle, and no more than a part
     of the radius; `free` between the two is between the two. */
  function originOf(P, heart, free) {
    const n = P.length;
    let cx = 0, cz = 0, low = Infinity, high = -Infinity, radius = 0;
    for (const p of P) { cx += p[0] / n; cz += p[2] / n; low = Math.min(low, p[1]); high = Math.max(high, p[1]); }
    for (let round = 1; round <= 120; round++) {
      let far = -1, fx = cx, fz = cz;
      for (const p of P) { const d = Math.hypot(p[0] - cx, p[2] - cz); if (d > far) { far = d; fx = p[0]; fz = p[2]; } }
      cx += (fx - cx) / (round + 1); cz += (fz - cz) / (round + 1); radius = far;
    }
    const middle = [cx, (low + high) / 2, cz];
    if (heart < 0 || n < 2) return n === 1 ? P[0].slice() : middle;
    const from = P[heart], away = far3(middle, from), k = away > 1e-9 ? lerp(Math.min(CONE.centre[0], CONE.centre[1] * Math.max(radius, (high - low) / 2) / away), 1, free) : 0;
    return [from[0] + (middle[0] - from[0]) * k, from[1] + (middle[1] - from[1]) * k, from[2] + (middle[2] - from[2]) * k];
  }

  /* The whole tree in space. Sizes are worked out from the leaves up: every capability owns a balloon, a sphere
     that holds its whole subtree. A group's leaves stand close round it on shells; its own groups stand farther
     out inside a cone round its heading, each given a share of that cone in proportion to the angle its balloon
     fills, far enough to clear the leaves and each other, but a light group no farther than its own size asks.
     Places are then handed out from the root down, the scene is rounded and pressed to the stage's shape (a disc
     for a wide stage, a spindle for a tall one), pairs that stand too close are eased apart, and in a crowded scene
     so are pairs that stand in front of each other as the sky turns (clearOnScreen). An only child
     turns from its parent's heading, a little less with every link, so a chain is a spiral that opens.
     Returns the places (not yet scaled), each capability's unit, and the family. */
  function grow(tree, seed, aspect) {
    const K = CONE, kin = family(tree, null), ids = kin.ids, n = ids.length, kids = kin.kids, up = kin.up, pos = bare(), unit = bare();
    if (!n) return {ids, pos, unit, kin};
    const solo = kin.tops.length === 1, top = solo ? kin.tops[0] : HUB, level = bare(), size = bare(), run = bare(), plans = bare();
    if (!solo) { kids[HUB] = kin.tops; level[HUB] = 0; run[HUB] = 0; }
    let deepest = 1;
    for (const id of ids) {
      level[id] = up[id] === null ? (solo ? 0 : 1) : level[up[id]] + 1;
      run[id] = up[id] !== null && kids[up[id]].length === 1 ? run[up[id]] + 1 : 0;       // how long a chain of only children ends here
      deepest = Math.max(deepest, level[id]);
    }
    for (let i = n - 1; i >= 0; i--) { const id = ids[i]; size[id] = (size[id] || 0) + 1; if (up[id] !== null) size[up[id]] = (size[up[id]] || 0) + size[id]; }
    const shrink = clamp(Math.pow(K.deep, 1 / deepest), .88, .97), own = id => Math.pow(shrink, level[id]);
    const share = id => up[id] == null ? 1 : size[id] / Math.max(1, size[up[id]] - 1);      // its part of what hangs under its parent
    const big = clamp((n - K.big[0]) / (K.big[1] - K.big[0]), 0, 1), tall = clamp(1 / aspect, 1, 2.2);
    const turnOf = id => seedOf(seed + "\n" + id) / 4294967296 * TAU, bendOf = id => K.bend / (1 + K.unwind * run[id]);

    /* One capability's plan, in its own frame (+z is its heading): where each child sits (`seats`), how far its
       leaves reach (`halo`), and its balloon: a sphere of radius `ball` whose middle is `ahead` along the heading. */
    const planOf = id => {
      const mine = kids[id], first = id === top, u0 = own(id), u = u0 * shrink, turn = turnOf(id);
      const plan = {seats: [], halo: K.leaf * u0, ahead: 0, ball: K.leaf * u0, claim: K.leaf * u0, back: K.leaf * u0};
      if (!mine.length) return plan;
      const balls = [];                       // the balloons of the groups below: [x, y, z, radius]
      const seat = (kid, dir, far) => { plan.seats.push({id: kid, dir, far}); const d = far + plans[kid].ahead; balls.push([dir[0] * d, dir[1] * d, dir[2] * d, plans[kid].ball]); };
      // An only child, or the one group among leaves: off to the side of the root, and for any other a turn from the heading.
      const aside = (kid, far) => {
        if (first) { seat(kid, [Math.cos(turn), Math.sin(turn), 0], far); return; }
        const b = bendOf(id), d = far + plans[kid].ahead;
        plan.seats.push({id: kid, bend: b, far}); balls.push([Math.sin(b) * d, 0, Math.cos(b) * d, plans[kid].ball]);
      };
      if (mine.length === 1) aside(mine[0], plan.halo + K.gap * u + plans[mine[0]].halo);
      else {
        let leaves = mine.filter(kid => !kids[kid].length), groups = mine.filter(kid => kids[kid].length);
        // A few leaves among groups are seated as the groups are, between them: the groups need not clear a shell.
        const few = leaves.length <= K.few && groups.length >= 2;
        // A group of up to three leaves among many leaves takes a seat on their outer shell, like a heavy leaf.
        const light = few || !leaves.length ? [] : groups.filter(kid => size[kid] <= K.light + 1 && kids[kid].every(below => !kids[below].length));
        if (light.length) groups = groups.filter(kid => !light.includes(kid));
        if (leaves.length && !few) {
          // Leaves on shells: each shell holds what its part of the sphere has room for, and the leaves are shared out
          // over the shells in that proportion, so the last shell is not left half empty.
          const cap = first ? Math.PI : Math.min(K.capLeaf, .5 + .22 * leaves.length), span = 1 - Math.cos(cap), radii = [], holds = [];
          const seats = leaves.length + light.length, cuts = [];
          let room = 0, done = 0, sum = 0;
          for (let d = K.first * u; room < seats; d += K.shell * u) { const here = span * d * d / (.138 * K.pitch * K.pitch * u * u); radii.push(d); holds.push(here); room += here; }
          for (let s = 0; s < radii.length; s++) { sum += holds[s]; cuts.push(s === radii.length - 1 ? seats : Math.round(seats * sum / room)); }
          // the light groups go round the middle of the outer shell (the root's equator), evenly among the leaves
          const start = radii.length > 1 ? cuts[radii.length - 2] : 0;
          leaves = leaves.slice();
          light.forEach((kid, i) => leaves.splice(Math.min(leaves.length, start + Math.round((i + .5) * (seats - start) / light.length)), 0, kid));
          // A handful of leaves round the root stand evenly on one level ring a little above it. The camera looks
          // down on a level ring from the same height at every turn, so a tiny tree is the same small figure, its
          // root in the middle, whichever way the sky is turned, and its leaves are never in one line (a ring that
          // leans is seen edge-on twice a turn). Two leaves make a V, not a bar through the root.
          const ring = first && n <= K.ring[2] && radii.length === 1 && seats <= K.ring[0];
          for (let s = 0; s < radii.length; s++) {
            const upTo = cuts[s], count = upTo - done;
            for (let j = 0; j < count; j++) {
              // a few leaves round the root keep near its equator, where a wide stage has room
              const a = ring ? turn + (count === 2 ? j * 2.3 : j * TAU / count) : j * GOLD + turn + s * 2.1;
              const c = ring ? K.ring[1] : (1 - span * (j + .5) / count) * (first ? Math.min(1, (.35 + .08 * count) * tall) : 1), r = Math.sqrt(Math.max(0, 1 - c * c));
              const kid = leaves[done + j], dir = [r * Math.cos(a), r * Math.sin(a), c];
              if (kids[kid].length) seat(kid, dir, radii[s] + K.gap * u); else plan.seats.push({id: kid, dir, far: radii[s]});
            }
            done = upTo;
          }
          plan.halo = radii[radii.length - 1] + K.leaf * u;
        }
        if (groups.length === 1) aside(groups[0], plan.halo + K.gap * u + Math.max(plans[groups[0]].halo, .9 * plans[groups[0]].back));
        else if (groups.length) {
          // Groups: each as near as its balloon allows; all are moved out together until the angles they fill fit the
          // cone. The cone: wider for more groups, and wider again, up to the whole sphere, for a subtree that is most
          // of its parent's.
          const narrow = Math.min(K.capGroup[1], K.capGroup[0] + (K.capGroup[1] - K.capGroup[0]) * (groups.length - 2) / 8), part = share(id);
          const cap = first ? Math.PI : narrow + (Math.PI - narrow) * part * part, span = K.fill * (1 - Math.cos(cap));
          if (few) groups.push(...leaves);
          const least = groups.map(kid => kids[kid].length ? plan.halo + K.gap * u + .9 * plans[kid].back : K.first * u);
          const angleAt = (kid, far) => Math.asin(Math.min(.98, plans[kid].claim / (far + plans[kid].claim - plans[kid].back)));
          let far = least, angle = [], stretch = 1;
          const filled = scale => angle.reduce((sum, a) => sum + 1 - Math.cos(Math.min(1.5, a * scale)), 0);
          for (let round = 0; round < 30; round++) {
            far = least.map(d => d * stretch); angle = groups.map((kid, k) => angleAt(kid, far[k]));
            if (filled(1) <= span) break;
            stretch *= 1.12;
          }
          // A light group among heavy ones is not sent out as far as they are: its limb is as long as its own tuft
          // asks. On a big tree the root's groups keep a trunk, so the middle and its names do not pile up.
          far = far.map((d, k) => {
            const p = plans[groups[k]], to = Math.min(d, Math.max(least[k], K.limb * (plan.halo + K.gap * u + p.ball)));
            return first && kids[groups[k]].length ? Math.max(to, big * K.trunk * p.ball) : to;
          });
          angle = groups.map((kid, k) => angleAt(kid, far[k]));
          // What room the cone has left is shared out in proportion (a group's cone only up to `widen`).
          let lo = 1, hi = first ? 12 : K.widen;
          if (filled(hi) > span) for (let round = 0; round < 20; round++) { const mid = (lo + hi) / 2; if (filled(mid) <= span) lo = mid; else hi = mid; } else lo = hi;
          const dirs = spread(angle.map(a => Math.min(1.5, a * lo)), cap, turn + 1.3);
          // the root's groups lean toward its equator on a wide stage, and toward its poles on a tall one
          if (first) for (let k = 0; k < dirs.length; k++) dirs[k] = norm([dirs[k][0], dirs[k][1], dirs[k][2] * .7 * tall]);
          groups.forEach((kid, k) => seat(kid, dirs[k], far[k]));
        }
      }
      // The balloon: the smallest sphere, its middle on the heading, round the leaves and the balloons of the groups.
      let reach = 0;
      for (const b of balls) reach = Math.max(reach, b[2]);
      plan.ball = Infinity;
      for (let step = 0; step <= 16; step++) {
        const ahead = first ? 0 : reach * step / 16;
        let ball = plan.halo + ahead;
        for (const b of balls) ball = Math.max(ball, Math.hypot(b[0], b[1], b[2] - ahead) + b[3]);
        if (ball < plan.ball) { plan.ball = ball; plan.ahead = ahead; }
        if (first) break;
      }
      // What it claims of its parent: less than it is when it is large, so big subtrees may run into each other a
      // little; less again for one that is most of its parent's, which is the trunk and stays close; and more for
      // the root's groups on a big tree.
      const small = 2.6 * u0, part = share(id), damp = (level[id] === 1 ? lerp(K.damp, K.dampTop, big * (1 - part)) : K.damp) * (1 - K.close * part * part);
      plan.claim = plan.ball <= small ? plan.ball : small * Math.pow(plan.ball / small, damp);
      plan.back = (plan.ball - plan.ahead) * plan.claim / plan.ball;
      return plan;
    };
    for (let i = n - 1; i >= 0; i--) plans[ids[i]] = planOf(ids[i]);
    if (!solo) plans[HUB] = planOf(HUB);
    // From the root down: a capability's frame is its heading (the root's is straight up, so its equator lies flat).
    const todo = [[top, [0, 0, 0], [0, 1, 0]]];
    while (todo.length) {
      const [id, at, heading] = todo.pop();
      if (id !== HUB) pos[id] = at;
      const side = norm(cross(heading, Math.abs(heading[1]) < .95 ? [0, 1, 0] : [1, 0, 0])), lift = cross(heading, side);
      for (const s of plans[id].seats) {
        let d;
        if (s.bend) {
          // a turn round the vertical axis that climbs a little: a chain winds out as an open spiral
          const level2 = Math.hypot(heading[0], heading[2]), hx = level2 > .3 ? heading[0] : Math.cos(turnOf(id)), hz = level2 > .3 ? heading[2] : Math.sin(turnOf(id));
          const c = Math.cos(s.bend), w = Math.sin(s.bend);
          d = norm([hx * c - hz * w, heading[1] * .6 + K.climb, hx * w + hz * c]);
        } else d = [side[0] * s.dir[0] + lift[0] * s.dir[1] + heading[0] * s.dir[2], side[1] * s.dir[0] + lift[1] * s.dir[1] + heading[1] * s.dir[2], side[2] * s.dir[0] + lift[2] * s.dir[1] + heading[2] * s.dir[2]];
        const to = [at[0] + d[0] * s.far, at[1] + d[1] * s.far, at[2] + d[2] * s.far];
        // a group's heading: the way it was reached, turned round the vertical axis, more for a heavy one
        const turned = K.swirl + K.bend * share(s.id), cs = Math.cos(turned), sn = Math.sin(turned);
        todo.push([s.id, to, s.bend ? d : [d[0] * cs - d[2] * sn, d[1], d[0] * sn + d[2] * cs]]);
      }
    }
    const P = ids.map(id => pos[id]);
    for (const id of ids) unit[id] = own(id);
    // Toward the stage's shape. Seen from above, a long scene is widened across its length, toward a disc; then the
    // heights are scaled: about four tenths of the radius on a wide stage, more than the radius on a tall one.
    let mx = 0, mz = 0, sxx = 0, szz = 0, sxz = 0;
    for (const p of P) { mx += p[0] / n; mz += p[2] / n; }
    for (const p of P) { sxx += (p[0] - mx) * (p[0] - mx); szz += (p[2] - mz) * (p[2] - mz); sxz += (p[0] - mx) * (p[2] - mz); }
    const half = (sxx + szz) / 2, rooted = Math.sqrt(Math.max(0, half * half - (sxx * szz - sxz * sxz))), long = half + rooted, short = half - rooted;
    if (n > 3 && short > 1e-9 && long > short * 1.02) {
      const a = Math.atan2(long - sxx, sxz || 1e-12), ax = Math.cos(a), az = Math.sin(a), wide = Math.min(K.round, Math.pow(long / short, .375)) - 1;   // (ax, az): the long axis
      for (const p of P) { const across = -(p[0] - mx) * az + (p[2] - mz) * ax; p[0] += -az * across * wide; p[2] += ax * across * wide; }
    }
    let radius = 0, low = Infinity, high = -Infinity;
    for (const p of P) { radius = Math.max(radius, Math.hypot(p[0] - mx, p[2] - mz)); low = Math.min(low, p[1]); high = Math.max(high, p[1]); }
    const want = clamp(lerp(K.spindle, .62, clamp((aspect - .8) / .4, 0, 1)) / aspect, K.squash, 1.6), least = lerp(K.flat[0], K.flat[1], big);
    const most = lerp(K.flat[1], Math.max(K.flat[1], .95 * want / K.squash), clamp((want - K.squash) / .3, 0, 1));
    const squash = high - low > 1e-9 ? clamp(want * radius / ((high - low) / 2), least, most) : 1;
    for (const p of P) p[1] *= squash;
    easeApart(P, ids.map(id => K.near * K.pitch * unit[id]), solo ? 0 : -1);
    if (n > K.apart[4]) {
      // (a group's point is larger than a leaf's and the root's larger again, as they are drawn)
      const span = Math.max(radius, (high - low) * squash / 2), eye = (17 + 21 * clamp((1 / aspect - 1) / .8, 0, 1)) * Math.PI / 180;
      clearOnScreen(P, ids.map(id => K.apart[3] * span * (kids[id].length ? (id === top ? 2 : 1.45) : 1) * 2), solo ? 0 : -1, eye);
      easeApart(P, ids.map(id => K.near * K.pitch * unit[id]), solo ? 0 : -1);      // and none nearer in space for it
    }
    // A chain has no heart: it turns round its middle. So does a big tree, which must fill the stage to be read.
    const leash = solo && kids[top].length === 1 ? 1 : clamp((n - K.small[0]) / (K.small[1] - K.small[0]), 0, 1);
    const origin = originOf(P, solo ? 0 : -1, leash);
    for (const p of P) { p[0] -= origin[0]; p[1] -= origin[1]; p[2] -= origin[2]; }
    return {ids, pos, unit, kin, leash};
  }

  /* A selection's places, taken from the whole tree's so that what is kept moves little: every kept capability
     keeps its direction from its nearest kept ancestor, and its limb is shortened by as much as what it carries
     and what it stands clear of have shrunk (a group that lost most of its leaves comes in; one that lost none
     stays), so what stays is one picture and not a few far clumps. Then pairs are eased apart and the scene is
     centred again. Returns the places in the order of `kin.ids`. */
  function select(whole, kin) {
    const ids = kin.ids, n = ids.length, W = whole.pos, all = whole.kin, reach = bare(), shell = bare(), off = bare(), vec = bare(), P = bare();
    // In the whole tree: how far below each capability its subtree reaches, and how far its own leaves stand.
    for (const id of whole.ids) {
      let above = all.up[id];
      if (above !== null && !all.kids[id].length) shell[above] = Math.max(shell[above] || 0, far3(W[id], W[above]));
      for (let steps = 0; above != null && steps < whole.ids.length; steps++) { reach[above] = Math.max(reach[above] || 0, far3(W[id], W[above])); above = all.up[above]; }
    }
    for (let i = n - 1; i >= 0; i--) {
      const id = ids[i], mine = off[id] = [[0, 0, 0]], air = CONE.first * whole.unit[id];
      let ring = 0;
      for (const kid of kin.kids[id]) if (!all.kids[kid].length && all.up[kid] === id) ring = Math.max(ring, far3(W[kid], W[id]));
      for (const kid of kin.kids[id]) {
        const v = [W[kid][0] - W[id][0], W[kid][1] - W[id][1], W[kid][2] - W[id][2]], long = Math.hypot(v[0], v[1], v[2]) || 1;
        let holds = 0;
        for (const o of off[kid]) holds = Math.max(holds, Math.hypot(o[0], o[1], o[2]));
        const k = all.kids[kid].length ? clamp((holds + ring + air) / ((reach[kid] || 0) + (shell[id] || 0) + air), Math.min(1, 1.2 * air / long), 1) : 1;
        vec[kid] = [v[0] * k, v[1] * k, v[2] * k];
        for (const o of off[kid]) mine.push([vec[kid][0] + o[0], vec[kid][1] + o[1], vec[kid][2] + o[2]]);
      }
    }
    for (const id of ids) { const above = kin.up[id]; P[id] = above === null ? W[id].slice() : [P[above][0] + vec[id][0], P[above][1] + vec[id][1], P[above][2] + vec[id][2]]; }
    const out = ids.map(id => P[id]), heart = kin.tops.length === 1 ? 0 : -1;
    easeApart(out, ids.map(id => CONE.near * CONE.pitch * whole.unit[id]), heart);
    // The scene is centred again, but gently: its turning point moves no more than a quarter of its radius.
    const origin = originOf(out, heart, whole.leash);
    let radius = 0;
    for (const p of out) radius = Math.max(radius, far3(p, origin));
    const shift = Math.hypot(origin[0], origin[1], origin[2]), part = shift > 1e-9 ? Math.min(1, .25 * radius / shift) : 0;
    origin[0] *= part; origin[1] *= part; origin[2] *= part;
    for (const p of out) { p[0] -= origin[0]; p[1] -= origin[1]; p[2] -= origin[2]; }
    return out;
  }

  const grown = typeof WeakMap === "function" ? new WeakMap() : null;
  /* Where each kept capability stands in space, the same for the same tree, seed, selection and stage shape.
     options: seed; keep (a Set or a list of ids to lay out: the others get no place; absent: all); aspect (the
     stage's width over its height, 1.6 when absent: the scene is a disc for a wide stage and a spindle for a tall
     one); cap (small stars in all). The whole tree is laid out once (grow) and a selection is derived from that
     (select), so a kept capability stands near where it stood. The small stars go on a shell round their
     capability, no wider than the room it has. All of it is scaled so that the farthest point is 1 from the
     origin (extent), which is where the scene turns: near the root, toward the middle of the footprint. A layout
     is any function of this shape: the view asks nothing more of it. */
  function layout3d(tree, options) {
    const opt = options || {}, keep = asSet(opt.keep), pos = bare(), sats = bare();
    if (!tree || !Array.isArray(tree.nodes) || !tree.byId) return {pos, sats, extent: 1};
    const seed = String(opt.seed == null ? "nanolize" : opt.seed), aspect = Math.round(clamp(finite(opt.aspect, 1.6), .3, 3) * 20) / 20;
    const key = tree.nodes.length + "\n" + aspect + "\n" + seed;
    let whole = grown && grown.get(tree);
    if (!whole || whole.key !== key) { whole = grow(tree, seed, aspect); whole.key = key; if (grown) grown.set(tree, whole); }
    const kin = keep ? family(tree, keep) : whole.kin, ids = kin.ids, n = ids.length;
    if (!n) return {pos, sats, extent: 1};
    const P = n < whole.ids.length ? select(whole, kin) : ids.map(id => whole.pos[id].slice());
    // The small stars: a shell round each capability, flattened like the scene, no wider than the room it has.
    const share = quota(tree, keep, opt.cap);
    let reach = 0, halo = 0;
    for (let i = 0; i < n; i++) {
      const id = ids[i], count = share[id] || 0, p = P[i], mine = sats[id] = [];
      pos[id] = p; reach = Math.max(reach, Math.hypot(p[0], p[1], p[2]));
      if (!count) continue;
      let room = 9e9;
      for (let j = 0; j < n; j++) if (j !== i) room = Math.min(room, far3(p, P[j]));
      const shell = Math.min(CONE.stars * whole.unit[id] * (.7 + .05 * Math.sqrt(count)), room * .45), rnd = dice(seedOf(seed + "\nstars\n" + id)), turn = rnd() * TAU;
      for (let s = 0; s < count; s++) {
        const y = 1 - 2 * (s + .5) / count, r = Math.sqrt(Math.max(0, 1 - y * y)), a = s * GOLD + turn, far = shell * (.6 + .55 * rnd());
        const at = [p[0] + r * Math.cos(a) * far, p[1] + y * far * .68, p[2] + r * Math.sin(a) * far];
        mine.push(at); halo = Math.max(halo, Math.hypot(at[0], at[1], at[2]));
      }
    }
    // One capability alone is a bright cluster a third of the scene wide, not seven specks at the stage's edges.
    const k = n === 1 ? (halo > 1e-9 ? .35 / halo : 1) : 1 / Math.max(reach, halo, 1e-9);
    for (const id of ids) for (const p of [pos[id]].concat(sats[id])) { p[0] *= k; p[1] *= k; p[2] *= k; }
    return {pos, sats, extent: 1};
  }

  /* The flat tree's numbers (CSS px). A stage narrower than `narrow` is a phone: one column, rows a finger can hit. */
  const FLAT = {
    narrow: 640,
    pitch: [24, 32], touch: 40,     // a row's height: from a big tree to a small one on a desktop; on a phone
    type: [12, 14],                 // the size of the names that goes with it
    padX: 24, padNarrow: 12, top: 16, bottom: 20,
    under: 22,                      // below the root's row: where the hairlines run across to the columns
    gap: 30,                        // between two columns
    step: 18, stepLeast: 8,         // the indent of one level, and the least it shrinks to in a deep tree
    lead: 16, leadTouch: 22,        // before the tick box: where a group's fold mark stands
    box: 14, boxTouch: 18,          // the tick box
    column: [200, 300, 420],        // a column is planned for what nine names in ten need, within the first two; it never grows past the third
    columns: 6, rowsLeast: 12,      // no more columns than this, and none planned shorter than this many rows
    count: 34,                      // room after a group's name for its count
    nameLeast: 120,                 // the room a name keeps however deep its row is
    stages: 1, stagesNarrow: 2,     // how tall the first view may be, in stages
    wrap: 12, cells: [4, 3], cellRows: 4      // a run of more leaves than `wrap` wraps into columns (at most: desktop, phone), each of at least `cellRows`
  };
  // The width a name takes at `size` px, without a canvas: a CJK character a whole em, others a little over half.
  function textWidth(text, size) {
    let w = 0;
    for (const ch of String(text)) w += ch.codePointAt(0) > 0x2E7F ? 1 : .55;
    return w * size;
  }

  /* The same tree flat, for choosing a scope: an outline in columns with the lines of a tree. One layout for every
     size. The root is one row at the top, in the middle; a hairline goes down from it and across to the head of
     every column, and down each column to the root's own children: its leaves first, a block of their own, then
     each of its groups, a block. Inside a block a child stands one step to the right under its parent, joined by
     the short elbow of an outline; a parent's leaves come before its groups, and a long run of leaves wraps into
     several columns inside its block (read down, then across). Blocks fill the stage's columns one after another;
     a group taller than a stage runs on into the next column under a caption row that names it. A small tree
     stands in the middle of the stage with taller rows and larger names. On a phone there is one column as wide
     as the stage and every row is 40 px tall.

     options: width, height (the stage); collapsed (the groups folded: a Set or a list, obeyed as given even when
     empty; absent or null: the layout folds what it must for the tree to fit one stage, two on a phone: the
     deepest groups first and of those the largest); measure (text, px) -> width, in place of an estimate.

     Returns pos {id: [x, y]} (the middle of each row's tick box), size [w, h], links [[parent, child], ...] and:
       rows       [{id, x, y, w, h, depth, group, folded, hidden, count, column, band}, ...] in reading order: each
                  row's box (the whole row is the target), its depth below the root, whether it is a group, whether
                  it is folded, how many capabilities it hides, how many it holds, the column and the band it is in
       collapsed  the folded groups in effect, a list (the layout's own choice when none was given: `chosen`)
       continued  [{of, x, y, w, h, depth, column}, ...] the caption rows: the group that goes on in that column
       lines      [[x0, y0, x1, y1, ...], ...] the hairlines: the root's trunk and the rail across, a rail down
                  from each parent's fold mark, a stub to each child
       row, type  a row's height and the size of the names, px; lead, box: from a row's left edge to its tick box,
                  and the box's size; columns {n, width, x: [...], bands}; kind "outline"
     The columns and the height they are cut for come from the first view (the layout's own folds) alone, so
     opening or closing a group moves only what comes after it; what an opened group pushes out of the last
     column goes on in a second band of the same columns, below. */
  function layout2d(tree, options) {
    const opt = options || {}, F = FLAT, width = Math.max(120, finite(opt.width, 960)), height = Math.max(0, finite(opt.height, 0));
    const measure = typeof opt.measure === "function" ? opt.measure : textWidth, given = opt.collapsed == null ? null : asSet(opt.collapsed);
    const byId = (tree && tree.byId) || bare(), pos = bare(), links = [], rows = [], lines = [], continued = [];
    const narrow = width < F.narrow, lead = narrow ? F.leadTouch : F.lead, box = narrow ? F.boxTouch : F.box, padX = narrow ? F.padNarrow : F.padX;
    const out = {pos, size: [width, 0], links, kind: "outline", row: 0, type: F.type[0], lead, box, rows, lines, continued, collapsed: [], chosen: !given, columns: {n: 0, width: 0, x: []}};
    if (!tree || tree.root == null || !byId[tree.root]) return out;

    // The tree as lookups: a parent's leaves before its groups, depth below the root, how many each holds.
    const rootId = tree.root, kids = bare(), depth = bare(), below = bare(), order = [];
    for (const todo = [[rootId, 0]]; todo.length;) {
      const [id, d] = todo.pop(), node = byId[id];
      if (id in depth) continue;
      const mine = (node.children || []).filter(kid => byId[kid] && !(kid in depth) && kid !== id), isGroup = kid => (byId[kid].children || []).length > 0;
      kids[id] = mine.filter(kid => !isGroup(kid)).concat(mine.filter(isGroup));
      depth[id] = d; order.push(id);
      for (let i = kids[id].length - 1; i >= 0; i--) todo.push([kids[id][i], d + 1]);
    }
    for (let i = order.length - 1; i >= 0; i--) below[order[i]] = kids[order[i]].reduce((sum, kid) => sum + 1 + below[kid], 0);
    const group = id => kids[id].length > 0, label = id => String(byId[id].label || id);
    const deepest = order.reduce((most, id) => Math.max(most, depth[id]), 0);

    // The columns: planned for the width nine names in ten need, as many as fit.
    const nameOf = bare();
    for (const id of order) nameOf[id] = measure(label(id), F.type[0]);
    const needOf = id => Math.max(0, depth[id] - 1) * F.step + lead + box + 8 + nameOf[id] + (group(id) ? F.count : 8);
    const needs = order.slice(1).map(needOf).sort((a, b) => a - b), room = width - 2 * padX;
    const planned = narrow ? room : clamp(needs.length ? needs[Math.min(needs.length - 1, Math.floor(needs.length * .9))] : 0, F.column[0], Math.min(F.column[1], room));
    const most = narrow ? 1 : clamp(Math.floor((room + F.gap) / (planned + F.gap)), 1, F.columns);
    const base = narrow ? F.touch : F.pitch[0], stage = height > 0 ? height : 900, head = F.top + base + F.under;
    const perStage = Math.max(6, Math.floor((stage - head - F.bottom) / base));
    const budget = Math.max(6, Math.floor(((narrow ? F.stagesNarrow : F.stages) * stage - head - F.bottom) / base));
    const stepPlan = deepest * F.step > planned * .45 ? Math.max(F.stepLeast, Math.floor(planned * .45 / Math.max(1, deepest))) : F.step;
    const insetPlan = d => Math.min(Math.max(0, d) * stepPlan, Math.max(0, planned - F.nameLeast - lead - box));

    /* The leaves of one parent as lines. A long run whose names are short wraps: as many cells across as the
       planned column has room for (what nine names in ten of the run need), read down, then across. */
    const runs = bare();
    const runOf = (parent, d) => {
      if (runs[parent]) return runs[parent];
      const leaves = kids[parent].filter(kid => !group(kid));
      let across = 1;
      if (leaves.length > F.wrap) {
        // (the names may be written larger than planned, when the tree turns out small: the cells allow for it)
        const wide = leaves.map(kid => nameOf[kid]).sort((a, b) => a - b), cell = lead + box + 8 + wide[Math.min(wide.length - 1, Math.floor(wide.length * .9))] * (narrow ? 1 : F.type[1] / F.type[0]) + 10;
        across = clamp(Math.floor((planned - insetPlan(d)) / cell), 1, Math.min(F.cells[narrow ? 1 : 0], Math.ceil(leaves.length / F.cellRows)));
      }
      const tall = Math.ceil(leaves.length / across), list = [];
      for (let r = 0; r < tall; r++) {
        const cells = [];
        for (let c = 0; c < across && r + c * tall < leaves.length; c++) cells.push(leaves[r + c * tall]);
        list.push({cells, d, of: parent, across});
      }
      return runs[parent] = list;
    };

    /* The outline for a set of folded groups, as the units a column takes whole. A unit is one line of a run, a
       folded group, a block (a group that fits a column even with everything under it open; it is never split),
       and before any of them the headings of the sections it opens (a section: a group too tall for a column,
       whose members are units in their turn). Which a group is does not depend on what is folded, so folding
       never changes how what comes before is cut. `before` and `after` ask for half a row of air on that side. */
    const open0 = bare();                     // the rows each group takes with everything under it open
    for (let i = order.length - 1; i >= 0; i--) {
      const id = order[i];
      open0[id] = 1 + (group(id) ? runOf(id, depth[id]).length + kids[id].reduce((sum, kid) => sum + (group(kid) ? open0[kid] : 0), 0) : 0);
    }
    const unitsFor = folded => {
      const open = id => group(id) && !folded.has(id), units = [];
      let heads = [];
      const push = (list, before, after) => {
        if (heads.length) { list = heads.concat(list); before = true; heads = []; }
        units.push({lines: list, before, after});
      };
      const one = (id, d, of) => ({cells: [id], d, of, across: 1});
      const block = (id, d, of, into) => {
        into.push(one(id, d, of));
        if (!open(id)) return;
        for (const line of runOf(id, d + 1)) into.push(line);
        for (const kid of kids[id]) if (group(kid)) block(kid, d + 1, id, into);
      };
      const members = (id, d) => {
        const run = runOf(id, d);
        run.forEach((line, i) => push([line], false, i === run.length - 1));
        for (const kid of kids[id]) if (group(kid)) walk(kid, d, id);
      };
      const walk = (id, d, of) => {
        if (!open(id)) { push([one(id, d, of)], false, false); return; }
        if (open0[id] <= perStage) { const list = []; block(id, d, of, list); push(list, true, true); return; }
        heads.push(one(id, d, of));
        // a long chain of sections is let go in pieces, so that it too can run on into the next column
        if (heads.length >= Math.max(3, perStage >> 1)) { units.push({lines: heads, before: true, after: false}); heads = []; }
        members(id, d + 1);
        if (heads.length) { units.push({lines: heads, before: true, after: false}); heads = []; }
        if (units.length) units[units.length - 1].after = true;
      };
      if (open(rootId)) members(rootId, 0);
      return units;
    };
    /* Units into columns, in order, each column filled up to `cap` (in half rows) before the next begins. A column
       that begins inside a group keeps its first row for the caption (the first column too when `inside` says that
       it goes on from a column before these). */
    const fill = (units, cap, inside) => {
      const cols = [[]];
      let used = 0, tallest = 0;
      for (const unit of units) {
        let col = cols[cols.length - 1];
        const size = unit.lines.length * 2, air = () => col.length && (col[col.length - 1].unit.after || unit.before) ? 1 : 0;
        if (col.length && used + air() + size > cap) { cols.push(col = []); used = 0; }
        const caption = !col.length && (cols.length > 1 || inside === true) && unit.lines[0].d > 0, at = used + (caption ? 2 : air());
        col.push({unit, at, caption});
        used = at + size; tallest = Math.max(tallest, used);
      }
      return {cols, tall: tallest};
    };
    // The least height at which the units fit `n` columns.
    const leastCap = (units, n, inside) => {
      let low = units.reduce((tall, unit) => Math.max(tall, unit.lines.length * 2), 2), high = units.reduce((sum, unit) => sum + unit.lines.length * 2 + 3, 2);
      while (low < high) { const mid = (low + high) >> 1; if (fill(units, mid, inside).cols.length <= n) high = mid; else low = mid + 1; }
      return low;
    };
    /* The groups folded in the first view: while the outline does not fit its stage, fold one more of the open
       groups that hide nothing but single rows: the deepest, and of those the one with the most rows under it.
       What the owner must keep stays open longest, since that is the core a scope is chosen round: of those
       groups, the ones that hold no required capability are folded first, then the ones that hold some, and one
       all of whose capabilities are required only when no other is left to fold. A tree that marks nothing as
       required (or everything) folds by depth and size alone. What room is left goes back to the groups folded
       last, so to the required ones first. */
    const need = bare();                      // 0: no required capability under the group, 1: some, 2: every one
    for (let i = order.length - 1, asked = bare(), held = bare(); i >= 0; i--) {
      const id = order[i], mine = group(id);
      asked[id] = mine ? kids[id].reduce((sum, kid) => sum + asked[kid], 0) : byId[id].required === true ? 1 : 0;
      held[id] = mine ? kids[id].reduce((sum, kid) => sum + held[kid], 0) : 1;
      need[id] = !asked[id] ? 0 : asked[id] < held[id] ? 1 : 2;
    }
    const suggested = () => {
      const folded = new Set(), fits = () => fill(unitsFor(folded), budget * 2).cols.length <= most;
      while (!fits()) {
        let best = null, score = -1;
        for (const id of order) {
          if (id === rootId || !group(id) || folded.has(id) || kids[id].some(kid => group(kid) && !folded.has(kid))) continue;
          const mine = (2 - need[id]) * 1e9 + depth[id] * 1e6 + kids[id].length;
          if (mine >= score) { best = id; score = mine; }
        }
        if (best === null) break;
        folded.add(best);
      }
      for (const id of Array.from(folded).reverse()) {
        if (folded.has(byId[id].parent)) continue;
        folded.delete(id);
        if (!fits()) folded.add(id);
      }
      return folded;
    };

    /* The columns of the first view and the height they are cut for: whole stages for a tree that had to fold, an
       even share for a smaller one. This view's units then fill those columns in order; what does not fit them
       runs on in a second band of the same columns below the first (and a third...), the last band shared evenly
       over its columns. So nothing that comes before an opened group moves, and no column is taller than a stage. */
    const first = suggested(), folded = given || first, units0 = unitsFor(first), units = given ? unitsFor(folded) : units0;
    const lines0 = units0.reduce((sum, unit) => sum + unit.lines.length, 0), n0 = clamp(Math.ceil(lines0 / F.rowsLeast), 1, most);
    const cap0 = narrow ? Infinity : Math.max(leastCap(units0, n0), Math.min(first.size ? budget : F.rowsLeast, perStage) * 2);
    const view0 = fill(units0, cap0), n = narrow ? 1 : clamp(view0.cols.length, 1, most);
    let cols = given ? fill(units, cap0).cols : view0.cols;
    if (cols.length > n) {
      const kept = (Math.ceil(cols.length / n) - 1) * n, rest = [];
      for (const col of cols.slice(kept)) for (const item of col) rest.push(item.unit);
      cols = cols.slice(0, kept).concat(fill(rest, leastCap(rest, n, true), true).cols);
    }
    const bandTall = [];                       // each band's height, in half rows
    cols.forEach((col, c) => { const b = Math.floor(c / n), last = col[col.length - 1]; bandTall[b] = Math.max(bandTall[b] || 0, last ? last.at + last.unit.lines.length * 2 : 0); });
    const placed = {cols, tall: bandTall.reduce((most2, tall) => Math.max(most2, tall), 0)};

    // A small tree has taller rows and larger names: the tallest column of its first view takes up to seven tenths of
    // the stage. (The first view's, so that the rows do not change size when a group is opened or closed.)
    const pitch = narrow ? F.touch : clamp(Math.floor(.7 * (stage - head - F.bottom) / Math.max(1, view0.tall / 2)), F.pitch[0], F.pitch[1]);
    const type = narrow ? F.type[1] : Math.round((F.type[0] + (F.type[1] - F.type[0]) * (pitch - F.pitch[0]) / (F.pitch[1] - F.pitch[0])) * 2) / 2, grown = type / F.type[0];
    const widest = Math.min(F.column[2], needs.length ? needs[needs.length - 1] : 0) * grown;
    const columnWidth = narrow ? room - F.step : Math.floor(Math.min((room - (n - 1) * F.gap) / n, Math.max(planned * grown, widest)));
    const left = narrow ? padX + F.step : padX + Math.max(0, Math.floor((room - n * columnWidth - (n - 1) * F.gap) / 2)), columnX = [];
    for (let c = 0; c < n; c++) columnX.push(left + c * (columnWidth + F.gap));
    const step = deepest * F.step > columnWidth * .45 ? Math.max(F.stepLeast, Math.floor(columnWidth * .45 / Math.max(1, deepest))) : F.step;
    const inset = d => Math.min(Math.max(0, d) * step, Math.max(0, columnWidth - F.nameLeast - lead - box));
    const rail = (c, d) => columnX[c % n] + inset(d) - step + lead / 2;   // where the line to the children at indent d runs down: under their parent's fold mark

    // Places. The root's row stands in the middle on a desktop and is as wide as its name; on a phone it is the first row.
    const rootW = narrow ? room : Math.min(room, Math.ceil(lead + box + 8 + nameOf[rootId] * grown * 1.15 + F.count + 8)), rootX = narrow ? padX : Math.round((width - rootW) / 2);
    const firstY = F.top + pitch + F.under, at = bare(), rowOf = bare(), bandY = [];
    bandTall.forEach((tall, b) => { bandY.push(b ? bandY[b - 1] + bandTall[b - 1] * pitch / 2 + pitch + F.under : firstY); });
    const add = (id, x, y, w, column) => {
      const shut = group(id) && folded.has(id);
      const row = {id, x, y, w, h: pitch, depth: depth[id], group: group(id), folded: shut, hidden: shut ? below[id] : 0, count: below[id], column: column < 0 ? -1 : column % n, band: column < 0 ? 0 : Math.floor(column / n)};
      rows.push(row); rowOf[id] = row; at[id] = column; pos[id] = [x + lead + box / 2, y + pitch / 2];
    };
    add(rootId, rootX, F.top, rootW, -1);
    const kin = [];                           // each column's families: a parent and its children there, in order
    placed.cols.forEach((col, c) => {
      const seen = bare();
      for (const item of col) {
        item.unit.lines.forEach((line, i) => {
          const y = bandY[Math.floor(c / n)] + (item.at + 2 * i) * pitch / 2, left0 = columnX[c % n], x0 = left0 + inset(line.d), cell = (left0 + columnWidth - x0) / line.across;
          line.cells.forEach((id, j) => {
            add(id, x0 + j * cell, y, cell, c);
            let family = seen[line.of];
            if (!family) kin.push(family = seen[line.of] = {of: line.of, c, d: line.d, kids: [], more: []});
            (j ? family.more : family.kids).push({id, j, x: x0 + j * cell});
          });
        });
        if (item.caption) {
          const line = item.unit.lines[0], x = columnX[c % n] + inset(line.d - 1);
          continued.push({of: line.of, x, y: bandY[Math.floor(c / n)] + (item.at - 2) * pitch / 2, w: columnX[c % n] + columnWidth - x, h: pitch, depth: depth[line.of], column: c % n, slot: c});
        }
      }
    });
    for (const id of order) if (id !== rootId && pos[id]) links.push([byId[id].parent in pos ? byId[id].parent : rootId, id]);

    /* The hairlines. From the root: down, across to every column that holds one of its children, and down that
       column. A later band has a line across its own top, reached by one line down the left edge of the columns. */
    const captionAt = bare(), busY = bandY.map((y, b) => Math.round(b ? y - F.under / 2 : F.top + pitch + F.under / 2) + .5);
    for (const item of continued) captionAt[item.slot + "\n" + item.of] = item;
    const tops = kin.filter(family => family.of === rootId);
    if (tops.length && !narrow) {
      const mid = Math.round(width / 2) + .5, spine = Math.round(rail(0, 0)) + .5, lowest = tops.reduce((most2, family) => Math.max(most2, Math.floor(family.c / n)), 0);
      lines.push([mid, F.top + pitch - 2, mid, busY[0]]);
      if (lowest > 0) lines.push([spine, busY[0], spine, busY[lowest]]);
      for (let b = 0; b <= lowest; b++) {
        const xs = tops.filter(family => Math.floor(family.c / n) === b).map(family => rail(family.c, 0));
        if (b === 0) xs.push(mid);
        if (lowest > b || b > 0) xs.push(spine);
        if (xs.length > 1) lines.push([Math.round(Math.min(...xs)) + .5, busY[b], Math.round(Math.max(...xs)) + .5, busY[b]]);
      }
    }
    for (const family of kin) {
      const x = Math.round(rail(family.c, family.d)) + .5, parent = rowOf[family.of], caption = captionAt[family.c + "\n" + family.of];
      const last = family.kids.length ? rowOf[family.kids[family.kids.length - 1].id] : null;
      const from = family.of === rootId ? (narrow ? F.top + pitch - 4 : busY[Math.floor(family.c / n)]) : parent && at[family.of] === family.c ? parent.y + pitch - 5
        : caption ? caption.y + pitch - 5 : bandY[Math.floor(family.c / n)] - 6;
      if (last) lines.push([x, from, x, last.y + pitch / 2]);
      for (const kid of family.kids) { const row = rowOf[kid.id], y = row.y + pitch / 2; lines.push([x, y, row.x + (row.group ? -1 : lead - 3), y]); }
      if (!family.more.length) continue;
      // A wrapped run: one line along its top to each further column of cells, and a rail down that column.
      const firstRow = rowOf[family.kids[0].id], top = firstRow.y + 1.5, cellsAt = bare();
      for (const kid of family.more) (cellsAt[kid.j] = cellsAt[kid.j] || []).push(kid);
      let reachX = x;
      for (const j of Object.keys(cellsAt)) {
        const list = cellsAt[j], rx = Math.round(list[0].x + 3) + .5, end = rowOf[list[list.length - 1].id];
        reachX = Math.max(reachX, rx);
        lines.push([rx, top, rx, end.y + pitch / 2]);
        for (const kid of list) { const row = rowOf[kid.id], y = row.y + pitch / 2; lines.push([rx, y, row.x + lead - 3, y]); }
      }
      lines.push([x, top, reachX, top]);
    }

    // A tree whose first view is shorter than the stage stands four tenths of the way down what is left.
    const tall0 = (view0.tall ? firstY + view0.tall * pitch / 2 : F.top + pitch) + F.bottom, down = height > tall0 ? Math.floor((height - tall0) * .4) : 0;
    let tall = (bandY.length ? bandY[bandY.length - 1] + bandTall[bandTall.length - 1] * pitch / 2 : F.top + pitch) + F.bottom + down;
    if (down) {
      for (const row of rows) { row.y += down; pos[row.id][1] += down; }
      for (const item of continued) item.y += down;
      for (const line of lines) for (let i = 1; i < line.length; i += 2) line[i] += down;
    }
    for (const item of continued) delete item.slot;
    if (height > tall) tall = height;
    out.size = [width, tall]; out.row = pitch; out.type = type; out.collapsed = order.filter(id => folded.has(id) && pos[id] && group(id));
    out.columns = {n, width: columnWidth, x: columnX, bands: Math.max(1, bandY.length)};
    return out;
  }

  // The groups the flat tree folds by itself for a stage of that size: what layout2d does when no `collapsed` is given.
  function folds(tree, options) {
    const opt = options || {};
    return layout2d(tree, {width: opt.width, height: opt.height, measure: opt.measure}).collapsed;
  }

  /* THE VIEW. What it draws is a list of records, one for each capability it has ever been given and not yet
     dropped. A record holds where the capability comes from and where it goes (v0, v1) in nine channels: its
     place in space (WX, WY, WZ, in extents), its place in the flat tree (FX, FY, px), whether it is part of the
     graph or dust (IN), whether the flat tree shows it (SH: nothing under a collapsed group), whether it
     exists at all (LIFE: one that left the tree fades and is dropped), and whether it is shown as a ghost (GH:
     one the selection left out, drawn where it stood as a faint ring). set() notes what is shown at that moment
     as the new start and the new scene as the new end, and one clock (geo) carries every record across, the
     root's first. The mode is one more number (0 space, 1 flat): the camera loses its tilt and its perspective
     with it while each point slides from where space puts it to its place in the tree. A look has its own,
     shorter clock on each record, so a state can change without the scene moving. Over all of that lies the
     visitor's view of space (the lens): how much the fitted scene is magnified and where it is held, by the
     wheel, two fingers, zoom() or frameOn(); it has a clock of its own too. */
  const DUR = 1.4, LOOK_DUR = .7, SPIN = .07, ROT0 = .55, TILT = 17 * Math.PI / 180, EYE = 3.1, REACH = 22, CEL = 2.6;
  const WX = 0, WY = 1, WZ = 2, FX = 3, FY = 4, IN = 5, SH = 6, LIFE = 7, GH = 8, CHANNELS = 9;
  /* The lens. most: how far the fitted scene is magnified at most; star: the power of the zoom a star grows by
     (at five times the distances it is not five times as large, so a dense tree opens up); dust: the share of
     the zoom the far specks take, which leaves them behind the tree; wheel, pinch: the zoom's rate by a pixel of
     the wheel and of a trackpad's pinch; step, move: the seconds a step of the wheel and a move the page asks for
     take; edge: the room kept free round a framed subtree, px; turns: the sides it is measured from; leaf: the
     least a framed leaf is magnified; tap: two taps this near in time (ms) and place (px) are a double tap. */
  const ZOOM = {most: 5, star: .35, dust: .4, wheel: .0016, pinch: .01, step: .16, move: .6, edge: 30, turns: 24, leaf: 1.5, tap: [350, 32]};
  /* A ghost: its ring's radius in a star's (and the least, px), the ring's strength and its line's (fainter in a
     crowded sky, as the tree's own lines are). Both are well under what a "selected" capability shows, so the
     kept tree still reads as the tree. */
  const GHOST = {size: .85, least: 1.9, ring: .5, line: .12};
  /* The rest: what a selection left out of a run's tree stands round the kept tree as specks of the original's
     white, and goes out as the tree turns green (the homepage's design 14). A speck waits for the kept capability
     nearest to it that has nothing kept under it (its tip): once that one is written (dark green, green or red),
     the speck loses its light evenly and grows smaller, and is gone for as long as its tip stays so. a, size: a
     speck's light and its radius in a kept capability's, before it goes; out: the seconds it takes to go out;
     small: the share of its size it has left when it is out; wait: the specks of one tip go one after another,
     the nearest first, the last one this many seconds after the first. */
  const REST = {a: .4, size: .5, out: 2.6, small: .5, wait: 1.2};
  const WRITTEN = {wrote: true, pass: true, fail: true, kept: true};   // (what is kept as the original's is there from the start)
  const FAINT = .16;      // how much is left of a capability the page does not point at, while it points at others
  const RADIUS = [2.5, 3.5, 6], DUSTS = 190;          // a leaf, a group, the root (px at the usual scale); background specks
  const GLOW = [36, 46, 56], TINY = 20, TINY_TILT = 16;   // the widest glow of each, px (a lone star is not a floodlight); up to where a tree is tiny, and how much higher the camera stands over a handful (degrees)
  const WIDTHS = [.55, .8, 1.25, 4.5, 1.9, 2.7];      // a hairline, a twig, a limb, a band of glow, a bough, the trunk (px)
  const THICK = [.65, .75, .85, .94, 1.04, 1.14];     // a line of the tree is finer far from the eye and broader near it: six steps, too small to be seen as steps
  const SIZE = 1.1;                                   // how much of the perspective a star's size shows: a near star is twice a far one, which tells depth now that brightness tells the state
  /* The names in space. long, short, tight: the lengths a name is written in, columns (tight: a group's last
     resort); most: how many at most; tuft: how far out a group's leaves may stand for its name to stand outside
     them, px (farther out it would read as a leaf's name); gap, beside: the least room between two names' boxes, one above the other and side by side, px, for a name that
     takes a place and for one that keeps its place (a name is 11 px tall in a box of 15: 7 px between boxes is a
     line and a half); fade: how fast a name goes and comes, a second; ahead: the seconds on at which a place taken
     in a turning sky must still be free; rest: the frames one without a place waits before it looks again;
     leaves: up to how many stars in view the leaves are named too, and in a magnified view, where that number
     changes as the sky turns, up to how many they stay named once they are (both times the root of the zoom);
     more: the names a magnified view adds for each time the scene is magnified again; held: and for a framed
     subtree, so that the groups round it keep some. */
  const NAMES = {long: 46, short: 30, tight: 20, most: 20, tuft: 84, gap: [7, 4], beside: [10, 6], fade: [12, 7], ahead: [.8, 1.6, 2.4], rest: 5, leaves: [40, 46], more: 3, held: 6};
  const LOTS = [[0, 0], [1, 0], [0, 1], [0, 2], [1, 2], [2, 0]];     // the lots of seats: [where (0 beside the point, 1 outside its tuft, 2 along its limb), what the name may lie over (0 nothing, 1 its own lines, 2 any line)]
  const TRIES = [[0, 0], [0, 1], [1, 0], [1, 1], [2, 0], [2, 1], [0, 2], [1, 2], [2, 2], [3, 1], [3, 2], [4, 1], [4, 2], [5, 1], [5, 2]];     // the order a name looks for a place in: [lot, form (0 long, 1 short, 2 tight)]
  const SEATS = 10;                                   // the seats in a lot (the lots along a limb use six of them)
  const HEART = [1.3, .5];                           // a leaf's firm heart: its size in the leaf's radii, and its strength against the leaf's glow
  const EMPTY = {root: null, nodes: [], byId: bare(), relations: []};
  /* Where the view turns a scene: the middle of its light seen from above, [x, z] in the layout's own units. A
     capability counts once and a little more for each of its small stars (MASS), which are most of what a
     crowded tuft shows. The layout turns a scene near its root, or round the middle of its footprint; a
     selection that keeps one heavy limb and a far light one then stands to one side of the stage for most of
     a turn. Round this point the body of the picture stays at the stage's middle whichever way it is turned. */
  const MASS = .15;
  function middleOf(lay, ids) {
    let sum = 0, x = 0, z = 0;
    for (const id of ids) {
      const p = lay.pos[id];
      if (!p) continue;
      const w = 1 + MASS * ((lay.sats && lay.sats[id]) || []).length;
      sum += w; x += w * p[0]; z += w * p[2];
    }
    return sum > 0 ? [x / sum, z / sum] : [0, 0];
  }
  const signed = typeof WeakMap === "function" ? new WeakMap() : null;
  function sign(tree) {
    let key = signed && signed.get(tree);
    if (key === undefined || key === false || key === null) {
      key = tree.nodes.length + ":" + tree.nodes.map(node => node.id + ">" + node.parent + "#" + node.sats).join("|");
      if (signed) signed.set(tree, key);
    }
    return key;
  }
  const keyOf = set => set ? Array.from(set).sort().join("|") : "*";
  function padOf(value) {
    if (typeof value === "number") return {top: value, right: value, bottom: value, left: value};
    const p = value && typeof value === "object" ? value : {};
    return {top: finite(p.top, 28), right: finite(p.right, 28), bottom: finite(p.bottom, 28), left: finite(p.left, 28)};
  }

  /* mount(canvas, options) -> the view. options, all optional: seed (the layout's, as in set); pad (px kept free
     at the stage's edges: a number or {top, right, bottom, left}; 28); reduced (true or false instead of the
     visitor's prefers-reduced-motion); auto (false: no loop until play()); spin (radians a second; .07); cap (small
     stars in all; 1,200); names (false: no names in space); layout3d, layout2d (functions to use instead of this
     file's, same shape); measure ((text, px) -> width, for the flat tree's names instead of an estimate). The loop starts with the first scene. The view sets the canvas's size in pixels (the
     device's ratio, 2 at most) from the size the page's sheet gives it, and looks after its own resizing.
     On the canvas the visitor points at a capability and clicks or taps it (hover, choose), drags to turn the
     sky or to scroll the flat tree, and in space zooms with the wheel or two fingers and returns to the whole
     scene with a double click on empty sky; the page does the same through zoom() and frameOn(). */
  function mount(canvas, options) {
    const opt = options || {}, ctx = canvas && typeof canvas.getContext === "function" ? canvas.getContext("2d") : null;
    const doc = (canvas && canvas.ownerDocument) || root.document || null, win = (doc && doc.defaultView) || root;
    const heard = {hover: [], choose: [], move: [], view: []}, offs = [], sprites = bare(), recOf = bare(), pens = new Map(), cache = bare();
    const dust = new Float32Array(4 * DUSTS);
    // The dust: specks round and beyond the cloud, each a place in space and how bright; the same in every view.
    for (let i = 0, r = dice(7); i < dust.length; i += 4) {
      const far = 1.1 + Math.sqrt(r()), a = r() * TAU, y = (r() * 2 - 1) * .8;
      dust[i] = far * Math.cos(a); dust[i + 1] = y * far * .7; dust[i + 2] = far * Math.sin(a); dust[i + 3] = r() * r();
    }
    let scene = {tree: EMPTY, states: null, mode: "3d", keep: null, held: null, collapsed: null, seed: opt.seed};
    let recs = [], order = [], rels = [], pad = padOf(opt.pad), W = 0, H = 0, dpr = 1, tilt = TILT, lean = TILT, over = 0, font = "", fontSize = 11;
    let inset = {top: 0, right: 0, bottom: 0, left: 0};      // how much of each edge of the canvas lies under a bar of the page: no name is written there
    let T = 0, step = 0, phase = 0, dragged = 0, spin = 0, scroll = 0, scrollMax = 0, flatTall = 0;
    let geo = {t0: 0, dur: 0}, m0 = 0, m1 = 0, fit0 = {s: 1, cx: 0, cy: 0, crowd: 1}, fit1 = fit0, shape = null, geoKey = "", begun = false;
    let hovered = null, pinned = false, pointer = null, drag = null, cel = null, raf = 0, running = false, lastMs = 0, moveKey = 0, dead = false, plan = null;
    let lit = null;      // the capabilities the page points at (emphasize), or null: every other one is drawn faint
    let turns = true;    // turning(false): the sky stands still until it is told to turn again (a drag still turns it by hand)
    /* The lens: every point of the fitted picture p is drawn at z * p + (x, y). zoomTo and panTo are where it is
       going while nothing is framed; framed is the capability frameOn() holds, and follow says how (the point of
       space kept at the stage's middle, or the record of a leaf; off: how far from the middle the visitor moved it;
       fit: the zoom that frames it; ids: what it frames). cam is what was drawn when the move began and its clock,
       lens what the last frame drew. said: what the page was last told. */
    let zoomTo = 1, panTo = [0, 0], framed = null, follow = null, cam = {t0: 0, dur: 0, z: 1, x: 0, y: 0}, lens = {z: 1, x: 0, y: 0}, said = {zoom: 1, framed: null}, viewTree = null;
    let ghostly = false, leafy = false, pinch = null, tap = null;      // ghosts(true); whether a magnified view names leaves; two fingers on the sky; the last tap on empty sky
    const fingers = new Map();

    const calm = () => opt.reduced != null ? !!opt.reduced
      : !!(typeof win.matchMedia === "function" && win.matchMedia("(prefers-reduced-motion: reduce)").matches);
    const emit = (name, detail) => { for (const fn of heard[name].slice()) fn(detail); };
    const stateOf = id => {
      const s = scene.states, entry = !s ? null : typeof s.get === "function" ? s.get(id) : s[id];
      return entry == null ? null : typeof entry === "string" ? {state: entry} : entry;
    };
    // What is laid out in space: the page's selection, or, with none given, every capability the states do not call "out".
    function keptSet() {
      if (scene.keep) return scene.keep;
      if (!scene.states) return null;
      let kept = null;
      for (const node of scene.tree.nodes) {
        const entry = stateOf(node.id);
        if (!entry || entry.state !== "out") continue;
        kept = kept || new Set(scene.tree.nodes.map(one => one.id));
        kept.delete(node.id);
      }
      return kept;
    }

    /* A sprite of that name; `firm`: the same light as a disc with a short soft edge and no skirt, the heart that
       tells a leaf from the small stars round it. */
    function sprite(name, firm) {
      const slot = firm ? name + "." : name;
      if (slot in sprites) return sprites[slot];
      const spec = SPRITES[name], rim = spec.rim.split(","), core = (spec.core || spec.rim).split(",");
      let made = null;
      try {
        made = doc.createElement("canvas"); made.width = made.height = 64;
        const g = made.getContext("2d"), fill = g.createRadialGradient(32, 32, 0, 32, 32, 32);
        const stops = firm ? [[0, 1], [.42, 1], [.7, .45], [1, 0]]
          : spec.bell ? [0, 1, 2, 3, 4, 5, 6, 7, 8].map(o => [o / 8, .6 * (Math.exp(-4 * (o / 8) ** 2) - Math.exp(-4)) / (1 - Math.exp(-4))])
          : [[0, 1], [.11, .74], [.26, .27], [.5, .07], [1, 0]];
        for (const [at, alpha] of stops) {
          const t = Math.min(1, at / .3);       // the heart's color gives way to the rim's three tenths of the way out
          fill.addColorStop(at, "rgba(" + core.map((c, i) => Math.round(lerp(+c, +rim[i], t))).join(",") + "," + alpha.toFixed(4) + ")");
        }
        g.fillStyle = fill; g.fillRect(0, 0, 64, 64);
      } catch (error) { made = null; }          // no second canvas to be had: stamp() draws plain discs instead
      return sprites[slot] = made;
    }
    function stamp(name, x, y, half, alpha, firm) {
      if (!(alpha >= .004) || !(half > .15)) return;
      const img = sprite(name, firm);
      ctx.globalAlpha = Math.min(1, alpha);
      if (img) { ctx.drawImage(img, x - half, y - half, half * 2, half * 2); return; }
      ctx.fillStyle = "rgb(" + SPRITES[name].rim + ")"; ctx.beginPath(); ctx.arc(x, y, Math.max(.5, half * .2), 0, TAU); ctx.fill();
    }
    /* Lines are gathered by ink, strength and width and each lot is stroked once: 0 a straight line, 1 a curve, 2 an
       elbow, 3 a bowed line, 4 a ring, 5 a run of straight pieces. Six widths: a hairline, a twig (to a leaf), a limb
       (to a group), a band of glow, a bough and the trunk (to a group that holds a good part, or most, of the tree);
       `thick` (a step of THICK) makes a line of the tree finer or broader by its distance from the eye. */
    function pen(name, alpha, wide, thick) {
      const level = Math.round(clamp(alpha, 0, 1) * 40);
      if (level < 1) return null;
      const step = thick === undefined ? -1 : thick, key = (INKS.indexOf(name) * 10 + step + 1) * 1000 + wide * 100 + level;
      let lot = pens.get(key);
      if (!lot) pens.set(key, lot = {name, alpha: level / 40, wide, broad: step < 0 ? 1 : THICK[step], data: []});
      return lot.data;
    }
    function stroke() {
      const hair = dpr < 1.5 ? 1.2 : 1;
      ctx.globalAlpha = 1;
      for (const lot of pens.values()) {
        const d = lot.data;
        if (!d.length) continue;
        ctx.strokeStyle = "rgba(" + LIGHT[lot.name] + "," + lot.alpha + ")"; ctx.lineWidth = WIDTHS[lot.wide] * lot.broad * hair; ctx.beginPath();
        for (let i = 0; i < d.length;) {
          const kind = d[i];
          if (kind === 0) { ctx.moveTo(d[i + 1], d[i + 2]); ctx.lineTo(d[i + 3], d[i + 4]); i += 5; }
          else if (kind === 1) { ctx.moveTo(d[i + 1], d[i + 2]); ctx.bezierCurveTo(d[i + 3], d[i + 4], d[i + 5], d[i + 6], d[i + 7], d[i + 8]); i += 9; }
          else if (kind === 2) { ctx.moveTo(d[i + 1], d[i + 2]); ctx.lineTo(d[i + 3], d[i + 4]); ctx.lineTo(d[i + 5], d[i + 6]); i += 7; }
          else if (kind === 3) { ctx.moveTo(d[i + 1], d[i + 2]); ctx.quadraticCurveTo(d[i + 3], d[i + 4], d[i + 5], d[i + 6]); i += 7; }
          else if (kind === 5) { const n = d[i + 1]; ctx.moveTo(d[i + 2], d[i + 3]); for (let j = 1; j < n; j++) ctx.lineTo(d[i + 2 + 2 * j], d[i + 3 + 2 * j]); i += 2 + 2 * n; }
          else { ctx.moveTo(d[i + 1] + d[i + 3], d[i + 2]); ctx.arc(d[i + 1], d[i + 2], d[i + 3], 0, TAU); i += 4; }
        }
        ctx.stroke(); d.length = 0;
      }
    }

    function measure() {
      const box = canvas && typeof canvas.getBoundingClientRect === "function" ? canvas.getBoundingClientRect() : null;
      const w = Math.round(finite(box && box.width, 0) || finite(canvas && canvas.clientWidth, 0) || finite(opt.width, 0));
      const h = Math.round(finite(box && box.height, 0) || finite(canvas && canvas.clientHeight, 0) || finite(opt.height, 0));
      const ratio = clamp(finite(win.devicePixelRatio, 1), 1, 2);
      if (w === W && h === H && ratio === dpr) return false;
      W = w; H = h; dpr = ratio;
      if (canvas) { canvas.width = Math.max(1, Math.round(W * dpr)); canvas.height = Math.max(1, Math.round(H * dpr)); }
      lean = TILT + (W > 0 ? 21 * Math.PI / 180 * clamp((H / W - 1) / .8, 0, 1) : 0);     // a tall stage is seen from higher up, so the sky fills more of it
      tilt = lean + over;
      fontSize = 11;
      let mono = "";
      try { mono = win.getComputedStyle(canvas).getPropertyValue("--mono").trim(); } catch (error) { mono = ""; }
      font = fontSize + "px " + (mono || '"Geist Mono", ui-monospace, monospace') + ', system-ui, "PingFang SC", "Noto Sans CJK SC", "Microsoft YaHei", sans-serif';
      for (const rec of recs) rec.tw = -1;
      return true;
    }
    // The scale and the middle at which a layout fills the stage whichever way it is turned round `mid`.
    function fitOf(lay, ids, mid) {
      const aw = Math.max(40, W - pad.left - pad.right), ah = Math.max(40, H - pad.top - pad.bottom), ext = lay.extent > 0 ? lay.extent : 1;
      const mx = mid ? mid[0] : 0, mz = mid ? mid[1] : 0;      // where the scene turns (middleOf)
      const ct = Math.cos(tilt), st = Math.sin(tilt);
      let wide = .08, up = .08, down = .08, low = 0, high = 0;
      for (const id of ids) {
        const p = lay.pos[id];
        if (!p) continue;
        let halo = .02 * ext;
        for (const s of (lay.sats && lay.sats[id]) || []) halo = Math.max(halo, Math.hypot(s[0] - p[0], s[1] - p[1], s[2] - p[2]));
        const x = (p[0] - mx) / ext, y = p[1] / ext, z = (p[2] - mz) / ext;
        halo /= ext; low = Math.min(low, y - halo); high = Math.max(high, y + halo);
        for (let j = 0; j < 16; j++) {
          const a = j * TAU / 16, c = Math.cos(a), s = Math.sin(a), xr = x * c + z * s, zr = -x * s + z * c;
          const yt = y * ct - zr * st, k = EYE / (EYE - Math.min(2, y * st + zr * ct));
          wide = Math.max(wide, (Math.abs(xr) + halo) * k); up = Math.max(up, (yt + halo) * k); down = Math.max(down, (halo - yt) * k);
        }
      }
      /* What the scene reaches upward and downward over a whole turn is not alike: what is near the eye is drawn
         larger and, seen from above, lower. The middle of that reach, not the middle of the layout's height,
         stands at the middle of the stage, so a scene is not held small by its low side while sky is left over
         above it. (`lift`, the layout's own middle, is the fallback for a reach that is no number.)
         A tiny tree is a small figure in the middle of the stage, not three points at its edges: its scale is held
         back, less with every capability more, and not at all from `TINY` capabilities on. */
      const many = Math.max(1, ids.length), side = Math.min(aw, ah);
      const most = many >= TINY ? Infinity : many === 1 ? .42 * side : Math.max(130, (.24 + .018 * many - .02 * Math.max(0, 4 - many) + .0016 * Math.max(0, many - 6) ** 2) * side);
      const lift = finite((up - down) / 2, (low + high) / 2 * ct), s = Math.min(aw / 2 / wide, ah / 2 / Math.max(.08, up - lift), ah / 2 / Math.max(.08, down + lift), side * .95, most);
      // crowd: the stars of a big repository are drawn smaller, so that three hundred are still points, and those of a
      // small one larger, so that five are not lost.
      return {s, cx: pad.left + aw / 2, cy: pad.top + ah / 2 + lift * s, crowd: many < 48 ? Math.min(2.2, Math.pow(48 / many, .45)) : Math.max(.6, Math.pow(48 / many, .3))};
    }
    const cached = (slot, key, make) => { const have = cache[slot]; if (have && have.key === key) return have.value; const value = make(); cache[slot] = {key, value}; return value; };
    const progress = rec => geo.dur > 0 ? ease(clamp((T - geo.t0 - rec.lag) / geo.dur, 0, 1)) : 1;
    const whole = () => geo.dur > 0 ? ease(clamp((T - geo.t0) / geo.dur, 0, 1)) : 1;
    const mixOf = rec => ease(clamp((T - rec.lt) / rec.ld, 0, 1));
    // How far a speck of the rest has gone out: 0 alight, 1 out; evenly from where it was (d0) since its turn came (dt).
    const darkOf = rec => rec.dir ? clamp(rec.d0 + rec.dir * Math.max(0, T - rec.dt) / REST.out, 0, 1) : rec.d0;

    // Where a capability that is not kept stands as dust: out past where it stood in the whole cloud.
    function dustPlace(full, id, into) {
      const p = full.pos[id], ext = full.extent > 0 ? full.extent : 1, h = seedOf(id), r = dice(h);
      if (p) { const out = 1.25 + .5 * r(); into[WX] = p[0] / ext * out; into[WY] = p[1] / ext * out + (r() - .5) * .2; into[WZ] = p[2] / ext * out; return; }
      const a = r() * TAU, far = 1.2 + .6 * r();
      into[WX] = Math.cos(a) * far; into[WY] = (r() - .5) * .8; into[WZ] = Math.sin(a) * far;
    }
    /* What each speck of the rest waits for: id -> [its tip, its turn]. The tip is the kept capability with
       nothing kept under it that stands nearest to where the speck stands as dust (the places the page shows, so
       the white goes where the green comes); the turn is its rank among the specks of that tip by that
       distance, from 0 (the nearest) up to 1. */
    function tipsOf(t, full, lay, keep, kin) {
      const ext = lay.extent > 0 ? lay.extent : 1, tips = [], lots = bare(), out = bare(), at = new Float32Array(CHANNELS);
      for (const id of kin.ids) { const p = lay.pos[id]; if (p && !kin.kids[id].length) tips.push([id, p[0] / ext, p[1] / ext, p[2] / ext]); }
      if (!tips.length) return out;
      for (const node of t.nodes) {
        if (keep.has(node.id)) continue;
        dustPlace(full, node.id, at);
        let best = null, least = Infinity;
        for (const tip of tips) { const far = Math.hypot(at[WX] - tip[1], at[WY] - tip[2], at[WZ] - tip[3]); if (far < least) { least = far; best = tip[0]; } }
        (lots[best] = lots[best] || []).push([node.id, least]);
      }
      for (const tip of tips) {
        const lot = (lots[tip[0]] || []).sort((a, b) => a[1] - b[1]);
        lot.forEach((one, i) => { out[one[0]] = [tip[0], lot.length > 1 ? i / (lot.length - 1) : 0]; });
      }
      return out;
    }
    // The small stars of one capability as the layout places them, relative to it, the first `count` of them.
    function shell(rec, lay, id, count) {
      const p = lay.pos[id], mine = (lay.sats && lay.sats[id]) || [], ext = lay.extent > 0 ? lay.extent : 1, n = Math.min(count, mine.length);
      const room = Math.max(n, rec.n0);
      if (rec.so1.length < room * 3) {
        const from = new Float32Array(room * 3), to = new Float32Array(room * 3);
        from.set(rec.so0); to.set(rec.so1);
        rec.so0 = from; rec.so1 = to;
      }
      for (let j = 0; j < n; j++) { rec.so1[3 * j] = (mine[j][0] - p[0]) / ext; rec.so1[3 * j + 1] = (mine[j][1] - p[1]) / ext; rec.so1[3 * j + 2] = (mine[j][2] - p[2]) / ext; }
      for (let j = n; j < room; j++) rec.so1[3 * j] = rec.so1[3 * j + 1] = rec.so1[3 * j + 2] = 0;      // one that goes falls into its capability
      rec.n1 = n;
    }
    /* How a selection's layout is scaled against the whole tree's, for placing the ghosts: both are scaled to
       their own extent, and a kept leaf's limb is as long in the one as in the other but for that (a group's may
       have been shortened), so the middle one of those ratios is the scale. */
    function scaleOf(full, lay, kin) {
      const ef = full.extent > 0 ? full.extent : 1, ek = lay.extent > 0 ? lay.extent : 1, leaves = [], limbs = [];
      for (const id of kin.ids) {
        const above = kin.up[id], a = lay.pos[id], b = above != null && lay.pos[above], c = full.pos[id], d = above != null && full.pos[above];
        if (!a || !b || !c || !d) continue;
        const whole = far3(c, d) / ef;
        if (whole > 1e-9) (kin.kids[id].length ? limbs : leaves).push(far3(a, b) / ek / whole);
      }
      const from = (leaves.length ? leaves : limbs).sort((p, q) => p - q);
      return from.length ? from[from.length >> 1] : 1;
    }

    /* THE LENS. The stage's middle and its room; the pan a zoom may have (a magnified view never shows what lies
       beyond the fitted picture, so zoom 1 can only be the fitted scene itself). */
    const stage = () => { const aw = Math.max(40, W - pad.left - pad.right), ah = Math.max(40, H - pad.top - pad.bottom); return {aw, ah, x: pad.left + aw / 2, y: pad.top + ah / 2}; };
    const within = (z, x, y) => [clamp(x, W * (1 - z), 0), clamp(y, H * (1 - z), 0)];
    // Tells the page that the zoom or the framing changed: once for each change, not for each frame of the move.
    function tell() {
      if (zoomTo === said.zoom && framed === said.framed) return;
      said = {zoom: zoomTo, framed};
      emit("view", {zoom: zoomTo, framed});
    }
    // Starts a move of the lens from what is drawn now. With no loop running, and for a visitor who asked for less motion, it is there at once.
    function glide(seconds) { cam = {t0: T, dur: !running || calm() ? 0 : Math.max(0, finite(seconds, 0)), z: lens.z, x: lens.x, y: lens.y}; }
    function release() { framed = null; follow = null; zoomTo = 1; panTo = [0, 0]; }
    /* What frameOn(id) holds: the capability and everything under it that is in the picture. The view is sized
       by what those reach from their middle over a whole turn of the sky, so it does not pump as the sky turns,
       and that middle is then kept at the stage's middle. A leaf is followed itself, at the size its parent's
       subtree asks or a little more: a single star fills nothing. Under a kept capability only what is kept
       counts, so ghosts that come and go do not move the view; a ghost is framed with the ghosts under it.
       null: the capability is not in the picture, or it holds all of it (the root: the fitted scene shows that). */
    function framing(id) {
      const here = one => !!one && !one.gone && (one.v1[IN] > .5 || one.v1[GH] > .5), rec = recOf[id], byId = scene.tree.byId;
      if (m1 !== 0 || !here(rec)) return null;
      const ghost = rec.v1[IN] <= .5;
      const under = top => {
        const list = [], todo = [top];
        while (todo.length) {
          const node = byId[todo.pop()], one = node ? recOf[node.id] : null;
          if (!node) continue;
          if (here(one) && (ghost || one.v1[IN] > .5)) list.push(one);
          for (const kid of node.children || []) todo.push(kid);
        }
        return list;
      };
      let members = under(id);
      const leaf = members.length < 2;
      if (leaf) {
        let above = rec.node.parent;
        while (above != null && !here(recOf[above])) above = byId[above] ? byId[above].parent : null;
        if (above == null) return null;
        members = under(above);
      } else if (!ghost && members.length >= recs.reduce((sum, one) => sum + (here(one) && one.v1[IN] > .5 ? 1 : 0), 0)) return null;
      const low = [Infinity, Infinity, Infinity], high = [-Infinity, -Infinity, -Infinity];
      for (const one of members) for (let c = 0; c < 3; c++) { low[c] = Math.min(low[c], one.v1[c]); high[c] = Math.max(high[c], one.v1[c]); }
      const point = [(low[0] + high[0]) / 2, (low[1] + high[1]) / 2, (low[2] + high[2]) / 2], ct = Math.cos(tilt), st = Math.sin(tilt);
      const halo = members.map(one => { let far = 0; for (let j = 0; j < one.n1; j++) far = Math.max(far, Math.hypot(one.so1[3 * j], one.so1[3 * j + 1], one.so1[3 * j + 2])); return far; });
      /* The middle starts as the middle of the members' box in space. Seen from the eye that is not the middle
         of what they cover on the stage (what is near is drawn larger and lower), so it is moved, twice, by what
         the picture's own middle is off on average over the turn; the third round measures how far the members
         reach from it to either side (wide) and up or down (tall) at their widest turn. */
      let wide = 1e-6, tall = 1e-6;
      for (let round = 0; round < 3; round++) {
        let offX = 0, offZ = 0, offY = 0;
        wide = 1e-6; tall = 1e-6;
        for (let turn = 0; turn < ZOOM.turns; turn++) {
          const a = turn * TAU / ZOOM.turns, c = Math.cos(a), s = Math.sin(a);
          const zr0 = -point[0] * s + point[2] * c, k0 = EYE / (EYE - Math.min(2.2, point[1] * st + zr0 * ct)), x0 = (point[0] * c + point[2] * s) * k0, y0 = (point[1] * ct - zr0 * st) * k0;
          let left = Infinity, right = -Infinity, top = -Infinity, foot = Infinity;
          for (let i = 0; i < members.length; i++) {
            const v = members[i].v1, zr = -v[WX] * s + v[WZ] * c, k = EYE / (EYE - Math.min(2.2, v[WY] * st + zr * ct)), x = (v[WX] * c + v[WZ] * s) * k, y = (v[WY] * ct - zr * st) * k, h = halo[i] * k;
            left = Math.min(left, x - h); right = Math.max(right, x + h); foot = Math.min(foot, y - h); top = Math.max(top, y + h);
          }
          wide = Math.max(wide, right - x0, x0 - left); tall = Math.max(tall, top - y0, y0 - foot);
          offX += ((left + right) / 2 - x0) * c / k0; offZ += ((left + right) / 2 - x0) * s / k0; offY += ((foot + top) / 2 - y0) / k0;
        }
        if (round === 2) break;
        point[0] += 2 * offX / ZOOM.turns; point[2] += 2 * offZ / ZOOM.turns; point[1] += offY / ZOOM.turns / ct;
      }
      const at = stage(), fit = Math.min((at.aw / 2 - ZOOM.edge) / (fit1.s * wide), (at.ah / 2 - ZOOM.edge) / (fit1.s * tall));
      return {id, rec: leaf ? rec : null, point, off: [0, 0], fit: clamp(leaf ? Math.max(fit, ZOOM.leaf) : fit, 1, ZOOM.most), ids: new Set(members.map(one => one.id))};
    }
    // Frames a capability (see framing), or with none, or one that cannot be framed, returns to the fitted scene.
    function frameOn(id, seconds) {
      const next = id == null ? null : framing(String(id));
      if (!next && framed === null && zoomTo === 1) return;
      if (next) { framed = next.id; follow = next; zoomTo = next.fit; } else release();
      glide(seconds); tell(); refresh();
    }
    // Moves the view by that much across the canvas (two fingers that travel together); what is framed stays on the stage.
    function nudge(dx, dy) {
      const at = stage();
      if (follow) follow.off = [clamp(follow.off[0] + dx, -.4 * at.aw, .4 * at.aw), clamp(follow.off[1] + dy, -.4 * at.ah, .4 * at.ah)];
      else panTo = within(zoomTo, panTo[0] + dx, panTo[1] + dy);
    }
    /* Zooms to k (kept between the fitted scene and ZOOM.most) about a place on the canvas: what is drawn there
       stays there, at that moment (the sky turns on). What is framed stays framed, nearer or farther. At 1 the
       view is the fitted scene again and holds nothing. true: the zoom changed. */
    function zoomAbout(k, x, y, seconds) {
      const asked = clamp(finite(k, zoomTo), 1, ZOOM.most), z = asked <= 1.0005 ? 1 : asked, r = z / zoomTo;
      if (m1 !== 0 || z === zoomTo || !recs.length) return false;
      if (z === 1) release();
      else if (follow) { const at = stage(); follow.off = [(x - at.x) * (1 - r) + follow.off[0] * r, (y - at.y) * (1 - r) + follow.off[1] * r]; zoomTo = z; nudge(0, 0); }
      else { panTo = within(z, x * (1 - r) + panTo[0] * r, y * (1 - r) + panTo[1] * r); zoomTo = z; }
      glide(seconds); tell(); refresh();
      return true;
    }

    /* The scene's geometry: lay out what changed, and send every record from what is shown now to its new place.
       It does nothing when the tree, the selection, the mode, the collapsed groups and the stage are what they were. */
    function arrange(instant) {
      const t = scene.tree, keep = keptSet(), three = scene.mode !== "2d", keptKey = keyOf(keep);
      // Ghosts are what a selection left out of a run's tree, in space: no selection, no states or the flat tree, and there are none.
      const ghosts = ghostly && three && !!scene.states && !!keep;
      const key = [sign(t), String(scene.seed), scene.mode, keptKey, three ? "" : keyOf(scene.collapsed), W, H, pad.top, pad.right, pad.bottom, pad.left, ghosts ? "ghosts" : ""].join("\n");
      if (key === geoKey) return false;
      geoKey = key;
      const first = !begun, eg = whole(), mNow = lerp(m0, m1, eg), lay3 = opt.layout3d || api.layout3d, lay2 = opt.layout2d || api.layout2d;
      begun = true;
      fit0 = {s: lerp(fit0.s, fit1.s, eg), cx: lerp(fit0.cx, fit1.cx, eg), cy: lerp(fit0.cy, fit1.cy, eg), crowd: lerp(fit0.crowd, fit1.crowd, eg)};
      for (const rec of recs) {
        const e = progress(rec);
        for (let c = 0; c < CHANNELS; c++) rec.v0[c] += (rec.v1[c] - rec.v0[c]) * e;
        for (let j = 0; j < rec.so0.length; j++) rec.so0[j] += (rec.so1[j] - rec.so0[j]) * e;
        if (e >= .5) rec.n0 = rec.n1;
      }
      const aw = Math.max(40, W - pad.left - pad.right), ah = Math.max(40, H - pad.top - pad.bottom), aspect = Math.round(clamp(aw / ah, .3, 3) * 20) / 20;
      const treeKey = sign(t) + "\n" + scene.seed + "\n" + aspect, full = cached("full", treeKey, () => lay3(t, {seed: scene.seed, aspect, cap: opt.cap}));
      const kin = family(t, three ? keep : null), flatUp = bare();
      let flat = null, scale = 1;
      if (three) {
        const lay = keep ? cached("kept", treeKey + "\n" + keptKey, () => lay3(t, {seed: scene.seed, keep, aspect, cap: opt.cap})) : full;
        shape = {lay, ids: kin.ids, key: treeKey, mid: middleOf(lay, kin.ids)};
        if (ghosts) scale = cached("scale", treeKey + "\n" + keptKey, () => scaleOf(full, lay, kin)) / (full.extent > 0 ? full.extent : 1);
      } else {
        if (!shape || shape.key !== treeKey) { const all = t.nodes.map(node => node.id); shape = {lay: full, ids: all, key: treeKey, mid: middleOf(full, all)}; }
        flat = lay2(t, {width: Math.max(40, W - pad.left - pad.right), height: Math.max(0, H - pad.top - pad.bottom), collapsed: scene.collapsed, measure: opt.measure});
        plan = flat;
        for (const link of flat.links || []) flatUp[link[1]] = link[0];
        flatTall = finite(flat.size && flat.size[1], 0);
        if (mNow <= .001) scroll = 0;
      }
      scrollMax = three ? scrollMax : Math.max(0, flatTall - Math.max(0, H - pad.top - pad.bottom));
      scroll = clamp(scroll, 0, scrollMax);
      const share = three ? quota(t, keep, opt.cap) : null, ext = shape.lay.extent > 0 ? shape.lay.extent : 1, next = [];
      /* Every place in space is counted from where the scene turns (shape.mid): the kept tree, and with it the
         dust round it, which is placed by the whole tree's layout and moves as far. */
      const midX = shape.mid[0] / ext, midZ = shape.mid[1] / ext, fullExt = full.extent > 0 ? full.extent : 1;
      const dusty = (id, into) => { dustPlace(full, id, into); into[WX] -= shape.mid[0] / fullExt; into[WZ] -= shape.mid[1] / fullExt; };
      // In a run's tree in space, what each capability that was left out waits for before it goes out (see REST).
      const waits = three && keep && scene.states ? cached("rest", treeKey + "\n" + keptKey, () => tipsOf(t, full, shape.lay, keep, kin)) : null;
      const leavesAll = t.root != null && t.byId[t.root] ? t.byId[t.root].weight : 1;
      for (const node of t.nodes) {
        const id = node.id;
        let rec = recOf[id];
        const fresh = !rec;
        if (fresh) rec = recOf[id] = {id, v0: new Float32Array(CHANNELS), v1: new Float32Array(CHANNELS), so0: new Float32Array(0), so1: new Float32Array(0), n0: 0, n1: 0,
          lookA: "", lookB: "", lt: -1e9, ld: LOOK_DUR, gap0: 0, gap1: 0, live0: 0, live1: 0, beat: (seedOf(id) % 628) / 100, name: 0, tw: -1, form: 0, rest: 0, old: null, hub: false, falls: false, heft: 1, vx: 0, vy: 0, gd: 0, x: 0, y: 0, r: 0, room: 0, via: null, gh: 0, mark: 0, by: null, wait: 0, d0: 0, d1: 0, dir: 0, dt: -1e9, dark: 0};
        rec.node = node; rec.kind = id === t.root ? 2 : node.leaf ? 0 : 1; rec.gone = false; rec.fresh = fresh;
        // Its line to its parent: bowed a little, always the same way; as broad as what hangs from it (a twig, a limb,
        // a bough, the trunk); and a twig among very many is fainter, so two hundred of them are not a fan of light.
        const part = Math.sqrt(node.weight / Math.max(1, leavesAll)), siblings = node.parent != null && t.byId[node.parent] ? t.byId[node.parent].children.length : 1;
        rec.bow = ((seedOf(id + "\nbow") % 2001) / 1000 - 1) * (node.leaf ? .05 : .11);
        rec.wide = node.leaf ? 1 : part > .5 ? 5 : part > .22 ? 4 : 2;
        rec.twig = node.leaf ? clamp(1.12 - siblings / 110, .5, 1) : 1;
        rec.lag = instant ? 0 : Math.min(.32, node.depth * .06);
        rec.heft = kin.weight[id] || 1;                // the leaves it holds in what is drawn
        const v1 = rec.v1, p = three && (!keep || keep.has(id)) ? shape.lay.pos[id] : null;
        if (three) {
          /* What is kept stands where the selection's layout puts it. What is not falls to dust, out past where
             it stood, or is a ghost: then it stands where the whole tree's layout has it, counted from its parent
             (which came before it in the list and has its place: kept, or a ghost itself), so that the ghosts hang
             on the kept tree as they hung on the whole one. */
          const above = !p && ghosts && node.parent != null ? recOf[node.parent] : null, q = above ? full.pos[id] : null, qa = above ? full.pos[node.parent] : null;
          if (p) { v1[WX] = p[0] / ext - midX; v1[WY] = p[1] / ext; v1[WZ] = p[2] / ext - midZ; shell(rec, shape.lay, id, share[id] || 0); }
          else if (q && qa) { v1[WX] = above.v1[WX] + (q[0] - qa[0]) * scale; v1[WY] = above.v1[WY] + (q[1] - qa[1]) * scale; v1[WZ] = above.v1[WZ] + (q[2] - qa[2]) * scale; shell(rec, full, id, 0); }
          else { dusty(id, v1); shell(rec, full, id, 0); }
          v1[IN] = p ? 1 : 0; v1[GH] = !p && q && qa ? 1 : 0;
          rec.up = kin.up[id] == null ? null : kin.up[id];
          rec.via = !p && node.parent != null && t.byId[node.parent] ? node.parent : null;      // where a ghost's hairline goes: its parent in the tree
          const due = !p && waits ? waits[id] : null;
          rec.by = due ? due[0] : null; rec.wait = due ? due[1] * REST.wait : 0;
        } else {
          if (fresh) { const q = shape.lay.pos[id]; if (q) { v1[WX] = q[0] / ext - midX; v1[WY] = q[1] / ext; v1[WZ] = q[2] / ext - midZ; } else dusty(id, v1); }
          let at = flat.pos[id], seat = node;
          for (let steps = 0; !at && seat && seat.parent != null && steps < t.nodes.length; steps++) { seat = t.byId[seat.parent]; at = seat && flat.pos[seat.id]; }
          v1[FX] = at ? at[0] : 0; v1[FY] = at ? at[1] : 0; v1[SH] = flat.pos[id] ? 1 : 0; v1[IN] = 1; v1[GH] = 0;
          rec.up = flatUp[id] != null ? flatUp[id] : node.parent; rec.via = null;
        }
        v1[LIFE] = 1;
        if (fresh) { rec.v0.set(v1); rec.v0[LIFE] = first ? 1 : 0; rec.so0.set(rec.so1); rec.n0 = rec.n1; }
        else if (three && mNow >= .999) { rec.v0[WX] = v1[WX]; rec.v0[WY] = v1[WY]; rec.v0[WZ] = v1[WZ]; rec.so0.set(rec.so1); rec.n0 = rec.n1; }
        else if (!three && mNow <= .001) { rec.v0[FX] = v1[FX]; rec.v0[FY] = v1[FY]; rec.v0[SH] = v1[SH]; }
        next.push(rec);
      }
      if (!three && Array.isArray(flat.rows)) {
        // The room each name has in the flat tree: from its tick box to the end of its row.
        for (const rec of next) rec.room = 40;
        for (const row of flat.rows) if (recOf[row.id]) recOf[row.id].room = Math.max(40, row.x + row.w - recOf[row.id].v1[FX] - 14);
      } else if (!three) {
        // A layout that gives no rows: up to where the lines to its children leave, or to the stage's edge.
        const wide = Math.max(40, W - pad.left - pad.right);
        for (const rec of next) rec.room = Math.max(40, wide - rec.v1[FX] - 14);
        for (const rec of next) {
          const parent = rec.up != null && recOf[rec.up];
          if (!parent || rec.v1[SH] < .5) continue;
          const dx = rec.v1[FX] - parent.v1[FX];
          if (dx >= 46) parent.room = Math.max(40, Math.min(parent.room, dx - Math.min(70, dx * .36) - 18));
        }
      }
      const live = new Set(next);
      for (const rec of recs) {
        if (live.has(rec)) continue;
        rec.gone = true; rec.v1.set(rec.v0); rec.v1[LIFE] = 0; rec.lag = 0;
        if (!first && !instant) next.push(rec); else delete recOf[rec.id];
      }
      recs = next; order = next.slice();
      rels = (t.relations || []).length > 420 ? t.relations.filter((_, i) => i % Math.ceil(t.relations.length / 420) === 0) : (t.relations || []);
      // A handful of capabilities are seen from higher up, so the ring of leaves round the root is an open figure.
      over = TINY_TILT * Math.PI / 180 * clamp((9 - shape.ids.length) / 3, 0, 1); tilt = lean + over;
      fit1 = fitOf(shape.lay, shape.ids, shape.mid);
      m0 = mNow; m1 = three ? 0 : 1; cel = null;
      geo = {t0: T, dur: instant || first || calm() ? 0 : DUR};
      if (!geo.dur) { fit0 = fit1; m0 = m1; }
      /* The lens goes with the scene. Another tree, or the flat tree: it lets go of what it held and of its zoom.
         The same tree laid out again (another selection, another stage): what is framed is measured again, at the
         zoom the visitor had against its fit, and let go when it is no longer in the picture. */
      const was = follow;
      if (!three || viewTree !== sign(t)) release();
      else if (was) {
        const next = framing(framed);
        if (next) { next.off = was.off; if (Math.abs(next.fit - was.fit) > 1e-6) zoomTo = clamp(next.fit * zoomTo / was.fit, 1, ZOOM.most); follow = next; } else release();
      } else panTo = within(zoomTo, panTo[0], panTo[1]);
      viewTree = sign(t);
      if (was || zoomTo !== said.zoom) cam = {t0: T, dur: geo.dur, z: lens.z, x: lens.x, y: lens.y};
      tell();
      if (hovered !== null && (!recOf[hovered] || recOf[hovered].gone)) hover(null);
      return true;
    }
    /* Each record's look from the states: the white cloud with none, the two looks of a choice in the flat tree.
       A run's tree laid flat (states and the mode "2d") shows every capability in its row in the look it has in
       space; what the selection left out has a row too, and is as faint there as a row that is not ticked.
       A capability the states have no entry for shows what its children show: the least advanced of them (those
       out of scope aside), and a failure whenever one of them failed, since a failure always shows. So the made-up
       root above several roots, which the page knows nothing of, is green when the tree under it is. It gets no
       ring: a group does not repeat its leaves'. An entry the page does give is never overruled. */
    function dress(instant) {
      const s = scene.states, flat = scene.mode === "2d", choosing = flat && !s && scene.keep, quick = instant || calm(), known = bare();
      const shows = id => {
        if (id in known) return known[id];
        const entry = stateOf(id), state = entry && entry.state, node = scene.tree.byId[id];
        if (entry) return known[id] = state === "out" || state === "fail" || typeof ADVANCE[state] === "number" ? state : "dim";
        let least = null, failed = false;
        known[id] = "dim";
        for (const child of (node && node.children) || []) {
          const one = shows(child);
          if (one === "fail") failed = true;
          else if (one !== "out" && (least === null || ADVANCE[one] < ADVANCE[least])) least = one;
        }
        return known[id] = failed ? "fail" : least || "dim";
      };
      const kept = s ? keptSet() : null;
      for (const rec of recs) {
        if (rec.gone) continue;
        /* The rest: a capability the selection left out goes out once its tip is written, and is alight again
           when that is taken back (a record read anew, a replay stepped back). It starts when its turn among
           the specks of its tip comes; a scene shown at once shows it as it ends. */
        const goal = kept && !kept.has(rec.id) && rec.by != null && WRITTEN[shows(rec.by)] === true ? 1 : 0;
        if (goal !== rec.d1 || ((quick || rec.fresh) && rec.dir)) {
          const now = darkOf(rec);
          rec.d1 = goal;
          if (quick || rec.fresh) { rec.d0 = goal; rec.dir = 0; }
          else { rec.d0 = now; rec.dir = goal ? 1 : -1; rec.dt = T + (goal ? rec.wait : 0); }
        }
        const entry = stateOf(rec.id), state = s ? shows(rec.id) : "";
        const look = !s ? (choosing ? (scene.keep.has(rec.id) ? (scene.held && scene.held.has(rec.id) ? "held" : "picked") : "unpicked") : "cloud") : state === "out" ? (flat ? "unpicked" : "dim") : state;
        const gap = s && entry && entry.gap ? 1 : 0, live = s && entry && entry.live ? 1 : 0;
        if (look === rec.lookB && gap === rec.gap1 && live === rec.live1) { rec.fresh = false; continue; }
        const mix = mixOf(rec);
        if (mix >= .5 || !rec.lookA) rec.lookA = rec.lookB || look;
        rec.gap0 = lerp(rec.gap0, rec.gap1, mix); rec.live0 = lerp(rec.live0, rec.live1, mix);
        rec.lookB = look; rec.gap1 = gap; rec.live1 = live;
        rec.ld = flat && !s ? .3 : LOOK_DUR;
        rec.lt = quick || rec.fresh ? -1e9 : T;
        if (quick || rec.fresh) { rec.lookA = look; rec.gap0 = gap; rec.live0 = live; }
        rec.fresh = false;
      }
    }
    // Ends every move at once: what is shown is the scene last set.
    function settle() {
      for (const rec of recs) { rec.v0.set(rec.v1); rec.so0.set(rec.so1.subarray(0, rec.so0.length)); rec.n0 = rec.n1; rec.lag = 0; rec.lt = -1e9; rec.d0 = rec.d1; rec.dir = 0; if (rec.gone) delete recOf[rec.id]; }
      recs = recs.filter(rec => !rec.gone); order = recs.slice();
      fit0 = fit1; m0 = m1; geo = {t0: T, dur: 0}; cam.dur = 0;
      refresh();
      return view;
    }

    function draw(time) {
      T = time;
      if (!ctx || W < 2 || H < 2) return;
      if (geo.dur > 0 && T - geo.t0 > geo.dur + .4) { const keepT = T; settleQuiet(); T = keepT; }
      const still = calm(), eg = whole(), m = lerp(m0, m1, eg), deep = 1 - m;
      const S0 = lerp(fit0.s, fit1.s, eg), X0 = lerp(fit0.cx, fit1.cx, eg), Y0 = lerp(fit0.cy, fit1.cy, eg);      // the scene as fitted
      const turn = ROT0 + phase + dragged, cr = Math.cos(turn), sr = Math.sin(turn), ct = Math.cos(tilt * deep), st = Math.sin(tilt * deep);
      const drift = step > 0 ? spin * deep : 0, mid = stage();
      /* The lens: where the view is going (the zoom and the pan the visitor chose, or the pan that keeps what is
         framed at the stage's middle in this frame, wherever the turning has carried it), and how far it has come
         from what was drawn when that move began. Every point of the fitted picture p is then drawn at
         Z * p + (LX, LY). (driftX, driftY: how fast the turning would carry what is framed across the stage if
         the view did not follow it; the names count with what is left.) */
      let toX = panTo[0], toY = panTo[1], driftX = 0, driftY = 0;
      if (follow) {
        const one = follow.rec, e = one ? progress(one) : 1;
        const x = one ? one.v0[WX] + (one.v1[WX] - one.v0[WX]) * e : follow.point[0], y = one ? one.v0[WY] + (one.v1[WY] - one.v0[WY]) * e : follow.point[1], z = one ? one.v0[WZ] + (one.v1[WZ] - one.v0[WZ]) * e : follow.point[2];
        const xr = x * cr + z * sr, zr = -x * sr + z * cr, k = 1 + (EYE / (EYE - Math.min(2.2, y * st + zr * ct)) - 1) * deep;
        toX = mid.x + follow.off[0] - zoomTo * (X0 + xr * S0 * k); toY = mid.y + follow.off[1] - zoomTo * (Y0 - (y * ct - zr * st) * S0 * k);
        driftX = zr * S0 * zoomTo * k * drift; driftY = -xr * st * S0 * zoomTo * k * drift;
      }
      const glided = cam.dur > 0 ? ease(clamp((T - cam.t0) / cam.dur, 0, 1)) : 1;
      if (glided >= 1) cam.dur = 0;
      const Z = lerp(cam.z, zoomTo, glided), LX = lerp(cam.x, toX, glided), LY = lerp(cam.y, toY, glided);
      const lensed = Z > 1.001 || Math.abs(LX) > .5 || Math.abs(LY) > .5;      // the view is not the fitted scene: some of the picture may lie off the canvas
      lens.z = Z; lens.x = LX; lens.y = LY;
      const S = S0 * Z, CX = X0 * Z + LX, CY = Y0 * Z + LY;
      const unit = clamp(S0 / 330, .75, 1.4) * lerp(lerp(fit0.crowd, fit1.crowd, eg), 1, m) * Math.pow(Z, ZOOM.star);       // what a star's size is counted in
      const ox = pad.left, oy = pad.top - scroll, thin = lerp(clamp(lerp(fit0.crowd, fit1.crowd, eg), .68, 1), 1, m);    // a crowded sky's lines are fainter, as its stars are smaller
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0); ctx.globalCompositeOperation = "source-over"; ctx.globalAlpha = 1;
      ctx.clearRect(0, 0, W, H); ctx.globalCompositeOperation = "lighter";

      // The dust: far specks that turn with the scene, three strengths, each lot one fill. They take a part of the
      // zoom only, about the same point of the picture as the tree, so they stay behind it as the view goes in.
      const dustZ = 1 + (Z - 1) * ZOOM.dust, dustS = S0 * dustZ, dustX = X0 * dustZ + mid.x - dustZ * (mid.x - LX) / Z, dustY = Y0 * dustZ + mid.y - dustZ * (mid.y - LY) / Z;
      for (let lot = 0; lot < 3; lot++) {
        ctx.fillStyle = "rgba(" + LIGHT.dim + "," + (.1 + .09 * lot) + ")"; ctx.beginPath();
        for (let i = lot * 4; i < dust.length; i += 12) {
          const x = dust[i], y = dust[i + 1], z = dust[i + 2], xr = x * cr + z * sr, zr = -x * sr + z * cr, yt = y * ct - zr * st, zt = y * st + zr * ct;
          const k = 1 + (EYE / (EYE - Math.min(2.2, zt)) - 1) * deep, size = (.8 + .9 * dust[i + 3]) * Math.min(1.6, Math.sqrt(k));
          ctx.rect(dustX + xr * dustS * k - size / 2, dustY - yt * dustS * k - size / 2, size, size);
        }
        ctx.fill();
      }

      // Every capability: where it is on the stage, how near, how much of it there is.
      const wave = cel && !still ? (T - cel.t0) / CEL * 1.2 : -1;
      for (const rec of recs) {
        const e = progress(rec), v0 = rec.v0, v1 = rec.v1;
        const x = v0[WX] + (v1[WX] - v0[WX]) * e, y = v0[WY] + (v1[WY] - v0[WY]) * e, z = v0[WZ] + (v1[WZ] - v0[WZ]) * e;
        const xr = x * cr + z * sr, zr = -x * sr + z * cr, yt = y * ct - zr * st, zt = y * st + zr * ct;
        const k = 1 + (EYE / (EYE - Math.min(2.2, zt)) - 1) * deep, px = CX + xr * S * k, py = CY - yt * S * k;
        const inn = v0[IN] + (v1[IN] - v0[IN]) * e, sh = v0[SH] + (v1[SH] - v0[SH]) * e, life = v0[LIFE] + (v1[LIFE] - v0[LIFE]) * e;
        const gh = (v0[GH] + (v1[GH] - v0[GH]) * e) * (1 - inn) * deep;      // how much of a ghost it is: only what is not kept, only in space
        rec.e = e; rec.cx = xr; rec.cy = yt; rec.cz = zt; rec.px = px; rec.py = py; rec.k = k; rec.inn = inn; rec.gh = gh;
        rec.dark = darkOf(rec) * (1 - inn);      // how far a speck of the rest has gone out (what is kept never does)
        rec.x = px + (ox + v0[FX] + (v1[FX] - v0[FX]) * e - px) * m; rec.y = py + (oy + v0[FY] + (v1[FY] - v0[FY]) * e - py) * m;
        rec.vx = zr * S * k * drift - driftX * glided; rec.vy = -xr * st * S * k * drift - driftY * glided;      // how fast the turning carries it across the stage, px a second
        /* Where the page points at some capabilities (emphasize: the ones a count under the bar counts), every other
           one goes faint, with its lines, its small stars and its name, and takes no pointer; it comes back as fast. */
        const want = !lit || lit.has(rec.id) ? 1 : FAINT;
        rec.em = rec.em === undefined || !(step > 0) ? want : rec.em + (want - rec.em) * Math.min(1, step * 9);
        rec.vis = life * (1 - m * (1 - sh)) * rec.em;
        rec.near = clamp(.5 + zt * .5, 0, 1);
        rec.b = 1 + (depthOf(rec.near) - 1) * deep;                     // by its distance alone (a look shows a part of it): far, half as bright; near, a fifth brighter
        rec.r = Math.max(GHOST.least * gh, RADIUS[rec.kind] * unit * (1 + (k - 1) * SIZE) * lerp(lerp(REST.size, 1, inn), GHOST.size, gh));
        rec.shown = !rec.gone && rec.vis > .5 && (v1[IN] > .5 ? inn > .5 : v1[GH] > .5 && gh > .5);      // part of the picture: kept, or a ghost
        rec.off = lensed && (rec.x < -24 || rec.x > W + 24 || rec.y < -24 || rec.y > H + 24);      // a magnified view leaves some of it off the canvas
        rec.mix = mixOf(rec);
        const s = wave - rec.gd;
        rec.flash = wave < 0 || s <= 0 ? 0 : (1 - Math.exp(-s / .02)) * Math.exp(-s / .28);
      }

      // The faint lines of the cloud before Submit: what depends on what, bowed so that they do not read as limbs.
      if (deep > .02) for (const pair of rels) {
        const a = recOf[pair[0]], b = recOf[pair[1]];
        if (!a || !b) continue;
        const ca = a.lookB === "cloud" ? a.mix : a.lookA === "cloud" ? 1 - a.mix : 0, cb = b.lookB === "cloud" ? b.mix : b.lookA === "cloud" ? 1 - b.mix : 0;
        const alpha = .085 * ca * cb * Math.min(a.inn, b.inn) * a.vis * b.vis * deep * (.5 + .5 * (a.b + b.b) / 2), d = pen("dim", alpha, 0);
        if (d) { const bow = .08; d.push(3, a.x, a.y, (a.x + b.x) / 2 + (a.y - b.y) * bow, (a.y + b.y) / 2 + (b.x - a.x) * bow - 6, b.x, b.y); }
      }

      /* The tree's lines, each in its child's look. In space a line is a gentle curve, broad for the trunk and the
         boughs and fine for a twig, and finer and a little fainter the farther it is from the eye. In the flat tree the lines are the
         layout's hairlines (below); a layout that gives none gets a curve from each parent to each child. */
      const hairs = plan && Array.isArray(plan.lines) ? plan.lines : null;
      for (const rec of recs) {
        // A ghost has a hairline to its parent in the tree (kept, or a ghost itself), bowed as its limb was.
        const host = rec.gh > .03 && rec.via != null ? recOf[rec.via] : null;
        if (host) {
          const d = pen("dim", GHOST.line * thin * rec.gh * rec.vis * host.vis * Math.max(host.inn, host.gh) * (.7 + .3 * rec.near), 0), bow = rec.bow * deep;
          if (d) d.push(3, host.x, host.y, (host.x + rec.x) / 2 - (rec.y - host.y) * bow, (host.y + rec.y) / 2 + (rec.x - host.x) * bow, rec.x, rec.y);
        }
        const parent = rec.up != null ? recOf[rec.up] : null;
        if (!parent) continue;
        const sh = rec.v0[SH] + (rec.v1[SH] - rec.v0[SH]) * rec.e, base = Math.min(rec.inn, parent.inn) * rec.vis * parent.vis * (1 - m * (1 - sh));
        if (base < .01) continue;
        const far = (rec.b + parent.b) / 2, slight = thin * rec.twig, wide = rec.wide, dx = rec.x - parent.x, dy = rec.y - parent.y, lit = rec.flash * .6;
        const thick = clamp(Math.round((far - DEPTH[0]) / (DEPTH[1] - DEPTH[0]) * (THICK.length - 1)), 0, THICK.length - 1);
        const bow = rec.bow * deep, qx = (parent.x + rec.x) / 2 - dy * bow, qy = (parent.y + rec.y) / 2 + dx * bow;
        for (let side = 0; side < 2; side++) {
          const weight = side ? rec.mix : 1 - rec.mix, look = LOOKS[side ? rec.lookB : rec.lookA];
          if (weight < .01 || !look) continue;
          const depth = shade(look, far, true) * slight;
          const a3 = pen(look.line, look.la * base * weight * depth * deep, wide, thick), a2 = m > .01 && !hairs ? pen(look.line, look.la * base * weight * m, 0) : null;
          if (a3) a3.push(3, parent.x, parent.y, qx, qy, rec.x, rec.y);
          const band = look.halo ? pen(look.line, look.halo * base * weight * depth * deep, 3) : null;
          if (band) band.push(3, parent.x, parent.y, qx, qy, rec.x, rec.y);
          const over = look.over ? pen(look.over, look.oa * base * weight * depth * deep, wide, thick) : null;
          if (over) over.push(3, parent.x, parent.y, qx, qy, rec.x, rec.y);
          if (!a2) continue;
          if (dx < 46) a2.push(2, parent.x, parent.y + parent.r + 3, parent.x, rec.y, rec.x - rec.r - 3, rec.y);
          else { const x0 = rec.x - Math.min(70, dx * .36), mid = (x0 + rec.x) / 2; a2.push(1, x0, parent.y, mid, parent.y, mid, rec.y, rec.x - rec.r - 4, rec.y); }
        }
        if (wave >= 0 && deep > .5) {
          // The wave of the finish: light runs out along the line, a bloom at its front, and the line stays lit a while.
          const span = rec.gd - parent.gd, f = span > 1e-6 ? (wave - parent.gd) / span : 2;
          if (f > 0 && f < 1) {
            const g = 1 - f, fx = g * g * parent.x + 2 * g * f * qx + f * f * rec.x, fy = g * g * parent.y + 2 * g * f * qy + f * f * rec.y, d = pen("t9", .75 * base, wide);
            if (d) d.push(3, parent.x, parent.y, parent.x + (qx - parent.x) * f, parent.y + (qy - parent.y) * f, fx, fy);
            stamp("bloom", fx, fy, (9 + 9 * rec.kind) * unit, .9 * base);
          } else if (lit > .02) { const d = pen("t7", lit * base, wide); if (d) d.push(3, parent.x, parent.y, qx, qy, rec.x, rec.y); }
        }
      }
      // The flat tree's hairlines: the root's trunk, the rails and the stubs, in the theme's quiet line gray.
      if (hairs && m > .02) {
        const d = pen("dim", .26 * m * m, 0);
        if (d) for (const line of hairs) { d.push(5, line.length >> 1); for (let i = 0; i < line.length; i += 2) d.push(ox + line[i], oy + line[i + 1]); }
      }

      // The small stars, each on a hairline from its capability; they fade as the scene goes flat.
      if (deep > .02) for (const rec of recs) {
        const count = Math.max(rec.n0, rec.n1), base = rec.inn * rec.vis * deep;
        if (!count || base < .02) continue;
        const e = rec.e, a = rec.so0, b = rec.so1;
        for (let j = 0; j < count; j++) {
          const fade = j < rec.n0 ? (j < rec.n1 ? 1 : 1 - e) : e;
          if (fade < .03) continue;
          const q = 3 * j, dx = a[q] + (b[q] - a[q]) * e, dy = a[q + 1] + (b[q + 1] - a[q + 1]) * e, dz = a[q + 2] + (b[q + 2] - a[q + 2]) * e;
          const xr = rec.cx + dx * cr + dz * sr, zr = -dx * sr + dz * cr, yt = rec.cy + dy * ct - zr * st, zt = rec.cz + dy * st + zr * ct;
          const k = 1 + (EYE / (EYE - Math.min(2.2, zt)) - 1) * deep, sx = rec.x + CX + xr * S * k - rec.px, sy = rec.y + CY - yt * S * k - rec.py;
          if (lensed && (sx < -12 || sx > W + 12 || sy < -12 || sy > H + 12)) continue;      // off the canvas of a magnified view
          const twinkle = still ? 1 : 1 + .2 * Math.sin(T * (1.1 + (j % 7) * .17) + j * 2.4 + rec.beat);     // each small star flickers a little, at its own pace
          const size = (j % 3 ? 4.6 : 6) * unit * k, strength = base * fade * twinkle;
          for (let side = 0; side < 2; side++) {
            const weight = side ? rec.mix : 1 - rec.mix, look = LOOKS[side ? rec.lookB : rec.lookA];
            if (weight < .01 || !look) continue;
            const lit = strength * weight * shade(look, rec.b, true), d = pen(look.line, Math.min(.3, look.la) * .42 * lit, 0);
            if (d) d.push(0, rec.x, rec.y, sx, sy);
            stamp(look.sat, sx, sy, size, look.sa * lit * (1 + rec.flash));
          }
          if (rec.flash > .05) stamp("hot", sx, sy, size * 1.3, rec.flash * strength * rec.b * .7);
        }
      }

      // The rings: a thin yellow one round a leaf that cannot be verified (a group does not repeat its leaves'), a
      // white one round the capability under the pointer; and a ghost is nothing but a small faint ring: no light,
      // no small stars, so what the selection left out is seen and the kept tree still reads as the tree.
      for (const rec of recs) {
        const gap = lerp(rec.gap0, rec.gap1, rec.mix) * rec.inn * rec.vis;
        if (gap > .03 && rec.kind === 0) { const d = pen("ring", .5 * gap, 0); if (d) d.push(4, rec.x, rec.y, rec.r + 3 * Math.min(1.3, unit)); }
        if (rec.gh > .03) { const d = pen("dim", GHOST.ring * rec.gh * rec.vis * (.7 + .3 * rec.near), 0); if (d) d.push(4, rec.x, rec.y, rec.r); }
        if (rec.id === hovered && rec.shown) { const d = pen("star", .55, 1); if (d) d.push(4, rec.x, rec.y, rec.r + 7 * Math.min(1.3, unit)); }
      }
      stroke();

      // The capabilities themselves, the far ones first; failed ones last of all, so a red point is never under a green
      // one. A glow is narrower where there are many capabilities, so that three hundred do not melt into one patch.
      if (deep > .02) order.sort((p, q) => (p.lookB === "fail") - (q.lookB === "fail") || p.cz - q.cz);
      const slim = lerp(clamp(Math.pow(150 / Math.max(1, recs.length), .3), .62, 1), 1, m), few = recs.length <= 80;
      for (const rec of order) {
        if (rec.vis < .01 || (lensed && (rec.x < -170 || rec.x > W + 170 || rec.y < -170 || rec.y > H + 170))) continue;      // (too far off the canvas for any of its light to reach it)
        const live = still ? 0 : lerp(rec.live0, rec.live1, rec.mix), beat = live ? .5 + .5 * Math.sin(T * TAU / 2.6 + rec.beat) : 0;
        // On a small tree the stars are large: a glow reaches no farther than the nearest other capability, so two that
        // pass each other as the sky turns do not burn into one patch.
        let room = Infinity;
        if (few) for (const other of order) if (other !== rec && other.vis > .5) room = Math.min(room, Math.hypot(other.x - rec.x, other.y - rec.y));
        const half = Math.min(rec.r * 6.5 * (1 - m * .25) * slim, Math.max(rec.r * 3, room), GLOW[rec.kind]);
        for (let side = 0; side < 2; side++) {
          const weight = side ? rec.mix : 1 - rec.mix, name = side ? rec.lookB : rec.lookA, look = LOOKS[name];
          if (weight < .01 || !look) continue;
          const spot = name === "pass" && rec.kind === 2 ? "crown" : look.spot;
          // (a speck of the rest that goes out loses its light evenly and grows smaller, as a star that falls back from the eye)
          const alpha = lerp(REST.a, look.a * shade(look, rec.b), rec.inn) * rec.vis * weight * (1 + live * (.5 * beat - .2)) * (1 - rec.gh) * (1 - rec.dark), wide = half * lerp(.6, look.g, rec.inn) * (1 + live * .18 * beat) * lerp(1, REST.small, rec.dark);
          stamp(spot, rec.x, rec.y, wide, alpha);
          if (rec.kind && rec.inn > .5) stamp(spot, rec.x, rec.y, wide * .5, alpha * .7);       // a group and the root have a fuller heart
          else if (rec.inn > .5) stamp(spot, rec.x, rec.y, rec.r * HEART[0], alpha * HEART[1] * deep, true);     // and a leaf, in space, a firm one: the one point of its tuft that is no small star
          if (live > .02) stamp(spot, rec.x, rec.y, wide * (1.15 + .4 * beat), alpha * .3 * live * beat);
        }
        if (rec.flash > .02) stamp("hot", rec.x, rec.y, half * (1.3 + 1.2 * rec.flash), rec.flash * rec.vis);
        if (rec.id === hovered && rec.shown) stamp("star", rec.x, rec.y, half * 1.4, .22);
      }

      /* The names: the root's always; then those of the groups that hang from the root, the heaviest first, so that
         the hub of the largest cluster is never the one left without a name; then the deeper groups and, on a small
         tree, the leaves: in a turning sky those that are shown before those that are not, and the nearest the eye first.
         More of them on a big tree and a wide stage. A name is written whole or cut after a word at NAMES.long
         columns where that fits, and at NAMES.short where it does not. It stands beside its point, or outside its
         tuft of leaves, in the first seat where it lies over no star, no line and no other name, keeps a readable
         gap to every other name and is whole on the stage (a group's, if it must be, over the lines to its own
         children); one that finds no such place is not written.
         A name that is shown keeps its side and its form while only a twig passes behind it. As the sky turns, a
         name takes only a place that stays free for the next seconds; one that must move fades out where it stood
         while it comes in at its new place; and no name comes in where another is still to be seen. So names
         neither jump nor flicker between their two forms, and no faint name is ever squeezed between two others. */
      if (deep > .02 && opt.names !== false) {
        /* A magnified view counts the stars it shows, not the whole tree, and a few more for being magnified
           (they are larger and farther apart): so leaves are named where the whole tree would name its groups
           only, and a few more names are written for every time the scene is magnified again. The leaves of a
           framed subtree are named whatever else is in view, and what is framed comes first, before the groups
           round it. (Leaves once named stay named until clearly more stars are in view: that number changes as
           the sky turns.) A ghost is never named. */
        const stars = recs.filter(rec => rec.shown && rec.inn > .5), leaves = Math.max(1, stars.reduce((sum, rec) => sum + (rec.kind === 0 ? 1 : 0), 0));
        const count = lensed ? stars.reduce((sum, rec) => sum + (rec.off ? 0 : 1), 0) : stars.length, narrow = W < 600;
        leafy = count <= NAMES.leaves[lensed && leafy ? 1 : 0] * Math.sqrt(Z);
        const most = (count <= 7 ? count : narrow ? 5 : Math.min(leafy ? NAMES.most : Math.round(clamp(8 + count / 25, 8, NAMES.most)), Math.round(W / 72))) + (count > 7 ? Math.round(NAMES.more * (Z - 1)) + (follow ? NAMES.held : 0) : 0);
        const reach = NAMES.tuft + 9;      // how far off the canvas a star may be for its name still to stand on it
        const named = stars.filter(rec => rec.node.label && (rec.kind > 0 || leafy || (follow !== null && follow.ids.has(rec.id))) && !(rec.off && (rec.x < -reach || rec.x > W + reach || rec.y < -reach || rec.y > H + reach))), taken = [], ghosts = [], live = step > 0, tall = fontSize / 2 + 2;
        ctx.font = font; ctx.textBaseline = "middle"; ctx.textAlign = "left";
        try { ctx.letterSpacing = ".03em"; } catch (error) { /* an older canvas has no letter spacing */ }
        for (const rec of named) {
          const up = rec.up != null ? recOf[rec.up] : null;
          rec.seen = rec.name > .03 && rec.lx !== undefined;
          rec.rank = rec.kind === 2 ? 20 : rec.id === framed ? 19 : (rec.kind && up && up.kind === 2 ? 6 + rec.heft / leaves
            : rec.near + (live && rec.seen ? 1 : 0) + (rec.kind ? 3 + .5 * Math.sqrt(rec.heft / leaves) : .3 * Math.min(1, rec.node.sats / 60))) + (follow && follow.ids.has(rec.id) ? 7 : 0);
          rec.tuft = 0;
          rec.hub = rec.kind === 2 || !!(rec.kind && up && up.kind === 2);
          if (rec.tw < 0 || rec.said !== rec.node.label) {
            // Its forms (long, short, and for a group a last, tight one) and how wide each is written: measured
            // again when the font or the name changes. A narrow stage has no room for the long one.
            const short = brief(rec.node.label, NAMES.short);
            rec.said = rec.node.label; rec.forms = [narrow ? short : brief(rec.node.label, NAMES.long), short, rec.kind ? brief(rec.node.label, NAMES.tight) : short];
            rec.tws = rec.forms.map(form => finite(ctx.measureText(form).width, form.length * fontSize * .62));
            rec.tw = rec.tws[0];
          }
          // What is still to be seen of the names of the frame before: each that stands, and each that fades where it stood.
          if (live && rec.seen) ghosts.push([rec.lx - 2, rec.ly - tall, rec.lx + rec.lw + 2, rec.ly + tall, rec.vx, rec.vy]);
          if (live && rec.old) ghosts.push([rec.old.x - 2, rec.old.y - tall, rec.old.x + rec.old.w + 2, rec.old.y + tall, NaN, NaN]);
        }
        for (const rec of stars) rec.brood = 0;
        for (const rec of stars) {
          const parent = rec.up != null ? recOf[rec.up] : null;
          if (!parent || !parent.shown) continue;
          parent.brood++;
          if (rec.kind === 0) parent.tuft = Math.max(parent.tuft || 0, Math.hypot(rec.x - parent.x, rec.y - parent.y));
        }
        named.sort((p, q) => q.rank - p.rank);
        // Whether the line a-b passes through the box.
        const cuts = (ax, ay, bx, by, x0, y0, x1, y1) => {
          if ((ax < x0 && bx < x0) || (ax > x1 && bx > x1) || (ay < y0 && by < y0) || (ay > y1 && by > y1)) return false;
          const dx = bx - ax, dy = by - ay;
          let t0 = 0, t1 = 1;
          if (dx) { const a = (x0 - ax) / dx, b = (x1 - ax) / dx; t0 = Math.max(t0, Math.min(a, b)); t1 = Math.min(t1, Math.max(a, b)); }
          if (dy) { const a = (y0 - ay) / dy, b = (y1 - ay) / dy; t0 = Math.max(t0, Math.min(a, b)); t1 = Math.min(t1, Math.max(a, b)); }
          return t0 <= t1;
        };
        /* Whether the name of `self` may stand in that box, now (`dt` 0) or `dt` seconds on, when everything has
           moved on with the turning. `held`: it stands there already, so a twig may pass behind it, and beside
           another name that stands it need keep only the smaller gap. `over` 1: it may lie over its own lines (to
           its children and to its parent); 2: over any line. Never over a star or another name. */
        const clear = (self, x0, y0, x1, y1, held, over, dt) => {
          if (x0 < 4 + inset.left || y0 < 4 + inset.top || x1 > W - 4 - inset.right || y1 > H - 4 - inset.bottom) return false;
          const mx = self.vx * dt, my = self.vy * dt;       // the others move against the box, which stays with its own point
          for (const box of taken) {
            const g = held && !box[4] ? 1 : 0, gx = NAMES.beside[g], gy = NAMES.gap[g], bx = box[5] * dt - mx, by = box[6] * dt - my;
            if (x0 < box[2] + bx + gx && x1 > box[0] + bx - gx && y0 < box[3] + by + gy && y1 > box[1] + by - gy) return false;
          }
          for (const rec of stars) {
            const r = rec.r + (held ? 0 : 2), x = rec.x + rec.vx * dt - mx, y = rec.y + rec.vy * dt - my;
            if (x > x0 - r && x < x1 + r && y > y0 - r && y < y1 + r) return false;
            const parent = over < 2 && rec.up != null ? recOf[rec.up] : null;
            if (parent && parent.shown && !(rec.kind === 0 && held) && !(over && (parent === self || rec === self)) && cuts(parent.x + parent.vx * dt - mx, parent.y + parent.vy * dt - my, x, y, x0, y0, x1, y1)) return false;
          }
          return true;
        };
        // Whether a name that is still to be seen is within the gap of that box; `dt` seconds on, only those that stand.
        const haunted = (self, x0, y0, x1, y1, dt) => {
          const gx = NAMES.beside[0], gy = NAMES.gap[0], mx = self.vx * dt, my = self.vy * dt;
          for (const box of ghosts) {
            if (dt > 0 && !(box[4] === box[4])) continue;
            const bx = dt > 0 ? box[4] * dt - mx : 0, by = dt > 0 ? box[5] * dt - my : 0;
            if (x0 < box[2] + bx + gx && x1 > box[0] + bx - gx && y0 < box[3] + by + gy && y1 > box[1] + by - gy) return true;
          }
          return false;
        };
        // Whether a place found free now stays free while the sky turns on: nothing drifts into it in the next seconds.
        const lasts = (self, x0, y0, x1, y1, over) => {
          for (const dt of NAMES.ahead) if (!clear(self, x0, y0, x1, y1, false, over, dt) || haunted(self, x0, y0, x1, y1, dt)) return false;
          return true;
        };
        /* Where a name of that width stands in a seat of its point (into seatX, seatY). Ten seats: right and left of
           the point, a little above its middle (0, 1) and a little below (2, 3); above and below it, centred (4, 5),
           starting at it (6, 8) and ending at it (7, 9). Six lots of them (LOTS): beside the point; outside its
           tuft of leaves, when that is not far; beside the point again, over its own lines if it must be; and, for
           the root's groups alone, whose hubs stand in the thick of their clusters: beside the point and outside
           the tuft over any line, and last along the limb that leads to it from the root, in the open sky between
           the two (six seats: three places on the limb, above it and below it, a corner of the name at the limb so
           that the limb leads away from it; which corner turns over as the limb turns past the level, noted in
           seatFalls, so a name that stands there does not leap across but gives the seat up). false: no such seat. */
        let seatX = 0, seatY = 0, seatFalls = false;
        const seat = (rec, at, wide) => {
          const lot = (at / SEATS) | 0, pos = at % SEATS, far = LOTS[lot][0] === 1, out = far ? (rec.tuft || 0) + 9 : rec.r + 7;
          seatFalls = false;
          if (LOTS[lot][0] === 2) {
            const parent = rec.up != null ? recOf[rec.up] : null;
            if (!parent || !parent.shown || pos > 5) return false;
            const t = .7 - .14 * (pos >> 1), g = 1 - t, dx = rec.x - parent.x, dy = rec.y - parent.y, bow = rec.bow * deep, falls = dx * dy >= 0, below = pos % 2 === 1;
            const qx = (parent.x + rec.x) / 2 - dy * bow, qy = (parent.y + rec.y) / 2 + dx * bow;
            seatFalls = falls;
            seatX = g * g * parent.x + 2 * g * t * qx + t * t * rec.x + (falls === below ? -wide - 3 : 3);
            seatY = g * g * parent.y + 2 * g * t * qy + t * t * rec.y + (below ? tall + 5 : -tall - 5);
            return true;
          }
          if (far && (!(rec.tuft > 0 && rec.tuft <= NAMES.tuft) || pos === 2 || pos === 3)) return false;
          seatX = pos < 4 ? (pos % 2 ? rec.x - out - wide : rec.x + out) : pos < 6 ? rec.x - wide / 2 : pos % 2 ? rec.x - wide + 6 : rec.x - 6;
          seatY = pos < 2 ? rec.y - (far ? 0 : rec.r + 2) : pos < 4 ? rec.y + rec.r + 2 : pos === 4 || pos === 6 || pos === 7 ? rec.y - out - tall + 4 : rec.y + out + tall - 4;
          return true;
        };
        let written = 0;
        for (const rec of named) {
          const seen = rec.seen, root = rec.kind === 2;
          let found = -1, form = 0, lx = 0, ly = 0, kept = false, quiet = false;
          if (written < most || root) {
            if (seen && seat(rec, rec.side, rec.tws[rec.form]) && seatFalls === rec.falls && clear(rec, seatX - 2, seatY - tall, seatX + rec.tws[rec.form] + 2, seatY + tall, true, LOTS[(rec.side / SEATS) | 0][1], 0)) {
              found = rec.side; form = rec.form; lx = seatX; ly = seatY; kept = true;
            }
            // One without a place looks for one; in a turning sky one that found none looks again a few frames later, not in every frame.
            if (found < 0 && !(live && !root && rec.rest > 0 && rec.rest--)) {
              // In the order of TRIES: a leaf the first six (long and short, in the first three lots), a group the
              // tight form too, a group of the root's the last three lots as well. A form that reads as one tried in that lot is not tried again.
              let spare = -1, spareForm = 0, spareX = 0, spareY = 0, spareFalls = false;
              const tries = rec.hub ? TRIES.length : rec.kind ? 9 : 6;
              search: for (let n = 0; n < tries; n++) {
                const lot = TRIES[n][0], f = TRIES[n][1], wide = rec.tws[f], over = LOTS[lot][1];
                let tried = false;
                for (let before = 0; before < n && !tried; before++) tried = TRIES[before][0] === lot && rec.forms[TRIES[before][1]] === rec.forms[f];
                if (tried) continue;
                for (let side = lot * SEATS; side < (lot + 1) * SEATS; side++) {
                if (!seat(rec, side, wide)) continue;
                const x0 = seatX - 2, y0 = seatY - tall, x1 = seatX + wide + 2, y1 = seatY + tall;
                if (!clear(rec, x0, y0, x1, y1, false, over, 0)) continue;
                if (live && (haunted(rec, x0, y0, x1, y1, 0) || !lasts(rec, x0, y0, x1, y1, over))) { if (spare < 0) { spare = side; spareForm = f; spareX = seatX; spareY = seatY; spareFalls = seatFalls; } continue; }
                found = side; form = f; lx = seatX; ly = seatY; rec.falls = seatFalls;
                break search;
                }
              }
              /* No place that is free and stays free, but one that is free of every name before this one. One
                 that is not seen takes it, and is written once the names that come after it have given way and
                 nothing is seen there any more. One that is seen fades out first; the root's takes it at once. */
              if (found < 0 && spare >= 0 && (!seen || root)) { found = spare; form = spareForm; lx = spareX; ly = spareY; rec.falls = spareFalls; quiet = haunted(rec, lx - 2, ly - tall, lx + rec.tws[form] + 2, ly + tall, 0); }
              if (found < 0 && live) rec.rest = NAMES.rest + Math.round(rec.beat) % 3;
            }
          }
          if (found < 0 && root && !rec.off) {      // the root is always named while it is in view: where nothing is free, as near its point as the stage allows
            found = 0; form = 1; kept = seen; rec.falls = false;
            lx = clamp(rec.x + rec.r + 7, 4 + inset.left, Math.max(4 + inset.left, W - 4 - inset.right - rec.tws[form]));
            ly = clamp(rec.y - rec.r - 2, inset.top + tall + 4, Math.max(inset.top + tall + 4, H - inset.bottom - tall - 4));
          }
          const want = found >= 0 && !quiet ? 1 : 0;
          if (found >= 0) {
            // One that is seen and moves: what stood fades out where it stood, and the name comes in at its new place.
            if (seen && !kept && live) { rec.old = {x: rec.lx, y: rec.ly, w: rec.lw, label: rec.forms[rec.form], a: rec.name}; rec.name = 0; }
            rec.side = found; rec.form = form; rec.lx = lx; rec.ly = ly; rec.lw = rec.tws[form]; rec.rest = 0;
            taken.push([lx - 2, ly - tall, lx + rec.lw + 2, ly + tall, !kept, rec.vx, rec.vy]); written++;
          }
          rec.name = live ? rec.name + (want - rec.name) * Math.min(1, step * NAMES.fade[want]) : want;
          if (rec.old) { rec.old.a = live ? rec.old.a * (1 - Math.min(1, step * NAMES.fade[0])) : 0; if (rec.old.a < .03) rec.old = null; }
          rec.want = true;
          const far = deep * rec.vis * (.72 + .28 * rec.near), paint = rec.lx !== undefined && rec.name >= .03;
          for (let copy = rec.old ? 0 : 1; copy < 2; copy++) {
            if (copy && !paint) continue;
            const label = copy ? rec.forms[rec.form] : rec.old.label, ink = Math.min(1, (copy ? rec.name : rec.old.a) * far), x = copy ? rec.lx : rec.old.x, y = copy ? rec.ly : rec.old.y;
            ctx.globalCompositeOperation = "destination-out"; ctx.globalAlpha = Math.min(1, ink * 1.1); ctx.lineWidth = 4; ctx.lineJoin = "round";
            ctx.strokeText(label, x, y);                 // what lies behind a name is taken away: its dark edge
            ctx.globalCompositeOperation = "lighter"; ctx.globalAlpha = ink;
            ctx.fillStyle = "rgb(" + LIGHT[(LOOKS[rec.lookB] || LOOKS.dim).name] + ")";
            ctx.fillText(label, x, y);
          }
        }
        for (const rec of recs) { if (!rec.want) { rec.name = 0; rec.old = null; } rec.want = false; }
      }
      /* The flat tree ends where its stage ends. What its layout puts past the stage's foot (a tree taller than
         the stage, until it is scrolled there) and what is scrolled past its head is taken away again, with a
         short fade: the page writes its own words there (the selection's controls, the sky's own, the line at the
         foot), and no row's point of light or line shows under them without its name. Not in space, where the
         sky goes on under the bars. */
      if (m > .02) {
        const head = pad.top - 6, foot = H - pad.bottom + 6, soft = 16;
        ctx.globalCompositeOperation = "destination-out"; ctx.globalAlpha = Math.min(1, m);
        const band = (y0, y1, solid) => {
          const made = !solid && typeof ctx.createLinearGradient === "function" ? ctx.createLinearGradient(0, y0, 0, y1) : null;
          if (made && typeof made.addColorStop === "function") {      // (a canvas that makes no gradient gets the band whole)
            made.addColorStop(0, y0 < head ? "rgba(0,0,0,1)" : "rgba(0,0,0,0)"); made.addColorStop(1, y0 < head ? "rgba(0,0,0,0)" : "rgba(0,0,0,1)");
          }
          ctx.fillStyle = made && typeof made.addColorStop === "function" ? made : "#000"; ctx.fillRect(0, y0, W, Math.max(0, y1 - y0));
        };
        if (head > soft) { band(0, head - soft, true); band(head - soft, head, false); }
        if (foot < H) { band(foot, Math.min(H, foot + soft), false); if (foot + soft < H) band(foot + soft, H, true); }
      }
      ctx.globalAlpha = 1; ctx.globalCompositeOperation = "source-over";
      if (cel && T - cel.t0 > CEL + 1.8) cel = null;

      let key = recs.length;
      for (const rec of recs) key = (Math.imul(key, 31) + Math.round(rec.x * 2) * 7 + Math.round(rec.y * 2) * 13 + (rec.shown ? 1 : 0)) | 0;
      if (key !== moveKey) { moveKey = key; emit("move", {mode: scene.mode, morph: m}); }
      if (pointer && !drag && !pinned) {
        // The sky turned under a pointer that did not move. The capability in hand stays in hand while it is within
        // reach, so the card does not change hands as the turning comes to rest.
        const held = hovered === null ? null : recOf[hovered];
        if (!(held && held.shown && Math.hypot(pointer.x - held.x, pointer.y - held.y) <= Math.max(REACH, held.r + 8))) hover(pick(pointer.x, pointer.y));
      }
    }
    function settleQuiet() {
      for (const rec of recs) { rec.v0.set(rec.v1); rec.so0.set(rec.so1.subarray(0, rec.so0.length)); rec.n0 = rec.n1; rec.lag = 0; if (rec.gone) delete recOf[rec.id]; }
      recs = recs.filter(rec => !rec.gone); order = recs.slice();
      fit0 = fit1; m0 = m1; geo = {t0: T, dur: 0};
    }

    // The loop: one frame for each the browser gives, none while the page is hidden, and none to spare for a
    // visitor who asked for less motion (a frame then follows a change and nothing else).
    function tick(ms) {
      raf = 0;
      if (!running || dead || (doc && doc.hidden)) return;
      step = lastMs ? clamp((ms - lastMs) / 1000, 0, .1) : 0; lastMs = ms;
      const still = calm(), held = still || !turns || hovered !== null || !!drag || !!pinch || m1 > 0;
      spin += ((held ? 0 : finite(opt.spin, SPIN)) - spin) * (lastMs && step ? 1 - Math.exp(-step / (held ? .14 : .6)) : still ? 1 : 0);     // quick to rest, slow to start again
      phase += spin * step;
      draw(T + step);
      if (still && !drag && !(geo.dur > 0)) { lastMs = 0; return; }
      raf = win.requestAnimationFrame(tick);
    }
    function kick() { if (running && !raf && !dead && typeof win.requestAnimationFrame === "function" && !(doc && doc.hidden)) raf = win.requestAnimationFrame(tick); }
    function refresh() { if (running) kick(); else { step = 0; draw(T); } }
    function halt() { running = false; if (raf && typeof win.cancelAnimationFrame === "function") win.cancelAnimationFrame(raf); raf = 0; lastMs = 0; }

    function pick(x, y, reach) {
      let best = null, least = Infinity;
      for (const rec of recs) {
        if (!rec.shown) continue;
        const far = Math.hypot(x - rec.x, y - rec.y);
        if (far > Math.max(finite(reach, REACH), rec.r + 8)) continue;
        if (far < least - .01 || (far < least + .01 && best && rec.cz > best.cz)) { best = rec; least = far; }
      }
      return best ? best.id : null;
    }
    const told = id => { const rec = id == null ? null : recOf[id]; return rec ? {id, x: rec.x, y: rec.y} : {id: null}; };
    function hover(id) {
      if (id === hovered) return;
      hovered = id;
      if (canvas && canvas.style) canvas.style.cursor = id == null ? "" : "pointer";
      emit("hover", told(id));
    }
    const spot = event => { const box = canvas.getBoundingClientRect(); return [event.clientX - box.left, event.clientY - box.top]; };
    function scrollTo(y) { scroll = clamp(finite(y, scroll), 0, scrollMax); return scroll; }
    const listen = (target, type, fn, how) => {
      if (!target || typeof target.addEventListener !== "function") return;
      target.addEventListener(type, fn, how);
      offs.push(() => target.removeEventListener(type, fn, how));
    };
    // Two fingers on the sky: how far apart they are and where their middle is.
    const span = () => { const [a, b] = Array.from(fingers.values()); return {far: Math.max(24, Math.hypot(a[0] - b[0], a[1] - b[1])), x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2}; };
    listen(canvas, "pointerdown", event => {
      if (event.button > 0) return;
      const [x, y] = spot(event), touch = event.pointerType === "touch";
      if (touch) {
        if (event.isPrimary === true) { fingers.clear(); pinch = null; }      // the first finger of a touch: none is left from before
        if (fingers.size >= 2) return;
        fingers.set(event.pointerId, [x, y]);
        try { canvas.setPointerCapture(event.pointerId); } catch (error) { /* as below */ }
        // A second finger in space: the two pinch the view. The first one's drag is over and chooses nothing.
        if (fingers.size === 2 && m1 === 0) { pinch = span(); drag = null; tap = null; return; }
        if (fingers.size === 2) return;
      }
      drag = {x, y, turn: dragged, scroll, moved: false, touch};
      if (drag.touch) pointer = null;
      try { canvas.setPointerCapture(event.pointerId); } catch (error) { /* a pointer that cannot be held still drags while it is over the canvas */ }
    });
    listen(canvas, "pointermove", event => {
      const [x, y] = spot(event);
      if (pinch && fingers.has(event.pointerId)) {
        // The view goes with the fingers: moved as far as their middle moved, magnified about it as they part.
        fingers.set(event.pointerId, [x, y]);
        const now = span();
        nudge(now.x - pinch.x, now.y - pinch.y);
        if (!zoomAbout(zoomTo * now.far / pinch.far, now.x, now.y, 0)) glide(0);
        pinch = now;
      } else if (drag) {
        if (!drag.moved && Math.hypot(x - drag.x, y - drag.y) > 5) drag.moved = true;
        if (drag.moved && m1 === 0) dragged = drag.turn + (x - drag.x) * .0075 / lens.z;      // (a magnified sky turns as far under the pointer as the fitted one)
        else if (drag.moved) scrollTo(drag.scroll - (y - drag.y));
      } else if (event.pointerType !== "touch") { pointer = {x, y}; pinned = false; hover(pick(x, y)); }
      refresh();
    });
    const lift = event => {
      if (fingers.delete(event.pointerId)) {
        try { canvas.releasePointerCapture(event.pointerId); } catch (error) { /* it was not held */ }
        if (pinch) { pinch = null; refresh(); return; }      // a pinch ends with its first finger to go; the other one does nothing more
        if (!drag) return;
      }
      if (!drag) return;
      const was = drag;
      drag = null;
      try { canvas.releasePointerCapture(event.pointerId); } catch (error) { /* it was not held */ }
      const [x, y] = spot(event);
      if (!was.touch) pointer = {x, y};
      if (!was.moved && event.type === "pointerup") {
        const id = pick(x, y, was.touch ? 30 : REACH);
        if (was.touch) { pinned = id !== null; hover(id); }
        emit("choose", told(id));
        // A finger has no double click: two taps on empty sky, close in time and place, return to the whole scene.
        if (was.touch && id === null && m1 === 0) {
          const now = finite(event.timeStamp, 0) || Date.now();
          if (tap && now - tap.t < ZOOM.tap[0] && Math.hypot(x - tap.x, y - tap.y) < ZOOM.tap[1]) { tap = null; frameOn(null, ZOOM.move); } else tap = {t: now, x, y};
        } else tap = null;
      }
      refresh();
    };
    listen(canvas, "pointerup", lift); listen(canvas, "pointercancel", lift);
    listen(canvas, "pointerleave", () => { pointer = null; if (!drag && !pinned) hover(null); refresh(); });
    // A double click on empty sky returns to the whole scene.
    listen(canvas, "dblclick", event => { const [x, y] = spot(event); if (m1 === 0 && pick(x, y) === null) frameOn(null, ZOOM.move); });
    /* The wheel scrolls the flat tree. In space it zooms about the pointer, a trackpad's pinch faster for its small
       steps; the page below is not scrolled by a wheel that zoomed, nor by one that asks for more than there is. */
    listen(canvas, "wheel", event => {
      if (m1 === 0 && recs.length) {
        const [x, y] = spot(event), by = clamp(finite(event.deltaY, 0) * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 400 : 1), -240, 240);
        const changed = zoomAbout(zoomTo * Math.exp(-by * (event.ctrlKey ? ZOOM.pinch : ZOOM.wheel)), x, y, ZOOM.step);
        if ((changed || by < 0) && typeof event.preventDefault === "function") event.preventDefault();
        return;
      }
      if (m1 !== 1 || scrollMax <= 0) return;
      const before = scroll;
      scrollTo(scroll + event.deltaY * (event.deltaMode === 1 ? 16 : 1));
      if (scroll !== before && typeof event.preventDefault === "function") event.preventDefault();
      refresh();
    }, {passive: false});
    listen(doc, "visibilitychange", () => { lastMs = 0; kick(); });
    // A font that arrives after the first frame changes how wide the names are: they are measured again, so none
    // runs off the stage or over a star for having been measured in the font that stood in.
    listen(doc && doc.fonts, "loadingdone", () => { for (const rec of recs) rec.tw = -1; refresh(); });
    if (canvas && canvas.style) canvas.style.touchAction = "none";       // a finger on the sky turns it; the page does not scroll under it
    let watcher = null;
    if (canvas && typeof win.ResizeObserver === "function") { watcher = new win.ResizeObserver(() => view.resize()); watcher.observe(canvas); }

    const view = {
      /* Moves from what is shown to this scene. A field left out stays as it was; null clears one. tree: what tree()
         returns; states: the Map of run-progress.js (or none: the white cloud); mode "3d" | "2d"; keep: a Set of
         ids, the capabilities laid out in space, and in the flat tree the ones chosen (a flat tree with states
         shows each capability in its state's look instead: a run's tree laid flat); held: a Set of ids, of the
         chosen ones those kept as the original's code (the flat tree draws them in the look "held"); collapsed: a Set of group
         ids shut in the flat tree, obeyed as given even when empty (null or left out from the start: the layout
         folds what it must for the tree to fit the stage, and state().collapsed tells which); seed; pad; inset ({top,
         right, bottom, left}: how much of each edge of the canvas lies under a bar of the page, where the sky is
         still drawn and no name is written). The first scene, a scene set on a view that has no loop running,
         and any scene for a visitor who asked for less motion are shown at once; instant: true asks for that,
         instant: false for the move even without a loop (then frame() steps it). Another tree, and the flat
         tree, drop the zoom and what was framed; another selection of the same tree keeps them while what was
         framed is still in the picture. */
      set(next) {
        const n = next && typeof next === "object" ? next : {};
        scene = {
          tree: "tree" in n ? (n.tree && Array.isArray(n.tree.nodes) && n.tree.byId ? n.tree : EMPTY) : scene.tree,
          states: "states" in n ? (n.states && typeof n.states === "object" ? n.states : null) : scene.states,
          mode: n.mode === "2d" || n.mode === "3d" ? n.mode : scene.mode,
          keep: "keep" in n ? asSet(n.keep) : scene.keep,
          held: "held" in n ? asSet(n.held) : scene.held,
          collapsed: "collapsed" in n ? asSet(n.collapsed) : scene.collapsed,
          seed: "seed" in n ? n.seed : scene.seed
        };
        if ("pad" in n) pad = padOf(n.pad);
        if ("inset" in n) {
          const edge = n.inset && typeof n.inset === "object" ? n.inset : {};
          inset = {top: Math.max(0, finite(edge.top, 0)), right: Math.max(0, finite(edge.right, 0)), bottom: Math.max(0, finite(edge.bottom, 0)), left: Math.max(0, finite(edge.left, 0))};
        }
        measure();
        const instant = n.instant === true || (n.instant !== false && !running);
        arrange(instant); dress(instant);
        refresh();
        return view;
      },
      // Draws the scene as at that time (seconds on the view's clock) and stops the loop: screenshots and tests.
      frame(seconds) {
        halt(); measure();
        step = 0; phase = calm() ? 0 : finite(opt.spin, SPIN) * finite(seconds, 0);
        draw(finite(seconds, 0));
        return view;
      },
      // Starts (or starts again) the loop that frame() or stop() ended.
      play() { if (!dead) { running = true; kick(); } return view; },
      stop() { halt(); return view; },
      settle,
      // The capability nearest (x, y), CSS px from the canvas's corner, within reach; never a small star, never dust.
      pick,
      /* Where each capability was drawn in the frame last drawn, CSS px from the canvas's corner: its middle, its
         radius, whether it is part of the picture (shown), whether it is on the canvas (inside), in the flat
         tree how much room its name has to its right (w), and the look it is dressed in (a name of LOOKS; "out"
         for a ghost), and how much of its light it has (light: 1, but for a capability the selection left out
         that goes out as the tree turns green: down to 0). In a magnified view the places are the magnified
         ones, and some lie off the canvas. */
      places() {
        const out = bare();
        for (const rec of recs) {
          if (rec.gone) continue;
          out[rec.id] = {x: rec.x, y: rec.y, r: rec.r, shown: !!rec.shown, inside: rec.x >= 0 && rec.x <= W && rec.y >= 0 && rec.y <= H, w: m1 ? rec.room : 0, look: rec.v1[GH] > .5 ? "out" : rec.lookB, light: 1 - rec.dark};
        }
        return out;
      },
      /* The flat tree as it is laid out now, for the page that writes its rows over the canvas: what layout2d
         returned (rows, continued, lines, collapsed, chosen, row, type, lead, box, columns, size), with every x and
         y in CSS px from the canvas's corner as drawn (the pad and the scroll are in them). null in space. */
      flat() {
        if (!plan || m1 !== 1) return null;
        const dx = pad.left, dy = pad.top - scroll, moved = item => Object.assign({}, item, {x: item.x + dx, y: item.y + dy});
        return {rows: (plan.rows || []).map(moved), continued: (plan.continued || []).map(moved),
          lines: (plan.lines || []).map(line => line.map((value, i) => value + (i % 2 ? dy : dx))),
          collapsed: (plan.collapsed || []).slice(), chosen: plan.chosen === true, row: plan.row || 0, type: plan.type || 0, lead: plan.lead || 0, box: plan.box || 0,
          columns: plan.columns || null, size: plan.size ? plan.size.slice() : [0, 0], x: dx, y: dy};
      },
      // "hover": {id, x, y} or {id: null}; "choose": the same, on a click or a tap; "move": the places changed;
      // "view": {zoom, framed}, once whenever the zoom or what is framed changes (by the visitor, the page or a new scene).
      on(name, fn) { if (heard[name] && typeof fn === "function") heard[name].push(fn); return view; },
      off(name, fn) { if (heard[name]) heard[name] = heard[name].filter(one => one !== fn); return view; },
      // Marks a capability as the one in hand from outside the canvas (a row of the page's list that has the focus).
      focus(id) { pinned = id != null && !!recOf[id]; hover(pinned ? id : null); refresh(); return view; },
      /* turning(false) lets the sky come to rest and stay so, for a reader who wants to look at it standing still;
         turning(true) lets it turn again. A drag still turns it by hand, and everything else goes on as before
         (the pointer, the zoom, a change of scene). turning() says which it is. */
      turning(on) {
        if (on === undefined) return turns;
        turns = on !== false;
        refresh();
        return view;
      },
      /* Points at some capabilities: `ids` (a set, a list) are drawn as they are and every other one faint, until
         emphasize(null). Nothing of the layout, the looks or the turning changes; an empty set points at nothing. */
      emphasize(ids) {
        const next = ids == null ? null : new Set(ids);
        lit = next && next.size ? next : null;
        if (hovered !== null && lit && !lit.has(hovered)) hover(null);
        refresh();
        return view;
      },
      // The flat tree's scroll: scroll(y) sets it (kept within what there is), scroll() tells it.
      scroll(y) { if (y !== undefined) { scrollTo(y); refresh(); } return scroll; },
      /* The zoom in space: zoom(k) sets it, about the stage's middle (about what is framed, which stays framed),
         kept between 1, the scene as fitted, and ZOOM.most; zoom(1) is the fitted scene and lets go of what was
         framed. zoom() tells it: where the view is going, not where the move has come to. The wheel and two
         fingers do the same about the pointer. Nothing in the flat tree. */
      zoom(k) {
        if (k !== undefined && typeof k === "number" && isFinite(k)) {
          const at = stage();
          if (k <= 1.0005) frameOn(null, ZOOM.move); else zoomAbout(k, at.x, at.y, ZOOM.move);
        }
        return zoomTo;
      },
      /* Frames the subtree of a capability: the stage is fitted to it and everything under it that is in the
         picture, and it is kept there as the sky turns. A leaf is put at the middle with its parent's subtree
         round it. frameOn(null), an id that is not in the picture, and the root return to the whole scene and to
         zoom 1; so does a double click (two taps) on empty sky. state().framed tells what is held. */
      frameOn(id) { frameOn(id, ZOOM.move); return view; },
      /* What the selection left out: ghosts(true) shows every capability that is not kept where it stood in the
         whole tree, as a small faint ring on a hairline to its parent; it can be hovered and chosen, places()
         says look "out" of it, it has no name and does not count for the fit. ghosts(false), the default, lets
         them fall to dust again. ghosts() tells which. Only in space and only in a scene with states. */
      ghosts(on) {
        if (on === undefined) return ghostly;
        if (!!on !== ghostly) { ghostly = !!on; if (begun) { measure(); const instant = !running; arrange(instant); dress(instant); refresh(); } }
        return view;
      },
      // One wave of light out from the root along the lines, when every kept capability passes; `at`: when, on the view's clock.
      celebrate(at) {
        if (calm() || m1 !== 0) return false;
        const kept = recs.filter(rec => !rec.gone && rec.v1[IN] > .5);
        if (!kept.length || kept.some(rec => rec.lookB !== "pass" && rec.lookB !== "kept") || !kept.some(rec => rec.lookB === "pass")) return false;
        const done = bare();
        const reach = rec => {
          if (done[rec.id]) return rec.gd;
          done[rec.id] = true; rec.gd = 0;
          const parent = rec.up != null ? recOf[rec.up] : null;
          if (parent) rec.gd = reach(parent) + Math.hypot(rec.v1[WX] - parent.v1[WX], rec.v1[WY] - parent.v1[WY], rec.v1[WZ] - parent.v1[WZ]);
          return rec.gd;
        };
        let far = 1e-6;
        for (const rec of kept) far = Math.max(far, reach(rec));
        for (const rec of kept) rec.gd /= far;
        cel = {t0: finite(at, T)};
        refresh();
        return true;
      },
      // What the view holds, for tests and for the page's own checks.
      state() {
        return {mode: scene.mode, morph: lerp(m0, m1, whole()), time: T, running, moving: geo.dur > 0, width: W, height: H, capabilities: recs.filter(rec => !rec.gone).length,
          kept: recs.filter(rec => !rec.gone && rec.v1[IN] > .5).length, stars: recs.reduce((sum, rec) => sum + (rec.gone ? 0 : rec.n1), 0), scroll, scrollMax,
          hovered, celebrating: !!cel, emphasized: lit ? lit.size : 0, collapsed: plan && scene.mode === "2d" && Array.isArray(plan.collapsed) ? plan.collapsed.slice() : [],
          zoom: zoomTo, framed, ghosts: ghostly, turning: turns};      // the zoom the view is at or going to (1: the fitted scene), what frameOn holds, ghosts(true)
      },
      resize() { if (!dead && measure()) { geoKey = ""; arrange(true); refresh(); } return view; },
      destroy() { dead = true; halt(); for (const off of offs.splice(0)) off(); if (watcher) watcher.disconnect(); heard.hover = []; heard.choose = []; heard.move = []; heard.view = []; }
    };
    measure();
    if (opt.auto !== false && typeof win.requestAnimationFrame === "function") { running = true; }
    return view;
  }

  const api = {LIGHT, LOOKS, shine, brief, tree, family, quota, layout3d, layout2d, folds, mount};
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.NanolizeRunSky = api;
})(typeof globalThis !== "undefined" ? globalThis : this);
