// The plan view's summary strip (issue #1399), over a running plan's graph: one segment per
// step, in plan order, colored by its status, with its status's icon, and named with its step
// and status in words; each goes to its step in the graph, opening its part. The segments stay
// on one row, which scrolls sideways when a long plan has more than fit (#1539). Under them, on
// one line where they fit, the steps counted by status, the running steps with where they run,
// the plan's wait: lines as chips (what each waits for, whether that is open, and the plan
// that works on it with its progress), and when the plan started or how long it took. The plan
// graph (ui/plan-graph.js) draws it above its steps, from what their tasks say
// (docs/plan-view-data.md); docs/plan-summary.md says what it shows. Plain JavaScript, built
// with the page's el(), text with textContent only. Drawn again, it changes in place: focus
// stays where it is.
"use strict";

const planSummary = (() => {
  /// The statuses a step shows, in words, for a page without the one set (ui/app/12-status.js),
  /// which says them and the order the strip counts them in.
  const STATUSES = {
    done: "done",
    running: "running",
    paused: "paused",
    waiting: "waiting",
    failed: "failed",
    skipped: "skipped",
    cancelled: "cancelled",
    resumed: "resumed",
  };
  /// What became of a wait: line that holds the plan no longer, or holds it for its owner, by
  /// its state.
  const WAIT_STATES = { blocked: "waits for you", met: "done", dropped: "not waited for" };
  /// Each strip on the page, by its box: its parts and the step its segments' Tab stop is on.
  const drawn = new WeakMap();
  let seq = 0;

  const hasOwn = (table, key) => typeof key === "string" && Object.hasOwn(table, key);

  /// `status` in words ("done"), or itself when the strip doesn't know it.
  const wordOf = (status) => (hasOwn(STATUSES, status) ? STATUSES[status]
    : typeof statusEntry === "function" && statusEntry(status) ? statusEntry(status).word.toLowerCase() : String(status));

  /// Step `s`'s name for its segment: its step and its status in words, as its card says it
  /// (else the status's own word).
  function labelOf(s) {
    const word = s.status == null ? "" : wordOf(s.status);
    const said = s.said || `${word.charAt(0).toUpperCase()}${word.slice(1)}`;
    return said ? `Step ${s.id}: ${said}` : `Step ${s.id}`;
  }

  // ---------- what it shows ----------

  /// The progress of the plan that works on what wait `wait` waits for (`by`: { plan, title,
  /// steps, done, failed }): "plan 701 (Plan view) works on it: 1/3 done", or, for a wait on
  /// that plan itself, "Layout: 5/19 done, 1 failed".
  function byText(wait, by) {
    const progress = `${by.done}/${by.steps} done${by.failed ? `, ${by.failed} failed` : ""}`;
    if (wait === `plan ${by.plan}`) return by.title ? `${by.title}: ${progress}` : progress;
    return `plan ${by.plan}${by.title ? ` (${by.title})` : ""} works on it: ${progress}`;
  }

  /// Wait: line `w` (plan_run.waits) as its chip says it: what it waits for (`wait`), whether
  /// that is open (an issue, once GitHub said), the plan that works on it with its progress,
  /// and what became of it once it holds the plan no longer, or holds it for its owner
  /// (`ended`). `text` is all of it in a line, `title` the agent's own sentence.
  function chipOf(w) {
    const wait = String(w.wait ?? "");
    const open = w.open === true ? "open" : w.open === false ? "closed" : null;
    const by = w.by ? byText(wait, w.by) : null;
    // One that ended before the plan it was for did (#4172) has a `why`: that plan isn't done.
    const ended = w.state === "met" && w.why ? "wait over" : hasOwn(WAIT_STATES, w.state) ? WAIT_STATES[w.state] : null;
    return {
      wait, state: w.state ?? "waiting", open, by, ended,
      text: [wait, open, by, ended].filter(Boolean).join(" · "),
      title: w.text || "",
    };
  }

  /// When plan run `run` started ("Started 9:41 AM"), or how long it took once it ended
  /// ("Took 1 h 5 min", with both times as its title); null while that isn't known.
  function timeOf({ startedMs: start = null, endedMs: end = null }) {
    if (start == null) return null;
    if (end == null) return { text: `Started ${stamp(start)}`, title: "" };
    return { text: `Took ${spanText(Math.max(0, end - start))}`, title: `Started ${stamp(start)}, ended ${stamp(end)}` };
  }

  /// What the strip shows of a running plan: its `steps` in plan order, each { id, status,
  /// said, where }: its status, that status in words as its card says it ("Running on w2 for
  /// 14 min, attempt 2 of 3"), and where it runs; and `run`, the plan's { startedMs, endedMs,
  /// waits } (its plan_run). It gives
  /// - `segments`: one per step, { id, status, label }: `label` its step and status in words;
  /// - `total`, and `counts`: { status, count, text } for each status a step has, in order;
  /// - `running`: { id, where } for each running step;
  /// - `waits`: each wait: line's chip (chipOf);
  /// - `time`: { text, title }, when it started or how long it took, or null.
  function of(steps, run = null) {
    const statuses = steps.map((s) => s.status).filter((s) => s != null);
    // Worst first, as every roll-up of statuses (ui/app/12-status.js; any other after them).
    const known = typeof statusSet === "function" ? statusSet().map((s) => s.key) : Object.keys(STATUSES);
    const order = [...known, ...new Set(statuses.filter((s) => !known.includes(s)))];
    const counts = order.map((status) => {
      const count = statuses.filter((s) => s === status).length;
      const text = typeof statusCounted === "function" && known.includes(status) ? statusCounted(status, count) : `${count} ${wordOf(status)}`;
      return { status, count, text };
    }).filter((c) => c.count);
    return {
      segments: steps.map((s) => ({ id: s.id, status: s.status ?? null, label: labelOf(s) })),
      total: steps.length,
      counts,
      running: steps.filter((s) => s.status === "running").map((s) => ({ id: s.id, where: s.where || null })),
      waits: (run?.waits ?? []).map(chipOf),
      time: timeOf(run ?? {}),
    };
  }

  // ---------- drawing ----------

  /// The strip's frame in `box`, made once: its segments, on one row (a toolbar: Tab goes to one
  /// of them, the arrow keys, Home and End move along them, and a click or Enter goes to its
  /// step); then on one line where they fit, its counts, its running steps, its wait chips and
  /// its time.
  function frame(box) {
    const id = `psum-${++seq}`;
    const st = { ids: [], current: null, goTo: null, icon: null };
    st.segs = el("div", { class: "psum-segs", role: "toolbar", "aria-label": "Go to a step" });
    st.counts = el("ul", { class: "psum-counts", "aria-label": "Steps by status" });
    st.time = el("p", { class: "psum-time" });
    st.running = el("p", { class: "psum-running" });
    st.chips = el("ul", { class: "psum-chips", "aria-labelledby": `${id}-waits` });
    st.waits = el("div", { class: "psum-waits" }, el("span", { class: "psum-label", id: `${id}-waits`, text: "Waits for" }), st.chips);
    st.root = el("div", { class: "psum", role: "group", "aria-label": "Plan summary" },
      st.segs, el("div", { class: "psum-line" }, st.counts, st.running, st.waits, st.time));
    box.replaceChildren(st.root);
    st.segs.addEventListener("click", (e) => {
      const seg = e.target.closest?.(".psum-seg");
      if (!seg) return;
      rove(st, seg);
      st.goTo?.(seg.getAttribute("data-step"));
    });
    st.segs.addEventListener("keydown", (e) => {
      const seg = e.target.closest?.(".psum-seg");
      if (!seg) return;
      const segs = [...st.segs.children];
      const at = segs.indexOf(seg);
      let to;
      if (e.key === "ArrowRight") to = at + 1;
      else if (e.key === "ArrowLeft") to = at - 1;
      else if (e.key === "Home") to = 0;
      else if (e.key === "End") to = segs.length - 1;
      else return;
      e.preventDefault();
      const next = segs[Math.max(0, Math.min(segs.length - 1, to))];
      rove(st, next);
      next.focus();
    });
    return st;
  }

  /// Tab goes to segment `seg` (else the first), and to no other.
  function rove(st, seg) {
    const segs = [...st.segs.children];
    const at = segs.includes(seg) ? seg : segs[0] ?? null;
    st.current = at?.getAttribute("data-step") ?? null;
    for (const b of segs) b.setAttribute("tabindex", b === at ? "0" : "-1");
  }

  /// Button `b` as segment `s`: its step, its status (its color, by data-status) with its
  /// status's icon, and its name, in words, also as its tooltip.
  function paint(st, b, s) {
    b.setAttribute("data-step", s.id);
    const status = s.status ?? "";
    if (b.getAttribute("data-status") !== status) {
      b.setAttribute("data-status", status);
      const icon = st.icon?.(s.status);
      b.replaceChildren(...(icon ? [icon] : []));
    }
    b.setAttribute("aria-label", s.label);
    b.setAttribute("title", s.label);
  }

  /// Draws `summary` (of's) in `box`, or changes the strip there in place: while the plan has
  /// the same steps each segment keeps its button, and the focus, and Tab its segment.
  /// `goTo(id)` goes to step `id` in the graph, and `icon(status)` gives a status's icon
  /// (aria-hidden), for its segments and counts.
  function draw(box, summary, { goTo = null, icon = null } = {}) {
    let st = drawn.get(box);
    if (!st || !box.contains(st.root)) {
      st = frame(box);
      drawn.set(box, st);
    }
    st.goTo = goTo;
    st.icon = icon;
    const ids = summary.segments.map((s) => s.id);
    let focused = null;
    if (ids.length !== st.ids.length || ids.some((id, i) => id !== st.ids[i])) {
      const active = document.activeElement;
      focused = active && st.segs.contains(active) ? active.getAttribute("data-step") : null;
      st.segs.replaceChildren(...ids.map(() => el("button", { type: "button", class: "psum-seg", tabindex: "-1" })));
      st.ids = ids;
    }
    const segs = [...st.segs.children];
    summary.segments.forEach((s, i) => paint(st, segs[i], s));
    const find = (id) => segs.find((b) => b.getAttribute("data-step") === id) ?? null;
    rove(st, find(st.current));
    // A segment that had the focus as the steps changed has it again, without scrolling.
    if (focused != null) find(focused)?.focus({ preventScroll: true });

    st.counts.replaceChildren(
      el("li", { class: "psum-total", text: `${summary.total} step${summary.total === 1 ? "" : "s"}` }),
      ...summary.counts.map((c) => el("li", { class: "psum-count", "data-status": c.status },
        el("span", { class: "psum-swatch", "data-status": c.status, "aria-hidden": "true" }, icon?.(c.status) ?? null),
        c.text)));
    st.time.textContent = summary.time?.text ?? "";
    if (summary.time?.title) st.time.setAttribute("title", summary.time.title);
    else st.time.removeAttribute("title");
    st.time.hidden = !summary.time;
    st.running.replaceChildren(...(summary.running.length ? ["Running: ", ...summary.running.flatMap((r, i) => [
      ...(i ? [", "] : []), el("span", { class: "mono", text: r.id }), ...(r.where ? [` on ${r.where}`] : []),
    ])] : []));
    st.running.hidden = !summary.running.length;
    st.chips.replaceChildren(...summary.waits.map((w) => el("li", { class: "psum-chip", "data-state": w.state, title: w.title || null },
      el("span", { class: "psum-wait mono", text: w.wait }),
      ...[w.open, w.by].filter(Boolean).map((part) => ` · ${part}`),
      ...(w.ended ? [" · ", el("span", { class: "psum-chip-state", text: w.ended })] : []))));
    st.waits.hidden = !summary.waits.length;
  }

  return { of, draw };
})();
