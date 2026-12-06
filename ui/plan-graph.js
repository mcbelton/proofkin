// The plan graph: a plan's steps drawn as SVG, each step a node and each `after` an
// arrow (an `apply` a dashed one, labeled "apply"), in layers from left to right: the
// steps in a column can run at once. Plain JavaScript, no library: drag to pan; zoom
// with its buttons, Ctrl+wheel or + and -; 0 fits it to the view. A legend says what it
// shows, and a table lists the same steps and links. The plan editor's Graph tab draws it
// from the plan's text, a plan card's View graph from its steps as they run (each node
// with its status), a playbook's from its plan and a run's report from the run. Text goes
// in with textContent only.
"use strict";

const planGraph = (() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  /// A node's size and the gaps between them, in the drawing's units (CSS pixels at 100%).
  const SIZE = { w: 224, h: 104, gapX: 72, gapY: 24, pad: 24 };
  const KINDS = {
    model: "Model step",
    squad: "Squad step",
    approval: "Approval",
    pr: "Pull request step",
    team: "Team step",
    availability: "Availability step",
    workiq: "Microsoft 365 step",
  };
  const STATUSES = {
    waiting: "Waiting",
    running: "Running",
    paused: "Paused",
    done: "Done",
    failed: "Failed",
    skipped: "Skipped",
    cancelled: "Cancelled",
    resumed: "Resumed",
  };
  /// Each graph on the page, by its container: what it shows, its view and how it is moved.
  const shown = new WeakMap();
  let seq = 0;

  // ---------- the steps and their arrows ----------

  /// What runs step `s` of plan text (planText.parseStep).
  function kindOfStep(s) {
    if (s.approve) return "approval";
    if (s.pr) return "pr";
    if (s.team) return "team";
    if (s.availability) return "availability";
    if (planText.isWorkiq(s.target)) return "workiq";
    if (s.target?.startsWith("#")) return "squad";
    return "model";
  }

  /// The graph of `list` (steps in plan order): its nodes, and an arrow to each from each
  /// step it runs after. A step that applies the work of one it runs after has one arrow
  /// from it, an "apply" one; an apply of a step further back has its own.
  function graphOf(list) {
    const nodes = list.map((n, index) => ({
      index,
      target: "",
      model: null,
      apply: null,
      todo: "",
      status: null,
      activity: null,
      ...n,
      after: [...new Set(n.after ?? [])],
      checks: n.checks ?? [],
    }));
    const first = new Map();
    for (const n of nodes) if (!first.has(n.id)) first.set(n.id, n.index);
    const edges = [];
    const arrow = (from, n, kind) => {
      if (first.has(from) && from !== n.id) edges.push({ from, to: n.id, kind, source: first.get(from), target: n.index });
    };
    for (const n of nodes) {
      for (const a of n.after) arrow(a, n, a === n.apply ? "apply" : "after");
      if (n.apply && !n.after.includes(n.apply)) arrow(n.apply, n, "apply");
    }
    return { nodes, edges };
  }

  /// The graph of a parsed plan (planText.parsePlan): a step that runs a model names the
  /// model it asks for, or the plan's.
  function fromPlan(plan) {
    return graphOf(plan.steps.map((s) => {
      const kind = kindOfStep(s);
      const runsModel = kind === "model" || kind === "squad";
      return {
        id: s.id,
        kind,
        target: s.target ?? "",
        model: runsModel ? (planText.valuesOf(s, "model")[0] ?? plan.model ?? null) : null,
        checks: planText.valuesOf(s, "verify"),
        after: s.after,
        apply: planText.valuesOf(s, "apply")[0] ?? null,
        todo: [s.todo, s.more].filter(Boolean).join(" "),
      };
    }));
  }

  const fromText = (text) => fromPlan(planText.parsePlan(text));

  /// The graph of a saved run's steps (GET /api/runs/ID's `graph`).
  function fromSteps(steps) {
    return graphOf(steps.map((s) => ({
      id: s.id,
      kind: KINDS[s.kind] ? s.kind : "model",
      target: s.target ?? "",
      model: s.model ?? null,
      checks: s.checks ?? [],
      after: s.after ?? [],
      apply: s.apply ?? null,
      status: s.status ?? null,
      activity: s.activity ?? null,
      issue: s.issue ?? null,
    })));
  }

  /// Where a running plan's step is, as its card shows it: a step its paused peer holds
  /// back is paused, and one that only waits for something outside its peer is waiting.
  function liveStatus(t) {
    if (t.status === "waiting" && t.progress?.phase === "peer_paused") return "paused";
    if (t.status === "running" && (t.progress?.waiting || t.progress?.phase === "queued")) return "waiting";
    return t.status;
  }

  /// The graph of a plan's steps as the page has them (GET /api/tasks), live: each node with
  /// its status and activity, and its task, issue and pull request. `resumedIn(t)` names the
  /// plan that resumes step `t`, if one does.
  function fromTasks(tasks, { resumedIn = null } = {}) {
    return graphOf(tasks.filter((t) => t.step).map((t) => {
      const later = resumedIn?.(t) ?? null;
      const kind = t.approval ? "approval" : t.pull_request ? "pr" : t.team_step ? "team"
        : t.availability ? "availability" : t.workiq ? "workiq"
          : t.squad || t.target?.startsWith("#") ? "squad" : "model";
      return {
        id: t.step,
        kind,
        target: t.squad ? `#${t.squad} (${t.target})` : t.target ?? "",
        model: t.model ?? t.shape?.model ?? null,
        checks: t.shape?.checks ?? [],
        after: t.after ?? [],
        apply: t.shape?.apply ?? null,
        todo: t.prompt ?? "",
        status: later != null ? "resumed" : liveStatus(t),
        activity: ["running", "waiting"].includes(t.status) ? t.progress?.text || null : null,
        task: t.id,
        issue: t.issue ?? null,
        pull: t.pull ?? null,
        resumedIn: later,
      };
    }));
  }

  // ---------- the layout ----------

  /// Where each node goes: in the column after the last step it runs after (the longest
  /// path to it), its column ordered by where the steps it runs after are, so arrows cross
  /// less. Columns are centered on the tallest; nodes never overlap. A cycle (the plan
  /// check refuses one) is cut where it closes.
  function layout(graph) {
    const { nodes, edges } = graph;
    const preds = nodes.map(() => []);
    for (const e of edges) preds[e.target].push(e.source);
    const layer = nodes.map(() => null);
    const visiting = new Set();
    const layerOf = (i) => {
      if (layer[i] != null) return layer[i];
      if (visiting.has(i)) return -1;
      visiting.add(i);
      let l = 0;
      for (const p of preds[i]) l = Math.max(l, layerOf(p) + 1);
      visiting.delete(i);
      layer[i] = l;
      return l;
    };
    nodes.forEach((_, i) => layerOf(i));
    const columns = [];
    nodes.forEach((_, i) => (columns[layer[i]] ??= []).push(i));
    for (let l = 0; l < columns.length; l++) columns[l] ??= [];
    const row = nodes.map(() => 0);
    columns.forEach((col, l) => {
      if (l > 0) {
        const key = new Map(col.map((i, at) => {
          const before = preds[i].filter((p) => layer[p] < l);
          return [i, before.length ? before.reduce((sum, p) => sum + row[p], 0) / before.length : at];
        }));
        col.sort((a, b) => key.get(a) - key.get(b) || a - b);
      }
      col.forEach((i, r) => {
        row[i] = r;
      });
    });
    const span = (k) => k * SIZE.h + Math.max(0, k - 1) * SIZE.gapY;
    const tall = Math.max(1, ...columns.map((c) => c.length));
    const placed = nodes.map((n, i) => ({
      ...n,
      layer: layer[i],
      row: row[i],
      w: SIZE.w,
      h: SIZE.h,
      x: SIZE.pad + layer[i] * (SIZE.w + SIZE.gapX),
      y: SIZE.pad + (span(tall) - span(columns[layer[i]].length)) / 2 + row[i] * (SIZE.h + SIZE.gapY),
    }));
    let height = SIZE.pad * 2 + span(tall);
    const laid = edges.map((e) => {
      const [a, b] = [placed[e.source], placed[e.target]];
      if (b.layer > a.layer) {
        const [x1, y1, x2, y2] = [a.x + a.w, a.y + a.h / 2, b.x, b.y + b.h / 2];
        const dx = Math.max(24, (x2 - x1) / 2);
        return { ...e, path: `M${x1} ${y1} C${x1 + dx} ${y1} ${x2 - dx} ${y2} ${x2} ${y2}`, mid: { x: (x1 + x2) / 2, y: (y1 + y2) / 2 } };
      }
      // Back along a cycle: under the nodes, bottom to bottom.
      const [x1, y1, x2, y2] = [a.x + a.w / 2, a.y + a.h, b.x + b.w / 2, b.y + b.h];
      const below = Math.max(y1, y2) + 48;
      height = Math.max(height, below + SIZE.pad);
      return { ...e, path: `M${x1} ${y1} C${x1} ${below} ${x2} ${below} ${x2} ${y2}`, mid: { x: (x1 + x2) / 2, y: below - 12 } };
    });
    return {
      nodes: placed,
      edges: laid,
      layers: columns.map((c) => c.map((i) => nodes[i].id)),
      width: SIZE.pad * 2 + columns.length * SIZE.w + Math.max(0, columns.length - 1) * SIZE.gapX,
      height,
    };
  }

  // ---------- words ----------

  const clip = (text, max) => (text.length > max ? `${text.slice(0, max - 1)}…` : text);

  /// The changes a model suggests (show's marks): on the step, in its name and in the legend.
  const MARKS = {
    added: { short: "Added", said: "suggested: add it", legend: "Added: a step the model suggests adding" },
    removed: { short: "Removed", said: "suggested: remove it", legend: "Removed: a step the model suggests removing" },
    changed: { short: "Changed", said: "suggested: change it", legend: "Changed: a step the model suggests changing" },
  };

  /// A node's status in words: with what it is doing, or the plan that resumed it.
  function statusText(n) {
    if (!n.status) return "";
    if (n.status === "resumed") return n.resumedIn != null ? `Resumed in plan ${n.resumedIn}` : "Resumed";
    const word = STATUSES[n.status] ?? n.status;
    return n.activity ? `${word}: ${n.activity}` : word;
  }

  /// A node's accessible name: the step, its kind and who runs it, its status, model,
  /// checks, what it runs after and applies, and the plan check's problems with it.
  function describe(n, problems = []) {
    const parts = [`Step ${n.id}`, `${KINDS[n.kind] ?? KINDS.model}${n.target ? ` on ${n.target}` : ""}`];
    if (n.status) parts.push(statusText(n));
    if (n.model) parts.push(`model ${n.model}`);
    if (n.checks.length) parts.push(`checks ${n.checks.join(", ")}`);
    if (n.after.length) parts.push(`after ${n.after.join(", ")}`);
    if (n.apply) parts.push(`applies the work of ${n.apply}`);
    for (const p of problems) parts.push(`${p.error ? "error" : "warning"}: ${p.message}`);
    return parts.join(", ");
  }

  // ---------- drawing ----------

  function svg(tag, attrs = {}, ...kids) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) if (v != null && v !== false) node.setAttribute(k, String(v));
    for (const kid of kids) if (kid != null) node.append(kid);
    return node;
  }

  function html(tag, attrs = {}, ...kids) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v == null || v === false) continue;
      if (k === "text") node.textContent = v;
      else node.setAttribute(k, v === true ? "" : String(v));
    }
    for (const kid of kids) if (kid != null) node.append(kid);
    return node;
  }

  const svgText = (attrs, text) => {
    const t = svg("text", attrs);
    t.textContent = text;
    return t;
  };

  /// A link that leaves Proofkin (to GitHub): it opens a new tab, and says so.
  function outLink(href, text, label, inSvg) {
    const attrs = { href, target: "_blank", rel: "noopener", "aria-label": `${label} (opens a new tab)` };
    return inSvg ? svg("a", { ...attrs, class: "pg-link" }) : html("a", { ...attrs, text });
  }

  /// The links of node `n`: its issue and its pull request.
  const linksOf = (n) => [
    n.issue?.url ? { href: n.issue.url, text: `Issue #${n.issue.number}`, label: `Step ${n.id}'s issue, #${n.issue.number}` } : null,
    n.pull?.url ? { href: n.pull.url, text: `PR #${n.pull.number}`, label: `Step ${n.id}'s pull request, #${n.pull.number}` } : null,
  ].filter(Boolean);

  /// Builds the graph's frame in `box` once: the toolbar, the drawing, the table and the legend.
  function frame(box) {
    const id = `pg-${++seq}`;
    const st = { id, box, view: "graph", vb: null, moved: false, laid: null, opts: {}, problems: new Map() };
    const pick = (view, label) => html("button", { type: "button", role: "radio", "data-pg-view": view, "aria-checked": String(view === "graph"), tabindex: view === "graph" ? "0" : "-1", text: label });
    st.switch = html("div", { class: "segmented", role: "radiogroup", "aria-label": "Show the steps as" }, pick("graph", "Graph"), pick("table", "Table"));
    st.zoomIn = html("button", { type: "button", class: "btn small", "aria-label": "Zoom in", title: "Zoom in (+)", text: "+" });
    st.zoomOut = html("button", { type: "button", class: "btn small", "aria-label": "Zoom out", title: "Zoom out (−)", text: "−" });
    st.fitBtn = html("button", { type: "button", class: "btn small", title: "Show the whole plan (0)", text: "Fit to view" });
    st.zoom = html("span", { class: "pg-zoom" }, st.zoomIn, st.zoomOut, st.fitBtn);
    st.help = html("p", { class: "muted small pg-help", id: `${id}-help`, text: "Tab moves through the steps in plan order; the arrow keys follow the arrows (Up and Down stay in a column); drag to pan, Ctrl+wheel or + and − zoom, 0 fits it to the view." });
    st.caption = html("p", { class: "small pg-caption", hidden: true });
    st.svg = svg("svg", { class: "pg-svg", role: "group", "aria-describedby": `${id}-help`, preserveAspectRatio: "xMidYMid meet" });
    st.canvas = html("div", { class: "pg-canvas" }, st.svg);
    st.tableBox = html("div", { class: "pg-table-box", hidden: true });
    st.legend = html("ul", { class: "pg-legend", "aria-label": "Legend" });
    st.root = html("div", { class: "pg" },
      html("div", { class: "pg-tools" }, st.switch, st.zoom), st.caption, st.canvas, st.help, st.tableBox, st.legend);
    box.replaceChildren(st.root);

    const setView = (view, focus) => {
      st.view = view;
      for (const b of st.switch.children) {
        const on = b.getAttribute("data-pg-view") === view;
        b.setAttribute("aria-checked", String(on));
        b.setAttribute("tabindex", on ? "0" : "-1");
        if (on && focus) b.focus();
      }
      st.canvas.hidden = view !== "graph";
      st.help.hidden = view !== "graph";
      st.zoom.hidden = view !== "graph";
      st.tableBox.hidden = view !== "table";
      if (view === "graph") fit(st, { keep: true });
    };
    st.setView = setView;
    st.switch.addEventListener("click", (e) => {
      const b = e.target.closest?.("[data-pg-view]");
      if (b) setView(b.getAttribute("data-pg-view"), false);
    });
    st.switch.addEventListener("keydown", (e) => {
      if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) return;
      e.preventDefault();
      setView(st.view === "graph" ? "table" : "graph", true);
    });
    st.zoomIn.addEventListener("click", () => zoom(st, 1.25));
    st.zoomOut.addEventListener("click", () => zoom(st, 0.8));
    st.fitBtn.addEventListener("click", () => fit(st));
    st.svg.addEventListener("keydown", (e) => onKey(st, e));
    st.svg.addEventListener("click", (e) => {
      if (st.dragged) return;
      const g = e.target.closest?.(".pg-node");
      if (g && st.opts.onActivate) st.opts.onActivate(st.laid.nodes[Number(g.getAttribute("data-index"))]);
    });
    st.svg.addEventListener("focusin", (e) => {
      const g = e.target.closest?.(".pg-node");
      if (g) reveal(st, st.laid.nodes[Number(g.getAttribute("data-index"))]);
    });
    st.svg.addEventListener("wheel", (e) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      zoom(st, e.deltaY < 0 ? 1.1 : 1 / 1.1);
    }, { passive: false });
    st.svg.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || e.target.closest?.(".pg-link")) return;
      const port = e.target.closest?.(".pg-port");
      if (port && st.opts.onConnect) {
        // From a step's handle: drawing an arrow to the step that is to run after it.
        e.preventDefault?.();
        st.link = { from: Number(port.closest(".pg-node").getAttribute("data-index")) };
        st.svg.setPointerCapture?.(e.pointerId);
        return;
      }
      st.drag = { x: e.clientX, y: e.clientY, vb: { ...st.vb } };
      st.dragged = false;
    });
    st.svg.addEventListener("pointermove", (e) => {
      if (st.link) {
        drawLink(st, e);
        return;
      }
      if (!st.drag) return;
      const [dx, dy] = [e.clientX - st.drag.x, e.clientY - st.drag.y];
      if (!st.dragged && Math.hypot(dx, dy) < 4) return;
      if (!st.dragged) {
        st.dragged = true;
        st.svg.setPointerCapture?.(e.pointerId);
        st.svg.setAttribute("class", "pg-svg pg-panning");
      }
      const k = unitsPerPixel(st);
      st.vb = { ...st.drag.vb, x: st.drag.vb.x - dx * k, y: st.drag.vb.y - dy * k };
      st.moved = true;
      applyViewBox(st);
    });
    const endDrag = (e) => {
      if (st.link) {
        endLink(st, e);
        return;
      }
      if (!st.drag) return;
      st.drag = null;
      st.svg.setAttribute("class", "pg-svg");
      // The click that ends a drag doesn't activate the node it ends on.
      setTimeout(() => {
        st.dragged = false;
      }, 0);
    };
    st.svg.addEventListener("pointerup", endDrag);
    st.svg.addEventListener("pointercancel", endDrag);
    return st;
  }

  /// Where pointer event `e` is, in the drawing's units (the view box is centered in the
  /// element, at the scale that fits it).
  function pointAt(st, e) {
    const r = st.svg.getBoundingClientRect?.();
    if (!r?.width || !st.vb) return null;
    const k = unitsPerPixel(st);
    const [ox, oy] = [(r.width - st.vb.w / k) / 2, (r.height - st.vb.h / k) / 2];
    return { x: st.vb.x + (e.clientX - r.left - ox) * k, y: st.vb.y + (e.clientY - r.top - oy) * k };
  }

  /// The arrow being drawn from a step's handle, to the pointer.
  function drawLink(st, e) {
    const from = st.laid.nodes[st.link.from];
    const p = pointAt(st, e);
    if (!from || !p) return;
    if (!st.link.line) {
      st.link.line = svg("path", { class: "pg-edge pg-linking", "aria-hidden": "true", "marker-end": `url(#${st.id}-after)` });
      st.svg.append(st.link.line);
    }
    st.link.line.setAttribute("d", `M${from.x + from.w} ${from.y + from.h / 2} L${p.x} ${p.y}`);
  }

  /// Ends drawing an arrow: let go on another step, that step runs after the one it started from.
  function endLink(st, e) {
    const { from, line } = st.link;
    st.link = null;
    line?.remove();
    if (e.type !== "pointerup") return;
    const under = document.elementFromPoint?.(e.clientX, e.clientY) ?? e.target;
    const g = under?.closest?.(".pg-node");
    const to = g ? Number(g.getAttribute("data-index")) : -1;
    if (to < 0 || to === from) return;
    // The click that ends it doesn't also activate the step it ends on.
    st.dragged = true;
    setTimeout(() => {
      st.dragged = false;
    }, 0);
    st.opts.onConnect(st.laid.nodes[from], st.laid.nodes[to]);
  }

  const unitsPerPixel = (st) => {
    const [cw, ch] = [st.svg.clientWidth || 0, st.svg.clientHeight || 0];
    return cw && ch ? Math.max(st.vb.w / cw, st.vb.h / ch) : 1;
  };

  function applyViewBox(st) {
    const { x, y, w, h } = st.vb;
    st.svg.setAttribute("viewBox", [x, y, w, h].map((v) => Math.round(v * 10) / 10).join(" "));
  }

  /// The whole graph in view, at most at its own size: a small plan isn't blown up.
  /// `keep`: a view the user moved stays as it is.
  function fit(st, { keep = false } = {}) {
    if (!st.laid || (keep && st.moved && st.vb)) return;
    const { width, height } = st.laid;
    const [cw, ch] = [st.svg.clientWidth || 0, st.svg.clientHeight || 0];
    const w = Math.max(width, cw);
    const h = Math.max(height, ch);
    st.vb = { x: (width - w) / 2, y: (height - h) / 2, w, h };
    st.moved = false;
    applyViewBox(st);
  }

  /// Zooms by `factor` (above 1 zooms in) around the view's center.
  function zoom(st, factor) {
    if (!st.vb) return;
    const most = 4 * Math.max(st.laid.width, st.laid.height, SIZE.w);
    const w = Math.min(most, Math.max(SIZE.w, st.vb.w / factor));
    const h = st.vb.h * (w / st.vb.w);
    const [cx, cy] = [st.vb.x + st.vb.w / 2, st.vb.y + st.vb.h / 2];
    st.vb = { x: cx - w / 2, y: cy - h / 2, w, h };
    st.moved = true;
    applyViewBox(st);
  }

  /// Moves the view so node `n` is in it (keyboard focus never goes out of sight).
  function reveal(st, n) {
    if (!st.vb || !n) return;
    const v = st.vb;
    if (n.x >= v.x && n.y >= v.y && n.x + n.w <= v.x + v.w && n.y + n.h <= v.y + v.h) return;
    st.vb = { ...v, x: n.x + n.w / 2 - v.w / 2, y: n.y + n.h / 2 - v.h / 2 };
    st.moved = true;
    applyViewBox(st);
  }

  /// The node the key `key` goes to from node `i`: Right along an arrow out of it, Left
  /// back along one into it (the nearest in its column first), Up and Down in its column,
  /// Home and End the plan's first and last steps.
  function neighbour(laid, i, key) {
    const n = laid.nodes[i];
    const nearest = (list) => list.sort((a, b) => Math.abs(laid.nodes[a].row - n.row) - Math.abs(laid.nodes[b].row - n.row)
      || laid.nodes[a].row - laid.nodes[b].row)[0];
    switch (key) {
      case "ArrowRight": return nearest(laid.edges.filter((e) => e.source === i).map((e) => e.target));
      case "ArrowLeft": return nearest(laid.edges.filter((e) => e.target === i).map((e) => e.source));
      case "ArrowDown":
      case "ArrowUp": {
        const row = n.row + (key === "ArrowDown" ? 1 : -1);
        return laid.nodes.find((m) => m.layer === n.layer && m.row === row)?.index;
      }
      case "Home": return 0;
      case "End": return laid.nodes.length - 1;
      default: return undefined;
    }
  }

  function onKey(st, e) {
    if (e.key === "+" || e.key === "=") zoom(st, 1.25);
    else if (e.key === "-" || e.key === "_") zoom(st, 0.8);
    else if (e.key === "0") fit(st);
    else {
      const g = e.target.closest?.(".pg-node");
      if (!g) return;
      const i = Number(g.getAttribute("data-index"));
      if ((e.key === "Enter" || e.key === " ") && st.opts.onActivate) {
        e.preventDefault();
        st.opts.onActivate(st.laid.nodes[i]);
        return;
      }
      const next = neighbour(st.laid, i, e.key);
      if (next === undefined) return;
      e.preventDefault();
      nodeEl(st, next)?.focus();
      return;
    }
    e.preventDefault();
  }

  const nodeEl = (st, i) => [...(st.nodesG?.children ?? [])].find((g) => g.getAttribute("data-index") === String(i)) ?? null;

  /// The SVG of laid-out node `n`: a focusable group, then its links.
  function drawNode(st, n) {
    const problems = st.problems.get(n.id) ?? [];
    const worst = problems.some((p) => p.error) ? "error" : problems.length ? "warning" : null;
    const action = st.opts.onActivate ? st.opts.actionLabel ?? "Show it" : null;
    const mark = MARKS[st.opts.marks?.[n.id]] ? st.opts.marks[n.id] : null;
    const name = [describe(n, problems), mark ? MARKS[mark].said : null].filter(Boolean).join(", ");
    const lines = [
      svgText({ class: "pg-name", x: 16, y: 24 }, clip(n.id, mark ? 14 : 22)),
      svgText({ class: n.status ? "pg-line pg-status-line" : "pg-line", x: 16, y: 44 },
        clip(n.status ? statusText(n) : n.todo || "No task yet", 30)),
      svgText({ class: "pg-line", x: 16, y: 63 }, clip(`${KINDS[n.kind] ?? KINDS.model}${n.target ? ` · ${n.target}` : ""}`, 30)),
      svgText({ class: "pg-line", x: 16, y: 82 }, clip([n.model, n.checks.length ? `verify ${n.checks.join(",")}` : ""].filter(Boolean).join(" · ") || "—", 30)),
    ];
    const title = svg("title");
    title.textContent = [name, n.todo].filter(Boolean).join(". ");
    const selected = st.opts.selected != null && st.opts.selected === n.id;
    const port = st.opts.onConnect ? svg("title") : null;
    if (port) port.textContent = `Drag to another step to make it run after ${n.id}`;
    const g = svg("g", {
      class: "pg-node", tabindex: "0", role: action ? "button" : "img",
      "aria-label": action ? `${name}. ${action}` : name,
      "data-index": n.index, "data-step": n.id, "data-kind": n.kind, "data-status": n.status, "data-problem": worst,
      "data-mark": mark,
      "data-selected": selected ? "true" : null, "aria-current": selected ? "true" : null,
      transform: `translate(${n.x} ${n.y})`,
    }, title,
    svg("rect", { class: "pg-box", width: n.w, height: n.h, rx: 8 }),
    svg("rect", { class: "pg-bar", width: 6, height: n.h - 16, x: 4, y: 8, rx: 3 }),
    ...lines,
    // A suggested change says which in words, not only in its border (WCAG 1.4.1).
    mark ? svgText({ class: "pg-mark", x: n.w - (worst ? 32 : 12), y: 24, "text-anchor": "end", "aria-hidden": "true" }, MARKS[mark].short) : null,
    worst ? svg("g", { class: "pg-badge", "aria-hidden": "true" },
      svg("circle", { cx: n.w - 16, cy: 18, r: 10 }), svgText({ x: n.w - 16, y: 23, "text-anchor": "middle" }, "!")) : null,
    // A handle to drag an arrow from (a shortcut: the designer's panel does the same).
    st.opts.onConnect ? svg("circle", { class: "pg-port", cx: n.w, cy: n.h / 2, r: 8, "aria-hidden": "true" }, port) : null);
    // Its issue and pull request: links of their own, after it in the tab order.
    let x = n.x + 16;
    const links = linksOf(n).map((l) => {
      const a = outLink(l.href, l.text, l.label, true);
      a.append(svgText({ x, y: n.y + n.h - 6 }, l.text));
      x += l.text.length * 7 + 14;
      return a;
    });
    return [g, ...links];
  }

  function drawEdges(st) {
    const out = [];
    for (const e of st.laid.edges) {
      out.push(svg("path", { class: `pg-edge pg-edge-${e.kind}`, d: e.path, "marker-end": `url(#${st.id}-${e.kind})` }));
      if (e.kind === "apply") {
        const label = svgText({ x: e.mid.x, y: e.mid.y + 4, "text-anchor": "middle" }, "apply");
        out.push(svg("g", { class: "pg-edge-label", "aria-hidden": "true" },
          svg("rect", { x: e.mid.x - 20, y: e.mid.y - 9, width: 40, height: 17, rx: 4 }), label));
      }
    }
    return out;
  }

  const marker = (st, kind) => svg("marker", {
    id: `${st.id}-${kind}`, viewBox: "0 0 10 10", refX: 9, refY: 5, markerWidth: 8, markerHeight: 8, orient: "auto-start-reverse",
  }, svg("path", { d: "M0 0L10 5L0 10z", class: `pg-arrowhead pg-arrowhead-${kind}` }));

  /// The table of the same steps, in plan order, with the same links.
  function drawTable(st) {
    const live = st.laid.nodes.some((n) => n.status);
    const checked = st.problems.size > 0;
    const marked = st.laid.nodes.some((n) => MARKS[st.opts.marks?.[n.id]]);
    const action = st.opts.onActivate ? st.opts.actionLabel ?? "Show it" : null;
    const heads = ["Step", "Kind", "Runs on", "After", "Applies", "Model", "Checks",
      ...(marked ? ["Suggested"] : []),
      ...(live ? ["Status"] : []), ...(checked ? ["Problems"] : []), ...(action || live ? ["Links"] : [])];
    const rows = st.laid.nodes.map((n) => {
      const links = linksOf(n).map((l) => outLink(l.href, l.text, l.label, false));
      const go = action ? html("button", { type: "button", class: "btn small", "aria-label": `${action}: step ${n.id}`, text: action }) : null;
      go?.addEventListener("click", () => st.opts.onActivate(n));
      const cells = [
        html("th", { scope: "row", class: "mono", text: n.id }),
        html("td", { text: KINDS[n.kind] ?? KINDS.model }),
        html("td", { class: "mono", text: n.target || "—" }),
        html("td", { text: n.after.join(", ") || "—" }),
        html("td", { text: n.apply ?? "—" }),
        html("td", { text: n.model ?? "—" }),
        html("td", { text: n.checks.join(", ") || "—" }),
        marked ? html("td", { text: MARKS[st.opts.marks?.[n.id]]?.short ?? "—" }) : null,
        live ? html("td", { text: statusText(n) || "—" }) : null,
        checked ? html("td", { text: (st.problems.get(n.id) ?? []).map((p) => `${p.error ? "Error" : "Warning"}: ${p.message}`).join(" ") || "—" }) : null,
        action || live ? html("td", { class: "pg-links" }, go, ...links) : null,
      ];
      return html("tr", { "data-step": n.id }, ...cells);
    });
    st.tableBox.replaceChildren(html("table", { class: "pg-table" },
      html("caption", { class: "visually-hidden", text: st.opts.label ?? "The plan's steps" }),
      html("thead", {}, html("tr", {}, ...heads.map((h) => html("th", { scope: "col", text: h })))),
      html("tbody", {}, ...rows)));
  }

  function drawLegend(st) {
    const line = (kind) => svg("svg", { viewBox: "0 0 28 10", "aria-hidden": "true" },
      svg("line", { x1: 1, y1: 5, x2: 27, y2: 5, class: `pg-edge pg-edge-${kind}` }));
    const statuses = Object.keys(STATUSES).filter((s) => st.laid.nodes.some((n) => n.status === s));
    const marks = Object.keys(MARKS).filter((m) => st.laid.nodes.some((n) => st.opts.marks?.[n.id] === m));
    st.legend.replaceChildren(...[
      html("li", {}, line("after"), "Runs after the step the arrow comes from"),
      html("li", {}, line("apply"), "apply: builds on that step's work"),
      ...statuses.map((s) => html("li", {}, html("span", { class: "pg-dot", "data-status": s, "aria-hidden": "true" }), STATUSES[s])),
      ...marks.map((m) => html("li", {}, html("span", { class: "pg-swatch", "data-mark": m, "aria-hidden": "true" }), MARKS[m].legend)),
      st.problems.size ? html("li", {}, html("span", { class: "pg-dot pg-dot-problem", "aria-hidden": "true", text: "!" }), "A problem the plan check found") : null,
      st.opts.onConnect ? html("li", {}, html("span", { class: "pg-dot pg-dot-port", "aria-hidden": "true" }), "Drag from a step's handle to another step to make that one run after it") : null,
      html("li", { text: "Each step: its name, its task or status, its kind and who runs it, its model and checks" }),
    ].filter(Boolean));
  }

  /// Draws `graph` in `box`, or draws it again there: the view (graph or table), how it
  /// was panned and zoomed, and the focused step stay. `opts`: label (the graph's name),
  /// caption, problems (the plan check's, marked on their steps), onActivate(node) and
  /// actionLabel (what activating a step does), selected (the step marked as chosen) and
  /// onConnect(from, to) (each step gets a handle to drag an arrow from to another step),
  /// and marks ({step: "added" | "removed" | "changed"}: the changes a model suggests,
  /// marked on their steps in words and in the legend).
  function show(box, graph, opts = {}) {
    let st = shown.get(box);
    if (!st || !box.contains(st.root)) {
      st = frame(box);
      shown.set(box, st);
    }
    const focused = st.nodesG?.contains(document.activeElement) ? document.activeElement.getAttribute?.("data-step") : null;
    st.opts = opts;
    st.problems = new Map();
    for (const p of opts.problems ?? []) if (p.step) (st.problems.get(p.step) ?? st.problems.set(p.step, []).get(p.step)).push(p);
    st.laid = layout(graph);
    st.svg.setAttribute("aria-label", `${opts.label ?? "Plan graph"}: ${st.laid.nodes.length} step${st.laid.nodes.length === 1 ? "" : "s"} in ${st.laid.layers.length} column${st.laid.layers.length === 1 ? "" : "s"}`);
    st.caption.textContent = opts.caption ?? "";
    st.caption.hidden = !opts.caption;
    st.nodesG = svg("g", { class: "pg-nodes" });
    for (const n of st.laid.nodes) st.nodesG.append(...drawNode(st, n));
    st.svg.replaceChildren(
      svg("defs", {}, marker(st, "after"), marker(st, "apply")),
      svg("g", { class: "pg-edges", "aria-hidden": "true" }, ...drawEdges(st)),
      st.nodesG,
      ...(st.laid.nodes.length ? [] : [svgText({ class: "pg-line", x: 24, y: 40 }, "No steps yet")]));
    drawTable(st);
    drawLegend(st);
    st.setView(st.view, false);
    fit(st, { keep: true });
    if (focused != null) {
      const again = [...st.nodesG.children].find((g) => g.getAttribute("data-step") === focused);
      again?.focus();
    }
    return st.laid;
  }

  /// Fits the graph in `box` to its view (after the dialog it is in opens).
  const fitShown = (box) => {
    const st = shown.get(box);
    if (st) fit(st);
  };

  /// Focuses the first step of the graph in `box`, if it has one.
  const focusFirst = (box) => {
    const st = shown.get(box);
    const first = st?.view === "graph" ? st.nodesG?.children[0] : st?.switch.children[1];
    first?.focus();
    return Boolean(first);
  };

  return {
    KINDS, STATUSES, MARKS, fromText, fromPlan, fromSteps, fromTasks, liveStatus, layout, describe, statusText, neighbour,
    show, fit: fitShown, focusFirst,
  };
})();
