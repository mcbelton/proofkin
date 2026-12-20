// The plan view's Timeline (issue #1399): a running plan's steps over time, a view of its graph
// (ui/plan-graph.js) beside the graph and the table. A row per step, grouped by the layout's
// parts (ui/plan-layout.js), in plan order. A step that started has a bar from when it started
// to when it ended, or to now while it goes, in its status's color as its card's stripe is, with
// its words under it: its status, its peer and how long it took (or has so far). The waits its
// agent recorded (for a free slot, CI, a person...) are striped on its bar, apart from its work,
// and said in its words. A line marks now while the plan goes, and a step that hasn't started
// says what it waits for. The plan graph draws it from what the steps' tasks say
// (docs/plan-view-data.md); docs/plan-timeline.md says what it shows. Plain JavaScript, built
// with the page's el(), text with textContent only; where a bar goes is set through the CSSOM,
// as the page's CSP forbids style attributes.
"use strict";

const planTimeline = (() => {
  /// A step's status in words.
  const STATUSES = {
    waiting: "Waiting",
    running: "Running",
    paused: "Paused",
    done: "Done",
    failed: "Failed",
    skipped: "Skipped",
    cancelled: "Cancelled",
    resumed: "Resumed",
    timed_out: "Timed out",
    lost_contact: "Lost contact",
    needs_you: "Needs you",
    cancelling: "Cancelling…",
  };
  /// What a wait of each kind (a step card's waits[].kind, docs/plan-view-data.md) is for, as
  /// said after how long it lasted: "5 min for a free slot".
  const WAITED = {
    slot: "for a free slot",
    folder: "for a free folder",
    ci: "for CI",
    github: "on GitHub",
    merge: "to merge",
    person: "for a person",
    signoff: "for a sign-off",
    approval: "for an approval",
    retry: "to try again",
    peer: "for its peer to finish its work",
    peer_paused: "for its peer to resume",
    other: "for something else",
  };
  /// The statuses of a step that hasn't ended: its bar goes on to now.
  const GOING = new Set(["waiting", "running", "paused", "needs_you", "lost_contact", "cancelling"]);
  /// Whether step `s` goes on: its status hasn't ended, and, for Lost contact, which a step that
  /// ended as its peer went away keeps too (#2620), it has no end time.
  const goes = (s) => GOING.has(s.status) && !(s.status === "lost_contact" && timeOf(s.endedMs) != null);
  /// The least time a plan that goes is drawn over (ms), so that one that just started doesn't
  /// stretch its first seconds over the whole width.
  const LEAST = 60_000;

  const hasOwn = (table, key) => typeof key === "string" && Object.hasOwn(table, key);
  /// `ms` if it is a time, else null.
  const timeOf = (ms) => (Number.isFinite(ms) ? ms : null);
  /// A percentage, to the thousandth.
  const round = (pct) => Math.round(pct * 1000) / 1000;
  /// "1", "1 and 2", "1, 2 and 3".
  const andList = (items) => (items.length > 1 ? `${items.slice(0, -1).join(", ")} and ${items.at(-1)}` : items.join(""));

  // ---------- what it shows ----------

  /// How long something has gone on, `ms`, to the minute ("less than a minute", "4 min",
  /// "1 h 5 min"): the Timeline is drawn again every so often, not every second.
  function soFar(ms) {
    const mins = Math.floor(Math.max(0, ms) / 60_000);
    if (mins < 1) return "less than a minute";
    const [h, m] = [Math.floor(mins / 60), mins % 60];
    return h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`;
  }

  /// A step's waits (each { kind, open, ms }) in words: how long it waited for each kind, then
  /// what it still waits for: "waited 5 min for a free slot and 15 min for CI, waiting for a
  /// person for 25 min".
  function waitWords(waits) {
    const waited = new Map();
    for (const w of waits) if (!w.open) waited.set(w.kind, (waited.get(w.kind) ?? 0) + w.ms);
    const over = [...waited].map(([kind, ms]) => `${spanText(ms)} ${WAITED[kind]}`);
    return [
      over.length ? `waited ${andList(over)}` : "",
      ...waits.filter((w) => w.open).map((w) => `waiting ${WAITED[w.kind]} for ${soFar(w.ms)}`),
    ].filter(Boolean).join(", ");
  }

  /// Step `s`'s row (see of): its bar placed by `at(ms)` (a time's place along the axis, in
  /// percent; null while no step has started), going on to `end`, the axis's end, while the
  /// step goes; or, for a step that hasn't started, what it waits for.
  function rowOf(s, at, end) {
    const id = String(s.id);
    const status = s.status ?? null;
    const said = String(s.said ?? "").trim();
    const word = status === "resumed" && said ? said : hasOwn(STATUSES, status) ? STATUSES[status] : String(status ?? "");
    const from = at ? timeOf(s.startedMs) : null;
    if (from == null) {
      // What it waits for, as its card says it.
      const text = status === "waiting" && (!said || said === STATUSES.waiting) ? "Waiting to start" : said || word || "Not started";
      return { id, status, bar: null, waits: [], label: "", title: "", text };
    }
    const going = goes(s);
    const ended = going ? null : timeOf(s.endedMs);
    const to = Math.max(from, going ? end : ended ?? from);
    const waits = [];
    for (const w of s.waits ?? []) {
      const since = timeOf(w?.since_ms);
      if (since == null) continue;
      const open = timeOf(w.until_ms) == null;
      const [a, b] = [Math.max(from, since), Math.min(to, open ? to : w.until_ms)];
      if (!(b > a)) continue;
      const kind = hasOwn(WAITED, w.kind) ? w.kind : "other";
      // A wait still open when its step ended ended with it.
      const still = open && going;
      waits.push({
        kind,
        open: still,
        ms: b - a,
        left: round(((a - from) / (to - from)) * 100),
        width: round(((b - a) / (to - from)) * 100),
        text: still ? `Waiting ${WAITED[kind]} for ${soFar(b - a)}` : `Waited ${spanText(b - a)} ${WAITED[kind]}`,
      });
    }
    const took = going ? `${soFar(to - from)} so far` : ended != null ? spanText(to - from) : "";
    const label = [word, s.peer, took, ["failed", "timed_out", "lost_contact"].includes(status) ? s.failure : "", waitWords(waits)].filter(Boolean).join(" · ");
    return {
      id,
      status,
      bar: { left: at(from), width: round(at(to) - at(from)) },
      waits,
      label,
      title: `${label}. Started ${stamp(from)}${ended != null ? `, ended ${stamp(ended)}` : ""}`,
      text: "",
    };
  }

  /// What the Timeline shows of a running plan, as of `now` (ms). `steps` are its steps in plan
  /// order, each { id, status, said, peer, startedMs, endedMs, waits, failure }: its status as
  /// its card shows it and says it, the peer it runs or ran on, when it started and ended, the
  /// waits its card recorded ({ kind, since_ms, until_ms }) and why it failed. `parts` are the
  /// layout's, each { key, title, progress, steps } (a plan of one part has no headings), and
  /// `run` is the plan's { startedMs, endedMs }. It gives
  /// - `start` and `end`, the times its axis spans: from when the plan (or its first step)
  ///   started to now while it goes (`going`), else to when it ended; null before any did;
  /// - `now`: where the line for now is, in percent along the axis, while the plan goes;
  /// - `axis`: its start and end in words, and `label`, its name;
  /// - `rows`, in plan order, and `parts`, each { key, title, progress, rows }. A row is { id,
  ///   status, bar, waits, label, title, text }: a step that started has a `bar` ({ left,
  ///   width }, in percent along the axis) with its `waits` ({ kind, open, ms, text, left,
  ///   width }, in percent of the bar), its `label` (its status, peer and how long it took, in
  ///   words, with its waits) and its `title`; one that hasn't says what it waits for (`text`);
  /// - `timed`: whether it changes as time passes, and `waited`: whether a bar has a wait.
  function of(steps, { parts = [], run = null, now = Date.now() } = {}) {
    const list = Array.from(steps ?? []);
    const going = timeOf(run?.endedMs) == null && list.some(goes);
    const times = [run?.startedMs, run?.endedMs, ...list.flatMap((s) => [
      s.startedMs, s.endedMs, ...Array.from(s.waits ?? [], (w) => [w?.since_ms, w?.until_ms]).flat(),
    ])].filter(Number.isFinite);
    let [start, end] = [null, null];
    if (times.length) {
      // While the plan goes, the axis ends now (or at the latest time its agent gave, should its
      // clock be ahead of the page's), and spans a minute at least.
      end = going ? Math.max(now, ...times) : Math.max(...times);
      start = Math.min(...times, end - (going ? LEAST : 1000));
    }
    const at = start == null ? null : (ms) => round(Math.min(100, Math.max(0, ((ms - start) / (end - start)) * 100)));
    const rows = list.map((s) => rowOf(s, at, end));
    const groups = [];
    const placed = new Set();
    const given = Array.from(parts ?? []);
    if (given.length > 1) {
      given.forEach((p, k) => {
        const ids = new Set(Array.from(p.steps ?? [], String));
        const members = [];
        rows.forEach((r, i) => {
          if (placed.has(i) || !ids.has(r.id)) return;
          placed.add(i);
          members.push(r);
        });
        groups.push({ key: String(p.key ?? k + 1), title: String(p.title || `Part ${k + 1}`), progress: String(p.progress ?? ""), rows: members });
      });
    }
    const rest = rows.filter((_, i) => !placed.has(i));
    if (rest.length || !groups.length) groups.push({ key: "", title: null, progress: "", rows: rest });
    const count = `${list.length} step${list.length === 1 ? "" : "s"}`;
    return {
      start,
      end,
      going,
      now: going && at ? at(end) : null,
      axis: at ? { start: stamp(start), end: going ? "Now" : stamp(end) } : null,
      label: at ? `Timeline of ${count}, from ${stamp(start)} to ${going ? "now" : stamp(end)}` : `Timeline of ${count}, none started`,
      parts: groups,
      rows,
      timed: going && Boolean(at),
      waited: rows.some((r) => r.waits.length > 0),
    };
  }

  // ---------- drawing ----------

  /// `node` placed `left` percent along what holds it, and `width` percent wide if given.
  function place(node, left, width = null) {
    node.style.left = `${left}%`;
    if (width != null) node.style.width = `${width}%`;
    return node;
  }

  /// Row `r` (of's) as an item of its part's list: its step's name, then its bar with its waits
  /// striped on it and its words under it (from the bar's start, or up to its end when the bar
  /// is on the right half, so they have room), or what it waits for; and its stretch of the
  /// line for now, at `now` percent, while the plan goes.
  function rowEl(r, now) {
    const track = el("div", { class: "ptl-track" });
    if (r.bar) {
      const bar = place(el("span", { class: "ptl-bar", "data-status": r.status ?? "", title: r.title }), r.bar.left, r.bar.width);
      for (const w of r.waits) {
        bar.append(place(el("span", { class: "ptl-wait", "data-wait": w.kind, "data-open": w.open ? "true" : null, title: w.text }), w.left, w.width));
      }
      const right = r.bar.left + r.bar.width / 2 > 50;
      const label = el("p", { class: right ? "ptl-label ptl-label-end" : "ptl-label", text: r.label });
      if (right) label.style.marginRight = `${round(100 - r.bar.left - r.bar.width)}%`;
      else label.style.marginLeft = `${r.bar.left}%`;
      track.append(el("div", { class: "ptl-lane", "aria-hidden": "true" }, bar), label);
    } else {
      track.append(el("p", { class: "ptl-label ptl-not-started", text: r.text }));
    }
    if (now != null) track.append(place(el("span", { class: "ptl-now", "aria-hidden": "true" }), now));
    return el("li", { class: "ptl-row", "data-step": r.id, "data-status": r.status ?? "" },
      el("span", { class: "ptl-name mono", text: r.id }), track);
  }

  /// Draws `timeline` (of's) in `box`, in place of what was there: over its rows, when it
  /// started and now (or when it ended); each part's heading with its progress over its rows (a
  /// plan of one part has none); and under them what the bars, their stripes and the line mean.
  function draw(box, timeline) {
    const t = timeline;
    const head = t.axis ? el("div", { class: "ptl-head", "aria-hidden": "true" },
      el("span", { text: "Step" }),
      el("div", { class: "ptl-axis" }, el("span", { text: t.axis.start }), el("span", { text: t.axis.end }))) : null;
    const groups = t.parts.map((p) => {
      const rows = el("ol", { class: "ptl-rows" }, p.rows.map((r) => rowEl(r, t.now)));
      if (p.title == null) return rows;
      return el("section", { class: "ptl-part", "data-part": p.key },
        el("h3", { class: "ptl-part-h", text: p.title }),
        p.progress ? el("p", { class: "ptl-part-progress", text: p.progress }) : null,
        rows);
    });
    const key = [
      t.axis ? `Each bar runs from when its step started to when it ended${t.now != null ? ", or to now, where the line is" : ""}.` : "",
      t.waited ? "A striped stretch of a bar is time its step waited, apart from its work: its words say what for." : "",
    ].filter(Boolean).join(" ");
    box.replaceChildren(el("div", { class: "ptl", role: "group", "aria-label": t.label },
      head, ...groups, key ? el("p", { class: "ptl-key muted small", text: key }) : null));
  }

  return { of, draw };
})();
