// The Plans view (issue #1499): the plans running, waiting or paused here, and those that ended
// in the last day, from the Plans view's graph (ui/plans-graph.js), drawn as the plan view
// (#1399, ui/plan-graph.js) draws a plan's steps: SVG cards placed by the plan view's layout
// (ui/plan-layout.js), at 100% and never shrunk (no text under 12 px, nothing cut; a large view
// scrolls in its canvas, and zoom never goes below 100%). A chain of plans reads left to right
// and wraps onto rows like text; plans no wait joins sit side by side.
// - A card per plan, like a step's in the plan view: its id, title and status (an icon, a
//   stripe and words: when it started, or when and how it ended), what it waits for, a
//   progress strip of its steps by status with their counts in words, its running steps each
//   naming its peer, and its issue. An ended plan's card is dimmed.
// - An arrow per wait, in wait order, from the plan that works on what it waits for to the line
//   of the waiting plan's card that says so ("Waits for #1399 to merge"): its label. A wait no
//   plan will meet is a card of its own, flagged as holding its chain, with its arrows.
// - Over the plans, a row of the squad's peers, each with the plan steps it runs now, its free
//   slots and this agent's tasks in its queue, next first (#1839). A peer offline, on standby or
//   a squad's member that isn't connected, says so, and one whose machine runs as many tasks as
//   its task budget allows says it is full (#2332).
// - A plan's card shows its priority while it hasn't ended, urgent and high on a badge, and each
//   of its steps that waits for room with its place ("fix: 2nd in line on belton-devbox") and
//   whether it moved up a priority for waiting long (#1839).
// Every card is focusable and named for screen readers, the arrows said in the names of the
// cards they go to, as the plan view's are. Hovering or focusing a card lights up its arrows,
// the cards at their other ends and the peers its steps run on. Tab goes through the peers,
// then the plans chain by chain; the arrow keys follow the arrows; + and − zoom. Drawn in the
// page (the Plans button in Tasks), a plan's card does what its card in Tasks does: it is a
// button that opens its plan view, as a step's card in the plan view shows its task, and its
// buttons, offered as its status allows, pause or resume it, start it now (the page asks
// first) and change its priority (Priority, a menu the page opens). A plan waiting to start, and
// a step waiting for room, move up, down or to the top within their priority with buttons of
// their own, or Alt+Up, Alt+Down and Alt+Shift+Up (#1839). Plain JavaScript, no library; text
// goes in with textContent only, and times through stamp().
"use strict";

const plansView = (() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  /// The zoom levels + and − go through: never below 100%, so no text is under 12 px.
  const ZOOMS = [1, 1.25, 1.5, 2, 3];
  /// The width the view is laid out for while it can't be measured (it isn't shown yet).
  const WIDTH = 760;
  /// A status's icon beside its words, in 12 × 12, as the plan view's cards draw it (the shape
  /// of its chip's glyph): a check, a cross, a play mark, three dots, a pause mark, a struck
  /// circle, a turning arrow, a clock run a quarter, a broken line, an exclamation mark, a dashed
  /// circle; a flag for a wait no plan will meet, a power sign for a peer that is offline, and a
  /// dash for any other (a peer that runs no plan step).
  const ICONS = {
    done: "M2.5 6.5 L5 9 L9.5 3.5",
    failed: "M3 3 L9 9 M9 3 L3 9",
    running: "M3.5 2.5 L9.5 6 L3.5 9.5 Z",
    waiting: "M2.5 6 h0.01 M6 6 h0.01 M9.5 6 h0.01",
    paused: "M4.5 2.5 V9.5 M7.5 2.5 V9.5",
    cancelled: "M6 1.5 A4.5 4.5 0 1 1 5.99 1.5 Z M2.8 9.2 L9.2 2.8",
    resumed: "M10 6 A4 4 0 1 1 8.8 3.2 M9.2 1 V3.6 H6.6",
    timed_out: "M6 1.5 A4.5 4.5 0 1 1 5.99 1.5 Z M6 1.5 V6 H10.5",
    lost_contact: "M7 1.5 L4 6 H8 L5 10.5",
    needs_you: "M6 2 V7.5 M6 9.5 V10",
    cancelling: "M6 1.5 A4.5 4.5 0 0 1 9.2 2.8 M10.5 6 A4.5 4.5 0 0 1 9.2 9.2 M6 10.5 A4.5 4.5 0 0 1 2.8 9.2 M1.5 6 A4.5 4.5 0 0 1 2.8 2.8",
    held: "M3 10.5 V1.5 M3 2 H9.5 L7.5 4.5 L9.5 7 H3",
    offline: "M6 1.5 V6 M3.2 3.7 A4 4 0 1 0 8.8 3.7",
    other: "M5 6 H7",
  };
  /// The status an ended plan's card shows (its icon and its stripe), by how it ended.
  const ENDED = { merged: "done", done: "done", failed: "failed", cancelled: "cancelled", resumed: "resumed" };
  /// How a plan ended, in words.
  const HOW = { merged: "Merged", done: "Done", failed: "Failed", cancelled: "Cancelled" };
  /// What became of a wait that holds its plan no longer, or holds it for its owner, as the plan
  /// view's summary strip says it.
  const WAIT_STATES = { blocked: "waits for you", met: "done", dropped: "not waited for" };
  /// What a plan card's status says, in the legend.
  const LEGEND = {
    running: "Running: one of its steps started",
    waiting: "Waiting: none of its steps started yet",
    paused: "Paused by its owner",
    done: "Ended: merged or done",
    failed: "Ended: failed",
    cancelled: "Ended: cancelled",
    resumed: "Ended: resumed by a later plan",
  };
  /// The room a plan's card gives its progress strip, and the strip's height in it.
  const STRIP = 16;
  const STRIP_H = 10;
  /// The band of a section's heading (Peers, Plans) over its cards.
  const HEAD = 36;
  /// How far from the middle of a gap between places the arrows that don't go on to the next
  /// place run: those leaving left of it, those coming in right of it.
  const LANE = 6;
  /// What the view says when it has no plan.
  const EMPTY = "No plans are running, waiting or paused here, and none ended in the last day.";
  /// What activating a plan's card does, said at the end of its name.
  const OPEN = "Open its plan view";
  /// The buttons a plan's card offers, as its card in Tasks does: what each says, and says while
  /// its request runs, its accessible name (`name(node, step)`, and `busyName` while its request
  /// runs), what it does (its tooltip), and its place on the card. Pause plan and Resume plan share
  /// a place, as in Tasks: one turns into the other there, keeping the focus. Priority opens a
  /// menu. Move up, Move down and Move to top move a plan waiting to start, or one of its steps
  /// that waits for room (`step`), within its priority; `keys` is each one's shortcut (#1839).
  const ACTIONS = {
    pause: {
      slot: "pause", label: "Pause plan", busy: "Pausing…", name: (n) => `Pause plan ${n.id}`,
      title: "No step that hasn't started starts until you resume the plan",
    },
    resume: {
      slot: "pause", label: "Resume plan", busy: "Resuming…", name: (n) => `Resume plan ${n.id}`,
      title: "Go on where the plan left off",
    },
    start: {
      slot: "start", label: "Start now", busy: "Starting…", name: (n) => `Start plan ${n.id} now`,
      title: "Start the plan's steps now, without waiting for what it waits for (it asks first)",
    },
    priority: {
      slot: "priority", label: "Priority", busy: "Saving…", menu: true, name: (n) => `Priority for plan ${n.id}`,
      busyName: (n) => `Saving priority for plan ${n.id}…`,
      title: "Change the plan's priority: its work that waits for room starts in that order, and its steps that run go on",
    },
    up: {
      slot: "up", label: "Move up", busy: "Moving…", keys: "Alt+ArrowUp", name: (n, step) => `Move up: ${movedOf(n, step)}`,
      title: "Before the one ahead of it at its priority (Alt+Up)",
    },
    down: {
      slot: "down", label: "Move down", busy: "Moving…", keys: "Alt+ArrowDown", name: (n, step) => `Move down: ${movedOf(n, step)}`,
      title: "After the one behind it at its priority (Alt+Down)",
    },
    top: {
      slot: "top", label: "Move to top", busy: "Moving…", keys: "Alt+Shift+ArrowUp", name: (n, step) => `Move to top: ${movedOf(n, step)}`,
      title: "First at its priority (Alt+Shift+Up)",
    },
  };
  /// The ways a plan or a step moves within its priority, by their keys: Alt+Up, Alt+Down and
  /// Alt+Shift+Up.
  const MOVES = ["up", "down", "top"];
  /// What a move button moves, in its name: "plan 644", or "step fix of plan 752".
  const movedOf = (n, step) => (step == null ? `plan ${n.id}` : `step ${step} of plan ${n.id}`);
  /// A card's buttons: the font of their words (none under 12 px), their height (a target 24 px
  /// square at least), the room each side of their words, the gaps between them, and the room
  /// over them, under the card's lines.
  const ACT = { font: { size: 12, weight: 600, mono: false, lineHeight: 24 }, h: 24, padX: 10, gap: 8, gapY: 6, top: 6 };
  /// What the button in each place can say: it is as wide as the widest, so it keeps its size as
  /// it turns into the other or says that its request runs.
  const SAYS = {};
  for (const a of Object.values(ACTIONS)) (SAYS[a.slot] ??= []).push(a.label, a.busy);
  /// Each view on the page, by its container: what it shows and how it is zoomed.
  const shown = new WeakMap();
  let seq = 0;

  const hasOwn = (table, key) => typeof key === "string" && Object.hasOwn(table, key);
  /// "1", "1 and 2", "1, 2 and 3".
  const andList = (items) => (items.length > 1 ? `${items.slice(0, -1).join(", ")} and ${items.at(-1)}` : items.join(""));
  /// "1 step", "2 steps".
  const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
  /// "plan 663", "plans 761 and 762".
  const plansWords = (ids) => `plan${ids.length === 1 ? "" : "s"} ${andList(ids)}`;
  const round = (v) => Math.round(v * 10) / 10;
  /// A part of an accessible name, without the stop it may end with: the parts are joined by
  /// stops.
  const sentence = (text) => String(text).replace(/[\s.]+$/, "");

  // ---------- what each card says ----------

  /// A node's name, the first line of its card and its name for the layout: "plan 752", or, for
  /// a wait no plan will meet, "wait: #1053", as a plan's wait: line says it.
  const nameOf = (n) => (n.type === "plan" ? `plan ${n.id}` : `wait: ${n.wait}`);

  /// The status plan node `n`'s card shows (its icon and its stripe), as a step's: running,
  /// waiting or paused while it hasn't ended, else how it ended.
  const statusOf = (n) => (n.live ? n.state : hasOwn(ENDED, n.ended?.how) ? ENDED[n.ended.how] : "done");

  /// Plan node `n`'s status line: its state and when it started ("Running · started 9:41 PM",
  /// "Paused by belton · started 9:13 PM"), or how and when it ended ("Merged · ended 7:13 PM",
  /// "Resumed in plan 653 · ended 9:13 PM").
  function stateText(n) {
    const when = (word, ms) => (ms != null ? ` · ${word} ${stamp(ms)}` : "");
    if (n.live) {
      const state = n.state === "paused" ? `Paused${n.paused?.by ? ` by ${n.paused.by}` : ""}`
        : n.state === "running" ? "Running" : "Waiting";
      return `${state}${when("started", n.startedMs)}`;
    }
    const how = n.ended?.how === "resumed" ? `Resumed in plan ${n.ended.resumedIn}`
      : hasOwn(HOW, n.ended?.how) ? HOW[n.ended.how] : "Ended";
    return `${how}${when("ended", n.endedMs)}`;
  }

  /// The waits plan node `n`'s card shows, in its order: each of a plan that hasn't ended, and
  /// of one that ended those an arrow still goes to (a wait it met) and those that ended before
  /// the plan they were for did, which have no arrow (#4172).
  const waitsShown = (n) => n.waits.filter((w) => n.live || w.from.length || w.hold || w.why);

  /// What became of wait `w` (WAIT_STATES), or null while it waits. One that ended before the
  /// plan it was for did (#4172) has a `why`: that plan isn't done.
  const waitEnded = (w) => (w.state === "met" && w.why ? "wait over" : hasOwn(WAIT_STATES, w.state) ? WAIT_STATES[w.state] : null);

  /// What wait `w` says on plan node `n`'s card, where its arrows end: what the plan waits for,
  /// as its card in Tasks words it ("Waits for #1399 to merge"), and what became of it.
  function waitText(n, w) {
    const ended = waitEnded(w);
    const state = ended ? ` · ${ended}` : "";
    return `${n.live ? "Waits" : "Waited"} for ${w.label}${state}`;
  }

  /// Wait `w` of plan node `n` in its card's accessible name, with where its arrows come from
  /// (`names`: each node's, by key): "Waits for #1399 to merge, from plan 752".
  function waitSaid(n, w, names) {
    const from = w.from.map((key) => names.get(key)).filter(Boolean);
    const source = from.length ? `, from ${andList(from)}` : w.hold ? ", which no plan will meet" : "";
    const ended = waitEnded(w);
    const state = ended ? `: ${ended}` : "";
    return `${n.live ? "Waits" : "Waited"} for ${w.label}${source}${state}`;
  }

  /// The waits no plan will meet that hold plan node `n`, by name: "Held by wait: #1053".
  const heldText = (n, names) => (n.heldBy.length ? `Held by ${andList(n.heldBy.map((key) => names.get(key)))}` : null);

  /// Plan node `n`'s steps counted by status: "3 steps: 1 done, 1 running, 1 needs you", each
  /// status in words as every roll-up of statuses says it (ui/app/12-status.js).
  const countsText = (n) => {
    const counted = (c) => (typeof statusCounted === "function" && typeof statusEntry === "function" && statusEntry(c.status)
      ? statusCounted(c.status, c.count) : `${c.count} ${c.status}`);
    return `${plural(n.total, "step")}: ${n.counts.map(counted).join(", ")}`;
  };

  /// A plan's running step and the peer it runs on: "impl: running on belton-devbox", the peer
  /// by the name you show it by (#1890).
  const runningText = (r) => `${r.step}: running${r.peer ? ` on ${r.peerShown || r.peer}` : ""}`;

  /// A plan's step that waits for room, its place and whether it moved up (#1839): "fix: 2nd in
  /// line on belton-devbox, moved up to high for waiting long".
  const queuedText = (q) => `${q.step}: ${q.text}${q.raisedText ? `, ${q.raisedText}` : ""}`;

  /// Plan node `n`'s priority, in words (#1839): "Urgent priority".
  const priorityText = (n) => `${String(n.priority ?? "normal").replace(/^./, (c) => c.toUpperCase())} priority`;

  /// A badge shows a plan's priority on its card when it is urgent or high (#1839).
  const BADGED = new Set(["urgent", "high"]);

  /// What wait node `h` holds: "Holds its chain: plans 761 and 762".
  const holdsText = (h) => `Holds its chain: ${plansWords(h.held)}`;

  /// The plans that worked on the issue wait node `h` waits for, while it stayed open: "Plan
  /// 640 worked on it"; none for a wait on a plan.
  const workedText = (h) => (h.plans.length && !/^plan\s/i.test(h.wait)
    ? `${h.plans.length === 1 ? "Plan" : "Plans"} ${andList(h.plans)} worked on it` : null);

  /// Peer `p`'s state: "Runs 2 plan steps", "Runs no plan step", "Paused"; offline (#2332),
  /// "Offline", "Offline at your request" or "Offline · 1 plan step on it" (a step still said to
  /// run there).
  function peerState(p) {
    const count = p.steps.length;
    if (p.offline) {
      const word = p.offline === "yours" ? "Offline at your request" : "Offline";
      return count ? `${word} · ${plural(count, "plan step")} on it` : word;
    }
    if (p.paused) return count ? `Paused · runs ${plural(count, "plan step")}` : "Paused";
    return count ? `Runs ${plural(count, "plan step")}` : "Runs no plan step";
  }

  /// Peer `p`'s free slots: "2 of 4 slots free · 1 queued"; none while its machine runs as many
  /// tasks as its budget allows, "Full: its machine is at its task budget (4 of 4 tasks)"; none
  /// while it is offline, "Takes no work while offline", or "Not connected" (#2332).
  function slotsText(p) {
    if (p.offline === "disconnected") return "Not connected";
    if (p.offline) return "Takes no work while offline";
    const queued = p.queued ? ` · ${p.queued} queued` : "";
    if (p.full) return `Full: its machine is at its task budget (${p.full.running} of ${plural(p.full.budget, "task")})${queued}`;
    if (p.free == null || p.slots == null) return "Its free slots aren't known";
    return `${p.free} of ${plural(p.slots, "slot")} free${queued}`;
  }

  /// A plan's issue as its card says it: "Issue #1399", or, for a run tracked in Azure Boards
  /// (#1891), its work item there: "Work item 1399".
  const issueText = (issue) => (planText.isWorkItem(issue) ? `Work item ${issue.number}` : `Issue #${issue.number}`);

  /// Plan node `n` as the layout reads a card (`names`: each node's, by key): its name, title
  /// and status, its priority while it hasn't ended, then what it waits for (each wait a line of
  /// its own, where its arrows end), what holds its chain, room for its progress strip and its
  /// steps counted by status, its running steps with their peers, its steps that wait for room
  /// with their places (each with room under it for its buttons, `rooms[queued-<i>-acts]` px), the
  /// plan whose run it resumes, its issue, and `rooms.actions` px for its own buttons (none
  /// without).
  function planStep(n, names, rooms = {}) {
    return {
      id: names.get(n.key),
      kind: "plan",
      title: n.title,
      after: n.after.map((key) => names.get(key)).filter(Boolean),
      status: statusOf(n),
      statusText: stateText(n),
      lines: [
        n.live ? { role: "priority", text: priorityText(n) } : null,
        ...waitsShown(n).map((w, i) => ({ role: `wait-${i}`, text: waitText(n, w) })),
        n.heldBy.length ? { role: "held", text: heldText(n, names) } : null,
        n.total ? { role: "strip", space: STRIP } : null,
        { role: "counts", text: countsText(n) },
        ...n.running.map((r) => ({ role: "running", text: runningText(r) })),
        ...(n.queued ?? []).flatMap((q, i) => [
          { role: `queued-${i}`, text: queuedText(q) },
          rooms[`queued-${i}-acts`] > 0 ? { role: `queued-${i}-acts`, space: rooms[`queued-${i}-acts`] } : null,
        ]),
        n.resumes != null ? { role: "resumes", text: `Resumes plan ${n.resumes}` } : null,
        n.issue?.number != null ? { role: "issue", text: issueText(n.issue) } : null,
        rooms.actions > 0 ? { role: "actions", space: rooms.actions } : null,
      ].filter(Boolean),
    };
  }

  /// The buttons plan node `n`'s card offers, as its card in Tasks does: while it runs, waits or
  /// is paused, Pause plan, or Resume plan once paused, Start now while waits hold it, and
  /// Priority; and while it waits to start with others at its priority, Move up, Move down and
  /// Move to top (#1839). None for a team run this agent leads for a peer, nor once it ended.
  const actionsOf = (n) => (n.type !== "plan" || !n.live || n.lead ? []
    : [n.paused ? "resume" : "pause", ...(n.holding.length ? ["start"] : []), "priority", ...(n.moves ?? [])]);

  /// Plan node `n`'s groups of buttons, each under a line of its card: its own (`actionsOf`'s,
  /// under its lines), and each of its steps that waits for room's moves, under that step's
  /// line (#1839): { role (its room's), step (null for the plan's own), actions }.
  const actGroups = (n) => [
    { role: "actions", step: null, actions: actionsOf(n) },
    ...(n.queued ?? []).map((q, i) => ({ role: `queued-${i}-acts`, step: q.step, actions: n.live && !n.lead ? q.moves ?? [] : [] })),
  ];

  /// The room `rows` rows of a card's buttons take under its lines.
  const actsRoom = (rows) => (rows > 0 ? ACT.top + rows * ACT.h + (rows - 1) * ACT.gapY : 0);

  /// The width of the button in place `slot`: its widest words, and room each side of them.
  const slotWidth = (slot, measure) => Math.ceil(Math.max(...SAYS[slot].map((w) => measure(w, ACT.font)))) + 2 * ACT.padX;

  /// Buttons for `actions` (actionsOf's) left to right in a line `room` px wide, wrapping like
  /// words: each { action, slot, x, y, w, h } from the line's corner, and how many rows they take.
  function flowActs(actions, room, measure) {
    const acts = [];
    let [x, row] = [0, 0];
    for (const action of actions) {
      const { slot } = ACTIONS[action];
      const w = slotWidth(slot, measure);
      if (x > 0 && x + w > room) [x, row] = [0, row + 1];
      acts.push({ action, slot, x, y: row * (ACT.h + ACT.gapY), w, h: ACT.h });
      x += w + ACT.gap;
    }
    return { acts, rows: acts.length ? row + 1 : 0 };
  }

  /// What Start now asks before it drops what plan node `n` waits for (confirmDialog's title,
  /// body and confirm button): its waits that still hold it, as its card says them.
  function startAsk(n) {
    const waits = n.waits.filter((w) => n.holding.includes(w.wait)).map((w) => w.label);
    const them = waits.length === 1 ? "that wait" : "those waits";
    return {
      title: `Start plan ${n.id} now?`,
      body: `Plan ${n.id}${n.title ? ` (${n.title})` : ""} waits for ${andList(waits)}. Start now drops ${them}: its steps that `
        + "haven't started run as soon as they can. Its steps already done or running stay as they are.",
      confirm: `Start plan ${n.id} now`,
      irreversible: true,
    };
  }

  /// Wait node `h` (one no plan will meet) as the layout reads a card: its name, what it says,
  /// flagged as holding its chain, and the plans that worked on its issue.
  function holdStep(h, names) {
    const worked = workedText(h);
    return {
      id: names.get(h.key),
      kind: "wait",
      title: h.text,
      status: "held",
      statusText: holdsText(h),
      lines: worked ? [{ role: "worked", text: worked }] : [],
    };
  }

  /// Peer `p` as the layout reads a card: its name (the one you show it by, #1890), its state,
  /// its free slots, the plan steps it runs now and this agent's tasks in its queue, next first
  /// (#1839), under a line that says so when it starts its queue first in, first out (an older
  /// peer). Offline (#2332), its status is too.
  function peerStep(p) {
    const queue = p.queue?.tasks ?? [];
    return {
      id: p.shownAs || p.name,
      kind: "peer",
      status: p.offline ? "offline" : p.paused ? "paused" : p.steps.length ? "running" : "idle",
      statusText: peerState(p),
      lines: [
        { role: "slots", text: slotsText(p) },
        ...p.steps.map((s) => ({ role: "step", text: `plan ${s.plan}: ${s.step}` })),
        queue.length && !p.queue.ranked ? { role: "queue-note", text: FIFO } : null,
        ...queue.map((q, i) => ({ role: `queue-${i}`, text: q.text })),
      ].filter(Boolean),
    };
  }

  /// What an older peer's card says of its queue, which it starts first in, first out (#1839).
  const FIFO = "Its queue: first in, first out (an older release)";

  /// Plan node `n`'s accessible name: what its card says, in sentences, each wait with where its
  /// arrows come from, as the plan view's cards say what they run after.
  function describePlan(n, names) {
    return [
      `Plan ${n.id}${n.title ? `: ${n.title}` : ""}`,
      n.issue?.number != null ? `For ${issueText(n.issue).toLowerCase()}` : null,
      stateText(n).replaceAll(" · ", ", "),
      n.live ? priorityText(n) : null,
      ...waitsShown(n).map((w) => waitSaid(n, w, names)),
      heldText(n, names),
      countsText(n),
      ...n.running.map(runningText),
      ...(n.queued ?? []).map(queuedText),
      n.resumes != null ? `Resumes plan ${n.resumes}` : null,
    ].filter(Boolean).map(sentence).join(". ");
  }

  /// Wait node `h`'s accessible name: "Wait no plan will meet: #1053. #1053: open, and no plan
  /// works on it. Holds its chain: plans 761 and 762".
  const describeHold = (h) => [`Wait no plan will meet: ${h.wait}`, h.text, holdsText(h), workedText(h)]
    .filter(Boolean).map(sentence).join(". ");

  /// Peer `p`'s accessible name: "Peer w1. Runs 2 plan steps: step impl of plan 752 and step
  /// get of plan 718. 2 of 4 slots free", then this agent's tasks in its queue, next first: "In
  /// its queue: plan 668: graph, 2nd in line, urgent; plan 644: table, 4th in line" (#1839).
  function describePeer(p) {
    const steps = p.steps.map((s) => `step ${s.step} of plan ${s.plan}`);
    const queue = p.queue?.tasks ?? [];
    return [
      `Peer ${p.shownAs || p.name}`, `${peerState(p).replaceAll(" · ", ", ")}${steps.length ? `: ${andList(steps)}` : ""}`, slotsText(p),
      queue.length && !p.queue.ranked ? FIFO : null,
      queue.length ? `In its queue: ${queue.map((q) => q.text.replaceAll(" · ", ", ")).join("; ")}` : null,
    ].filter(Boolean).map(sentence).join(". ");
  }

  /// Plan node `n`'s progress strip in the room its card's line `l` gives it: a segment per
  /// step, in plan order, with its status, from the line's left to its right.
  function stripOf(n, l) {
    const count = n.steps.length;
    const gap = count > 1 && (l.maxWidth - (count - 1) * 2) / count >= 4 ? 2 : 0;
    const w = (l.maxWidth - (count - 1) * gap) / count;
    return n.steps.map((s, i) => {
      const x = round(l.x + i * (w + gap));
      return { step: s.step, task: s.task, status: s.status, x, y: l.top + (STRIP - STRIP_H) / 2, w: round(round(x + w) - x), h: STRIP_H };
    });
  }

  // ---------- the layout ----------

  /// A line of text in `font` at `x`, `top` (its line box's top), as the layout gives its cards'
  /// lines: `y` is its baseline.
  const textAt = (text, role, font, x, top) => ({
    text, role, x, top, y: round(top + (font.lineHeight - font.size) / 2 + font.size * 0.8),
    size: font.size, weight: font.weight, mono: font.mono, lineHeight: font.lineHeight,
  });

  /// Points [x, y] as { x, y }, without repeats or points in the middle of a straight run.
  function simplify(points) {
    const out = [];
    for (const [x, y] of points) {
      const last = out.at(-1);
      if (!last || last.x !== x || last.y !== y) out.push({ x, y });
    }
    for (let i = out.length - 2; i > 0; i -= 1) {
      const [a, b, c] = [out[i - 1], out[i], out[i + 1]];
      if ((a.x === b.x && b.x === c.x) || (a.y === b.y && b.y === c.y)) out.splice(i, 1);
    }
    return out;
  }

  /// Points { x, y } as an SVG path of straight lines.
  const pathOf = (points) => points.map((pt, i) => `${i ? "L" : "M"}${pt.x} ${pt.y}`).join(" ");

  /// Card `c` of the plan view's layout, moved `oy` down: where it is, what it says and the
  /// cards its keys go to (by their names).
  const placed = (c, oy) => ({
    name: c.id, kind: c.kind, x: c.x, y: c.y + oy, w: c.w, h: c.h, row: c.row, slot: c.slot, layer: c.layer, stack: c.stack,
    status: c.status, lines: c.lines, keys: c.keys,
  });

  /// The Plans view of `graph` (plansGraph.of's) for a view `width` CSS pixels wide, worked out
  /// with no DOM: the peers' row, then the plans, each section under its heading and laid out
  /// by the plan view's layout with what no link joins side by side. Every arrow goes through
  /// the gaps between the cards, as the layout's own do: out of its plan's card's right side,
  /// along the gap beside it and under its row (down the drawing's left margin past rows
  /// between), into the gap beside the card it goes to, and into that card's left side at its
  /// label, the line that says what that plan waits for. With `actions`, a plan's card has room
  /// for the buttons it offers, wrapping like words: its own under its lines (actionsOf), and
  /// each step's that waits for room under that step's line (#1839). It gives
  /// - `width`, `height` (the canvas, at 100%: `scale` is always 1), `heads` (the sections'
  ///   headings) and `empty` (what it says with no plan), lines as the layout's are;
  /// - `peers`, then `cards` (the plans and the waits no plan will meet, chain by chain), in
  ///   tab order, each { key, type, name, kind, x, y, w, h, row, slot, layer, stack, status,
  ///   lines, label (its accessible name), ended, flagged, strip (a plan's segments: { step,
  ///   task, status, x, y, w, h } from its corner), link (its issue's { href, label }), waits
  ///   (the lines its arrows end at: { role, wait, state, label }), acts (its buttons: { action,
  ///   slot (its place on the card, `<slot>:<step>` for a step's), step (none for the plan's
  ///   own), x, y, w, h } from its corner), keys (the card each arrow key goes to, by key), node
  ///   or peer };
  /// - `arrows`, as the graph's (by the card they go to, in its wait order): { from, to, wait,
  ///   label, state, flagged, port (the role of the line it ends at), points, d };
  /// - `first` and `last`: the cards Home and End go to.
  function layout(graph, { width = WIDTH, actions = false } = {}) {
    if (!(Number.isFinite(width) && width > 0)) {
      throw new TypeError(`plansView.layout needs the view's width in CSS pixels, not ${width}`);
    }
    const { SIZE, FONTS } = planLayout;
    const measure = planGraph.measure;
    const nodes = graph?.nodes ?? [];
    const peers = graph?.peers ?? [];
    const names = new Map(nodes.map((n) => [n.key, nameOf(n)]));
    const keyOf = new Map(nodes.map((n) => [names.get(n.key), n.key]));
    const heads = [];
    const empty = [];
    let top = 0;
    let canvasW = width;

    let peerCards = [];
    if (peers.length) {
      heads.push(textAt("Peers", "head", FONTS.part, SIZE.pad, top + 8));
      const laid = planLayout.layout(peers.map(peerStep), { width, measure, sideBySide: true });
      peerCards = laid.cards.map((c) => {
        const p = peers[c.index];
        return {
          ...placed(c, top + HEAD), key: `peer:${p.name}`, type: "peer", peer: p, label: describePeer(p),
          ended: false, flagged: false, strip: [], link: null, waits: [], acts: [],
        };
      });
      peerCards.forEach((c, i) => {
        c.keys = { ArrowRight: peerCards[i + 1]?.key ?? null, ArrowLeft: peerCards[i - 1]?.key ?? null, ArrowDown: null, ArrowUp: null };
      });
      top += HEAD + laid.height;
      canvasW = Math.max(canvasW, laid.width);
    }

    heads.push(textAt("Plans", "head", FONTS.part, SIZE.pad, top + 8));
    let cards = [];
    let arrows = [];
    if (nodes.length) {
      const oy = top + HEAD;
      // A card's buttons wrap in its width, which the layout gives: laid out with a row of each
      // group of them, then again should some need more (the cards' width stays the same).
      const groups = nodes.map((n) => (actions && n.type === "plan" ? actGroups(n) : []));
      let actRows = groups.map((list) => list.map((g) => (g.actions.length ? 1 : 0)));
      const rooms = (i) => Object.fromEntries(groups[i].map((g, k) => [g.role, actsRoom(actRows[i][k])]));
      const steps = () => nodes.map((n, i) => (n.type === "plan" ? planStep(n, names, rooms(i)) : holdStep(n, names)));
      const lay = () => planLayout.layout(steps(), { width, measure, sideBySide: true });
      let laid = lay();
      const flowed = groups.map((list) => list.map((g) => flowActs(g.actions, laid.cardWidth - SIZE.cardX - SIZE.cardRight, measure)));
      if (flowed.some((list, i) => list.some((f, k) => f.rows !== actRows[i][k]))) {
        actRows = flowed.map((list) => list.map((f) => f.rows));
        laid = lay();
      }
      cards = laid.cards.map((c) => {
        const n = nodes[c.index];
        const card = { ...placed(c, oy), key: n.key, type: n.type, node: n };
        if (n.type !== "plan") {
          return Object.assign(card, { label: describeHold(n), ended: false, flagged: true, strip: [], link: null, waits: [], acts: [] });
        }
        const strip = c.lines.find((l) => l.role === "strip");
        // Each group's buttons in the room its line gives them; a step's in places of their own.
        const acts = groups[c.index].flatMap((g, k) => {
          const room = c.lines.find((l) => l.role === g.role);
          return room ? flowed[c.index][k].acts.map((a) => ({
            ...a, slot: g.step == null ? a.slot : `${a.slot}:${g.step}`, step: g.step,
            x: round(room.x + a.x), y: round(room.top + ACT.top + a.y),
          })) : [];
        });
        return Object.assign(card, {
          label: describePlan(n, names),
          ended: !n.live,
          flagged: false,
          strip: strip ? stripOf(n, strip) : [],
          link: n.issue?.url ? { href: n.issue.url, label: planText.isWorkItem(n.issue)
            ? `Plan ${n.id}'s work item, ${n.issue.number}` : `Plan ${n.id}'s issue, #${n.issue.number}` } : null,
          waits: waitsShown(n).map((w, i) => ({ role: `wait-${i}`, wait: w.wait, state: w.state, label: w.label })),
          acts,
        });
      });

      // The rows' extents, and the gaps beside each place in a row, as the layout's arrows use:
      // an arrow on to the next place in its row runs down the middle of the gap between them;
      // others leave by a lane left of the middle and come in by one right of it, so that they
      // cross the ones that go on to the next place rather than run along them.
      const rows = [];
      for (const c of cards) {
        const r = (rows[c.row] ??= { top: c.y, bottom: c.y + c.h });
        r.top = Math.min(r.top, c.y);
        r.bottom = Math.max(r.bottom, c.y + c.h);
      }
      const gutter = SIZE.pad / 2;
      const slotX = (slot) => SIZE.pad + slot * (laid.cardWidth + SIZE.gapX);
      const middle = (slot) => slotX(slot) + laid.cardWidth + SIZE.gapX / 2;
      const rightOf = (slot) => (middle(slot) <= laid.width - gutter ? middle(slot) - LANE : laid.width - gutter);
      const leftOf = (slot) => (slot === 0 ? gutter : slotX(slot) - SIZE.gapX / 2 + LANE);
      const below = (row) => rows[row].bottom + SIZE.gapRow / 2;
      const above = (row) => rows[row].top - SIZE.gapRow / 2;
      const byKey = new Map(cards.map((c) => [c.key, c]));
      arrows = (graph.arrows ?? []).flatMap((a) => {
        const [s, t] = [byKey.get(a.from), byKey.get(a.to)];
        if (!s || !t) return [];
        const port = t.waits.find((w) => w.wait === a.wait) ?? null;
        const line = port ? t.lines.find((l) => l.role === port.role) : null;
        const py = round(t.y + (line ? line.top + line.lineHeight / 2 : t.h / 2));
        const sy = round(s.y + s.h / 2);
        const next = t.row === s.row && t.slot === s.slot + 1;
        const [out, into] = next ? [middle(s.slot), middle(s.slot)] : [rightOf(s.slot), leftOf(t.slot)];
        const under = below(s.row);
        const points = [[s.x + s.w, sy], [out, sy], [out, under]];
        // In its row or the next, along the gap under its row; past rows between them (or back
        // up, in a ring of waits), down (or up) the drawing's left margin. simplify drops the way
        // under the row of one that goes on to the next place.
        if (t.row === s.row || t.row === s.row + 1) points.push([into, under]);
        else points.push([gutter, under], [gutter, above(t.row)], [into, above(t.row)]);
        points.push([into, py], [t.x, py]);
        const pts = simplify(points);
        return [{
          from: a.from, to: a.to, wait: a.wait, label: a.label, state: a.state, flagged: a.flagged, port: port?.role ?? null,
          points: pts, d: pathOf(pts),
        }];
      });

      // Right goes to the first plan that waits for a card, Left to the first it waits for, and
      // Up and Down in its layer's stack.
      const outs = new Map();
      const ins = new Map();
      const add = (map, key, to) => {
        const list = map.get(key) ?? map.set(key, []).get(key);
        if (!list.includes(to)) list.push(to);
      };
      for (const a of arrows) {
        add(outs, a.from, a.to);
        add(ins, a.to, a.from);
      }
      for (const c of cards) {
        c.keys = {
          ArrowRight: outs.get(c.key)?.[0] ?? null,
          ArrowLeft: ins.get(c.key)?.[0] ?? null,
          ArrowDown: keyOf.get(c.keys.ArrowDown) ?? null,
          ArrowUp: keyOf.get(c.keys.ArrowUp) ?? null,
        };
      }
      top = oy + laid.height;
      canvasW = Math.max(canvasW, laid.width);
    } else {
      const lines = planLayout.wrap(EMPTY, Math.max(width - 2 * SIZE.pad, SIZE.minW), FONTS.line, measure);
      lines.forEach((text, i) => empty.push(textAt(text, "empty", FONTS.line, SIZE.pad, top + HEAD + SIZE.pad + i * FONTS.line.lineHeight)));
      top += HEAD + 2 * SIZE.pad + lines.length * FONTS.line.lineHeight;
      canvasW = Math.max(canvasW, 2 * SIZE.pad + SIZE.minW);
    }
    const all = [...peerCards, ...cards];
    return {
      width: canvasW, height: top, scale: 1, heads, empty, peers: peerCards, cards, arrows,
      first: all[0]?.key ?? null, last: all.at(-1)?.key ?? null,
    };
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

  /// Line `l` (a card's, a heading's) as SVG text of class `cls`: its font's size and weight are
  /// attributes, so the page draws it as the layout measured it.
  function textOf(l, cls) {
    const t = svg("text", {
      class: l.mono ? `${cls} pg-mono` : cls, x: l.x, y: l.y, "font-size": l.size, "font-weight": l.weight, "data-role": l.role,
    });
    t.textContent = l.text;
    return t;
  }

  /// The icon of `status` at `x`, `y` (its 12 × 12 box's corner).
  const statusIcon = (status, x, y) => svg("g", {
    class: "pg-icon", "data-status": status, "aria-hidden": "true", transform: `translate(${x} ${y})`,
  }, svg("path", { d: hasOwn(ICONS, status) ? ICONS[status] : ICONS.other }));

  /// The class of each kind of line on a card: a wait's lines (its arrows' label: "wait-0",
  /// "wait-1", …) are in the text's color, as a step's status line is.
  const CARD_TEXT = {
    name: "pg-name",
    title: "pg-line pg-title",
    status: "pg-line pg-status-line",
    held: "pg-line pv-held",
    priority: "pg-line pv-priority",
  };
  const classOf = (role) => (role.startsWith("wait-") ? "pg-line pv-wait" : hasOwn(CARD_TEXT, role) ? CARD_TEXT[role] : "pg-line");

  /// The arrowhead of `kind`: a wait's, a met wait's or one from a wait no plan will meet.
  const marker = (st, kind) => svg("marker", {
    id: `${st.id}-${kind}`, viewBox: "0 0 10 10", refX: 9, refY: 5, markerWidth: 9, markerHeight: 9,
    markerUnits: "userSpaceOnUse", orient: "auto-start-reverse",
  }, svg("path", { d: "M0 0L10 5L0 10z", class: `pg-arrowhead pv-arrowhead-${kind}` }));
  const edgeKind = (a) => (a.flagged ? "held" : a.state === "met" ? "met" : "wait");

  const setFlag = (node, name, value) => (value == null ? node.removeAttribute(name) : node.setAttribute(name, value));
  const cardEl = (st, key) => [...(st.nodesG?.querySelectorAll(".pv-node") ?? [])].find((g) => g.getAttribute("data-key") === key) ?? null;
  const linkEl = (st, of) => [...(st.nodesG?.querySelectorAll("a") ?? [])].find((a) => a.getAttribute("data-link-of") === of) ?? null;
  /// Card `key`'s button in place `slot`, if it has one there.
  const actEl = (st, key, slot) => [...(st.nodesG?.querySelectorAll(".pv-act") ?? [])]
    .find((b) => b.getAttribute("data-act-of") === key && b.getAttribute("data-slot") === slot) ?? null;

  /// What the keys do, said under the drawing: with a plan's card opening its plan view and its
  /// buttons when the page gives them (`opts`).
  function helpText(opts) {
    const acting = typeof opts.onOpen === "function" || typeof opts.onAction === "function";
    return [
      acting
        ? "Tab moves through the peers, then the plans chain by chain, each with its issue and its buttons; Enter on a plan opens its plan view;"
        : "Tab moves through the peers, then the plans chain by chain, and each plan's issue;",
      typeof opts.onAction === "function"
        ? "on a plan waiting to start, Alt+Up and Alt+Down move it among the plans waiting at its priority and Alt+Shift+Up to the top, and on the buttons of a step that waits for room they move that step;"
        : null,
      "the arrow keys follow the arrows (Right to a plan that waits for this one, Left to what it waits for; Up and Down move in a stack of plans); + and − zoom, and 0 goes back to 100%.",
    ].filter(Boolean).join(" ");
  }

  /// Builds the view's frame in `box` once: its zoom, the canvas its drawing scrolls in, the
  /// keys' help and the legend.
  function frame(box) {
    const id = `pv-${++seq}`;
    const st = {
      id, box, zoom: 1, width: null, size: null, laid: null, graph: null, opts: {}, hover: null, focus: null, nodesG: null,
      observer: null,
    };
    st.zoomIn = html("button", { type: "button", class: "btn small", "aria-label": "Zoom in", title: "Zoom in (+)", text: "+" });
    st.zoomOut = html("button", { type: "button", class: "btn small", "aria-label": "Zoom out", title: "Zoom out (−), down to 100%", text: "−" });
    st.zoomReset = html("button", { type: "button", class: "btn small", title: "Back to 100% (0)", text: "Reset zoom" });
    st.level = html("span", { class: "muted small pg-zoom-level", text: "100%" });
    st.zoomBar = html("span", { class: "pg-zoom" }, st.zoomIn, st.zoomOut, st.zoomReset, st.level);
    st.help = html("p", { class: "muted small pg-help", id: `${id}-help`, text: helpText({}) });
    st.svg = svg("svg", { class: "pg-svg pv-svg", role: "group", "aria-describedby": `${id}-help` });
    st.canvas = html("div", { class: "pg-canvas pv-canvas" }, html("div", { class: "pg-stage" }, st.svg));
    st.legend = html("ul", { class: "pg-legend", "aria-label": "Legend" });
    st.root = html("div", { class: "pg pv" }, html("div", { class: "pg-tools" }, st.zoomBar), st.canvas, st.help, st.legend);
    box.replaceChildren(st.root);
    st.zoomIn.addEventListener("click", () => zoomBy(st, 1));
    st.zoomOut.addEventListener("click", () => zoomBy(st, -1));
    st.zoomReset.addEventListener("click", () => setZoom(st, ZOOMS[0]));
    st.svg.addEventListener("keydown", (e) => onKey(st, e));
    st.svg.addEventListener("click", (e) => onClick(st, e));
    st.svg.addEventListener("pointerleave", () => hover(st, null, st.hover));
    // Laid out again for its view's width as that changes, in the next frame.
    if (typeof ResizeObserver === "function") {
      st.observer = new ResizeObserver(() => {
        if (!st.root.isConnected) st.observer.disconnect();
        else requestAnimationFrame(() => relayout(st));
      });
      st.observer.observe(st.canvas);
    }
    return st;
  }

  /// The width the view has to fill: its canvas's (its box's while that can't be measured), or 0
  /// while it isn't shown.
  const viewWidth = (st) => Math.floor(st.canvas.clientWidth || st.box.clientWidth || 0);

  /// Lays the view out again if its width changed (it was shown, or resized).
  function relayout(st) {
    const width = viewWidth(st);
    if (st.laid && width && width !== st.width) draw(st);
  }

  /// The drawing's size: its layout's at 100%, larger zoomed in.
  function sizeSvg(st) {
    const [w, h] = [st.size.w, st.size.h].map((v) => Math.round(v * st.zoom));
    st.svg.setAttribute("width", w);
    st.svg.setAttribute("height", h);
    // Through the CSSOM (the page's CSP forbids style attributes): the page's bare svg rule
    // sizes its icons, and the drawing's own size wins over it.
    st.svg.style.width = `${w}px`;
    st.svg.style.height = `${h}px`;
    st.level.textContent = `${Math.round(st.zoom * 100)}%`;
    st.zoomIn.setAttribute("aria-disabled", String(st.zoom >= ZOOMS.at(-1)));
    st.zoomOut.setAttribute("aria-disabled", String(st.zoom <= ZOOMS[0]));
    st.zoomReset.setAttribute("aria-disabled", String(st.zoom <= ZOOMS[0]));
  }

  /// Zooms to `zoom` (one of ZOOMS), the focused card kept in view.
  function setZoom(st, zoom) {
    if (!st.size) return;
    st.zoom = zoom;
    sizeSvg(st);
    const active = document.activeElement;
    if (active && st.svg.contains(active)) active.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

  /// One zoom level in (`by` 1) or out (-1): never under 100%.
  const zoomBy = (st, by) => setZoom(st, ZOOMS[Math.min(ZOOMS.length - 1, Math.max(0, ZOOMS.indexOf(st.zoom) + by))]);

  /// The drawing's accessible name: what it shows, counted.
  function viewLabel(st) {
    const laid = st.laid;
    const plans = laid.cards.filter((c) => c.type === "plan").length;
    const holds = laid.cards.length - plans;
    const said = [
      plans ? plural(plans, "plan") : "no plans",
      holds ? `${plural(holds, "wait")} no plan will meet` : null,
      laid.peers.length ? plural(laid.peers.length, "peer") : null,
    ].filter(Boolean).join(", ");
    return `${st.opts.label ?? "Plans"}: ${said}`;
  }

  /// Lays the view out for its width and draws it: the sections' headings, the arrows under the
  /// cards, the peers' cards and the plans' with their issues and buttons. The focused card,
  /// link or button keeps the focus (a button gone, its card takes it): an update never moves
  /// it, nor the view. A drawing that only says other words or numbers (a peer's free slots or
  /// queue moved on, a plan's status) changes them in place (#2332): what it shows stays where
  /// it was, with the focus and the pointer on it (planGraph.patch).
  function draw(st) {
    const active = document.activeElement;
    const kept = active && active !== st.svg && st.svg.contains(active) ? {
      key: active.getAttribute?.("data-key") ?? active.getAttribute?.("data-act-of") ?? null,
      link: active.getAttribute?.("data-link-of") ?? null,
      slot: active.getAttribute?.("data-slot") ?? null,
    } : null;
    if (!kept?.key) st.focus = null;
    st.width = viewWidth(st) || st.width || WIDTH;
    const laid = layout(st.graph, { width: st.width, actions: typeof st.opts.onAction === "function" });
    st.laid = laid;
    st.size = { w: laid.width, h: laid.height };
    st.svg.setAttribute("viewBox", `0 0 ${laid.width} ${laid.height}`);
    sizeSvg(st);
    st.svg.setAttribute("aria-label", viewLabel(st));
    const nodesG = svg("g", { class: "pg-nodes pv-nodes" });
    for (const c of [...laid.peers, ...laid.cards]) nodesG.append(...drawCard(st, c));
    planGraph.patch(st.svg, [
      svg("defs", {}, marker(st, "wait"), marker(st, "met"), marker(st, "held")),
      svg("g", { class: "pv-heads", "aria-hidden": "true" }, ...laid.heads.map((l) => textOf(l, "pv-head"))),
      svg("g", { class: "pg-edges pv-edges", "aria-hidden": "true" }, ...laid.arrows.map((a) => svg("path", {
        class: "pg-edge pv-edge", d: a.d, "marker-end": `url(#${st.id}-${edgeKind(a)})`,
        "data-from": a.from, "data-to": a.to, "data-wait": a.wait, "data-state": a.state, "data-flagged": a.flagged ? "true" : null,
      }))),
      nodesG,
      ...laid.empty.map((l) => textOf(l, "pg-line pv-empty"))]);
    st.nodesG = st.svg.querySelector(".pv-nodes");
    if (kept) {
      const again = (kept.link != null && linkEl(st, kept.link))
        || (kept.key != null && ((kept.slot != null && actEl(st, kept.key, kept.slot)) || cardEl(st, kept.key)));
      // Back where it was, without scrolling.
      if (again) again.focus({ preventScroll: true });
    }
    trace(st);
    drawLegend(st);
  }

  /// The SVG of card `c` (a peer's, a plan's or a wait's): a focusable group, named for screen
  /// readers, with its box, its status stripe, icon and words, its lines (a plan's priority on a
  /// badge when it is urgent or high) and a plan's progress strip; then a plan's issue, a link
  /// of its own, and its buttons, each a button of its own. A plan's card is a button that opens
  /// its plan view when the page gives one (opts.onOpen), as a step's card in the plan view shows
  /// its task, and says its shortcuts when it moves within its priority; any other card is an
  /// image. Hovering or focusing it, or one of its buttons, traces it.
  function drawCard(st, c) {
    const status = c.lines.find((l) => l.role === "status");
    const linked = (l) => c.link != null && l.role === "issue";
    const states = new Map(c.waits.map((w) => [w.role, w.state]));
    const opens = c.type === "plan" && typeof st.opts.onOpen === "function";
    const priority = c.type === "plan" ? c.node.priority : null;
    const badge = BADGED.has(priority) ? c.lines.find((l) => l.role === "priority") : null;
    const moves = c.acts.filter((a) => a.step == null && MOVES.includes(a.action)).map((a) => ACTIONS[a.action].keys);
    // A peer you show by another name has its real name as its tooltip and description (#1890).
    const real = c.type === "peer" && c.peer?.shownAs ? `Real name: ${c.peer.name}` : null;
    const tip = real ? svg("title") : null;
    if (tip) tip.textContent = real;
    const g = svg("g", {
      class: "pg-node pv-node", tabindex: "0", role: opens ? "button" : "img", "aria-label": opens ? `${c.label}. ${OPEN}` : c.label,
      "aria-description": real,
      "aria-keyshortcuts": moves.length ? moves.join(" ") : null,
      "data-key": c.key, "data-kind": c.kind, "data-status": c.status,
      "data-ended": c.ended ? "true" : null, "data-flagged": c.flagged ? "true" : null,
      // A peer whose machine is at its task budget (#2332): its stripe in the warning color,
      // beside its words that say it is full.
      "data-full": c.type === "peer" && c.peer?.full ? "true" : null,
      transform: `translate(${c.x} ${c.y})`,
    },
    tip,
    svg("rect", { class: "pg-box", width: c.w, height: c.h, rx: 8 }),
    svg("rect", { class: "pg-bar", x: 4, y: 8, width: 6, height: Math.max(0, c.h - 16), rx: 3 }),
    status ? statusIcon(c.status, status.x - planLayout.SIZE.statusIcon, status.top + (status.lineHeight - 12) / 2) : null,
    // Its words on a pill of its priority's color, as the page's badges are.
    badge ? svg("rect", {
      class: "pv-badge", "data-priority": priority, x: badge.x - 4, y: badge.top,
      width: round(planGraph.measure(badge.text, badge) + 8), height: badge.lineHeight, rx: badge.lineHeight / 2,
    }) : null,
    ...c.lines.filter((l) => !l.space && !linked(l)).map((l) => {
      const t = textOf(l, classOf(l.role));
      if (states.has(l.role)) t.setAttribute("data-state", states.get(l.role));
      if (l.role === "priority") t.setAttribute("data-priority", priority);
      return t;
    }),
    c.strip.length ? svg("g", { class: "pv-strip", "aria-hidden": "true" }, ...c.strip.map((s) => svg("rect", {
      class: "pv-seg", "data-status": s.status, "data-step": s.step, x: s.x, y: s.y, width: s.w, height: s.h, rx: 2,
    }))) : null);
    g.addEventListener("pointerenter", () => hover(st, c.key));
    g.addEventListener("pointerleave", () => hover(st, null, c.key));
    g.addEventListener("focus", () => focusOn(st, c.key));
    g.addEventListener("blur", () => focusOn(st, null, c.key));
    const lines = c.lines.filter(linked);
    const link = lines.length ? svg("a", {
      class: "pg-link", href: c.link.href, target: "_blank", rel: "noopener", "aria-label": `${c.link.label} (opens a new tab)`,
      "data-link": "issue", "data-link-of": c.key, transform: `translate(${c.x} ${c.y})`,
    }, ...lines.map((l) => textOf(l, "pg-line"))) : null;
    const acts = c.acts.length ? svg("g", { class: "pv-acts", "data-acts-of": c.key, transform: `translate(${c.x} ${c.y})` },
      ...c.acts.map((a) => drawAct(st, c, a))) : null;
    acts?.addEventListener("pointerenter", () => hover(st, c.key));
    acts?.addEventListener("pointerleave", () => hover(st, null, c.key));
    return [g, link, acts].filter(Boolean);
  }

  /// Button `a` of plan card `c` (or of its step `a.step`): its words (what it does, or, while its
  /// request runs, that it runs: then it does nothing, aria-disabled), named with the plan (and
  /// step), what it does as its tooltip, as its card in Tasks has them, and its shortcut. Priority
  /// says it opens a menu, and that it is closed until the page opens it. While another move of
  /// the same plan or step runs, a move button keeps its words and does nothing.
  function drawAct(st, c, a) {
    const def = ACTIONS[a.action];
    const step = a.step ?? null;
    const going = st.opts.busy?.(c.node, a.action, step) || null;
    // The page says which request runs (Pausing… while the plan already shows as paused).
    const says = typeof going !== "string" ? null : SAYS[def.slot].includes(going) ? going : def.busy;
    const words = says ?? def.label;
    const busyName = def.busyName?.(c.node, step) ?? `${words.replace(/…$/, "")} ${step == null ? "" : `step ${step} of `}plan ${c.node.id}…`;
    const tip = svg("title");
    tip.textContent = def.title;
    const b = svg("g", {
      class: "pv-act", role: "button", tabindex: "0",
      "aria-label": says ? busyName : def.name(c.node, step),
      "aria-disabled": going ? "true" : null,
      "aria-haspopup": def.menu ? "menu" : null, "aria-expanded": def.menu ? "false" : null,
      "aria-keyshortcuts": def.keys ?? null,
      "data-act-of": c.key, "data-action": a.action, "data-slot": a.slot, "data-step": step,
      transform: `translate(${a.x} ${a.y})`,
    }, tip,
    svg("rect", { class: "pv-act-box", width: a.w, height: a.h, rx: 6 }),
    // Its words in the middle of its height: the font's line is as tall as the button.
    textOf(textAt(words, "act", ACT.font, ACT.padX, 0), "pv-act-text"));
    b.addEventListener("focus", () => focusOn(st, c.key));
    b.addEventListener("blur", () => focusOn(st, null, c.key));
    return b;
  }

  /// Lights up the card hovered, or else focused: it, its arrows and the cards at their other
  /// ends, and the peers a plan's running steps are on (or the plans a peer runs steps of),
  /// dimming the rest.
  function trace(st) {
    const laid = st.laid;
    if (!laid || !st.nodesG) return;
    const at = st.hover ?? st.focus;
    const card = at == null ? null : [...laid.peers, ...laid.cards].find((c) => c.key === at) ?? null;
    const near = new Set();
    if (card) {
      for (const a of laid.arrows) {
        if (a.from === card.key) near.add(a.to);
        if (a.to === card.key) near.add(a.from);
      }
      if (card.type === "peer") for (const s of card.peer.steps) near.add(`plan:${s.plan}`);
      if (card.type === "plan") for (const p of laid.peers) if (p.peer.steps.some((s) => s.plan === card.node.id)) near.add(p.key);
    }
    setFlag(st.svg, "data-tracing", card ? "true" : null);
    for (const g of st.nodesG.querySelectorAll(".pv-node, .pv-acts")) {
      const key = g.getAttribute("data-key") ?? g.getAttribute("data-acts-of");
      setFlag(g, "data-lit", card && key === card.key ? "self" : near.has(key) ? "near" : null);
    }
    for (const p of st.svg.querySelectorAll(".pv-edges .pg-edge")) {
      const touches = card && (p.getAttribute("data-from") === card.key || p.getAttribute("data-to") === card.key);
      setFlag(p, "data-lit", touches ? "true" : null);
    }
  }

  /// The card the pointer is over (`key`), or none as it leaves card `from`: traced.
  function hover(st, key, from = null) {
    if (key == null && st.hover !== from) return;
    st.hover = key;
    trace(st);
  }

  /// The card with the focus (`key`), or none as card `from` loses it: traced.
  function focusOn(st, key, from = null) {
    if (key == null && st.focus !== from) return;
    st.focus = key;
    trace(st);
  }

  /// The way Alt+Up, Alt+Down or Alt+Shift+Up moves a plan or a step within its priority (#1839):
  /// "up", "down" or "top"; null for any other key.
  function moveKey(e) {
    if (!e.altKey || e.ctrlKey || e.metaKey) return null;
    if (e.key === "ArrowUp") return e.shiftKey ? "top" : "up";
    return e.key === "ArrowDown" && !e.shiftKey ? "down" : null;
  }

  /// The keys: + and − zoom and 0 goes back to 100%; on a card, Enter or Space opens a plan's
  /// plan view, the arrow keys follow its arrows (Right to the first plan that waits for it,
  /// Left to the first it waits for) and move in its layer's stack (Up, Down) or along the
  /// peers' row, and Home and End go to the first and last cards; on a plan's button, Enter or
  /// Space presses it. Alt+Up, Alt+Down and Alt+Shift+Up move a plan waiting to start (on its card
  /// or its buttons), or a step that waits for room (on its buttons), as its buttons do (#1839).
  function onKey(st, e) {
    if (e.key === "+" || e.key === "=") zoomBy(st, 1);
    else if (e.key === "-" || e.key === "_" || e.key === "−") zoomBy(st, -1);
    else if (e.key === "0") setZoom(st, ZOOMS[0]);
    else {
      const button = e.target.closest?.(".pv-act");
      const move = moveKey(e);
      if (move) {
        // Taken, whether or not it moves anything, so it never moves the focus as an arrow does.
        e.preventDefault();
        const key = button?.getAttribute("data-act-of") ?? e.target.closest?.(".pv-node")?.getAttribute("data-key");
        if (key != null) act(st, key, move, button?.getAttribute("data-step") ?? null);
        return;
      }
      if (button) {
        if (e.key !== "Enter" && e.key !== " ") return;
        e.preventDefault();
        press(st, button);
        return;
      }
      const key = e.target.closest?.(".pv-node")?.getAttribute("data-key");
      const card = key == null ? null : [...st.laid.peers, ...st.laid.cards].find((c) => c.key === key);
      if (!card) return;
      if (e.key === "Enter" || e.key === " ") {
        if (open(st, card)) e.preventDefault();
        return;
      }
      const to = e.key === "Home" ? st.laid.first : e.key === "End" ? st.laid.last
        : hasOwn(card.keys, e.key) ? card.keys[e.key] : undefined;
      if (to === undefined) return;
      e.preventDefault();
      if (to != null) cardEl(st, to)?.focus();
      return;
    }
    e.preventDefault();
  }

  /// A click on a plan's card opens its plan view; on one of its buttons, presses it.
  function onClick(st, e) {
    const button = e.target.closest?.(".pv-act");
    if (button) {
      press(st, button);
      return;
    }
    const key = e.target.closest?.(".pv-node")?.getAttribute("data-key");
    const card = key == null ? null : st.laid?.cards.find((c) => c.key === key);
    if (card) open(st, card);
  }

  /// Opens the plan view of `card` (a plan's) with the page's opts.onOpen(node, its card's
  /// element); whether it did (a wait's or a peer's card opens nothing).
  function open(st, card) {
    if (card.type !== "plan" || typeof st.opts.onOpen !== "function") return false;
    st.opts.onOpen(card.node, cardEl(st, card.key));
    return true;
  }

  /// Presses `button`, one of a plan card's buttons (see act).
  const press = (st, button) => act(st, button.getAttribute("data-act-of"), button.getAttribute("data-action"),
    button.getAttribute("data-step"), button);

  /// Presses button `action` of plan card `key` (of its step `step`, if any) with the page's
  /// opts.onAction(node, action, { step, element }), `element` the button pressed (Priority's
  /// menu opens under it): nothing while its request runs, or once its card no longer offers it.
  function act(st, key, action, step = null, element = null) {
    const card = st.laid?.cards.find((c) => c.key === key);
    if (!card?.acts.some((a) => a.action === action && (a.step ?? null) === step) || typeof st.opts.onAction !== "function") return;
    if (st.opts.busy?.(card.node, action, step)) return;
    st.opts.onAction(card.node, action, { step, element });
  }

  /// What the arrows, statuses and marks mean, and what each card says: changed in place, as the
  /// drawing is, when only its words do.
  function drawLegend(st) {
    const laid = st.laid;
    const plans = laid.cards.filter((c) => c.type === "plan");
    const flagged = laid.cards.some((c) => c.flagged);
    const edge = (attrs) => svg("svg", { viewBox: "0 0 28 10", "aria-hidden": "true" },
      svg("line", { x1: 1, y1: 5, x2: 27, y2: 5, class: "pg-edge pv-edge", ...attrs }));
    const icon = (status) => svg("svg", { class: "pg-icon", "data-status": status, viewBox: "0 0 12 12", "aria-hidden": "true" },
      svg("path", { d: ICONS[status] }));
    planGraph.patch(st.legend, [
      laid.arrows.length
        ? html("li", {}, edge({}), "Arrow: from a plan to a plan that waits for it, ending at the line that says what it waits for")
        : null,
      laid.arrows.some((a) => a.state === "met" && !a.flagged) ? html("li", {}, edge({ "data-state": "met" }), "Dotted arrow: a wait that was met") : null,
      flagged ? html("li", {}, edge({ "data-flagged": "true" }), "Dashed arrow: from a wait no plan will meet") : null,
      ...Object.keys(LEGEND).filter((s) => plans.some((c) => c.status === s)).map((s) => html("li", {}, icon(s), LEGEND[s])),
      flagged ? html("li", {}, icon("held"), "Flag: a wait no plan will meet, holding its chain") : null,
      plans.some((c) => c.ended)
        ? html("li", {}, html("span", { class: "pv-swatch", "aria-hidden": "true" }), "Dimmed: a plan that ended in the last day")
        : null,
      plans.some((c) => BADGED.has(c.node.priority) && !c.ended)
        ? html("li", {}, html("span", { class: "pv-badge-swatch", "aria-hidden": "true" }), "Badge: an urgent or high priority plan, whose work that waits for room starts first")
        : null,
      plans.length ? html("li", { text: "Each plan: its status, its priority while it hasn't ended, what it waits for, a strip with a segment per step in its status's color and the steps counted by status, its running steps with their peers, its steps that wait for room with their place in line, and its issue" }) : null,
      plans.length && typeof st.opts.onOpen === "function"
        ? html("li", { text: "A plan's card opens its plan view; its buttons do what they do on its card in Tasks: Pause plan or Resume plan, Start now, which asks first, and Priority, a menu. Move up, Move down and Move to top move a plan waiting to start, or a step that waits for room, within its priority" })
        : null,
      laid.peers.length ? html("li", { text: "Each peer: the plan steps it runs now, its free slots and your steps in its queue, next first" }) : null,
      laid.peers.some((c) => c.peer.offline)
        ? html("li", {}, icon("offline"), "Offline: a peer on standby, or a member of your squads that isn't connected; it takes no work")
        : null,
      laid.peers.some((c) => c.peer.full)
        ? html("li", {}, html("span", { class: "pv-full-swatch", "aria-hidden": "true" }), "Full: a peer whose machine runs as many tasks as its task budget allows, so no more start there for now")
        : null,
    ].filter(Boolean));
  }

  /// Draws `graph` (plansGraph.of's) in `box`, or draws it again there as the plans move on:
  /// its zoom and the focused card, link or button stay. `opts`: label (the drawing's name,
  /// "Plans" by default); onOpen(node, card) (a plan's card is a button that opens its plan
  /// view, `card` its element, to focus again as that closes); onAction(node, action, { step,
  /// element }) (a plan's card offers its buttons, actionsOf's and its steps' moves, which call
  /// it: "pause", "resume", "start", "priority" (its menu opens under `element`), "up", "down" or
  /// "top", for `step` when it moves one of its steps); and busy(node, action, step) (truthy while
  /// the request of that button runs: the words the page shows for it, such as "Pausing…"; true
  /// while another move of the same plan or step runs, its words unchanged).
  function show(box, graph, opts = {}) {
    let st = shown.get(box);
    if (!st || !box.contains(st.root)) {
      st = frame(box);
      shown.set(box, st);
    }
    st.opts = opts;
    st.graph = graph ?? null;
    st.help.textContent = helpText(opts);
    draw(st);
    return st.laid;
  }

  /// Lays the view in `box` out again for its width, at 100% (after the dialog it is in opens).
  function fit(box) {
    const st = shown.get(box);
    if (!st?.laid) return;
    st.zoom = ZOOMS[0];
    draw(st);
  }

  /// Focuses the first card of the view in `box`; whether there was one.
  function focusFirst(box) {
    const first = shown.get(box)?.nodesG?.querySelector(".pv-node") ?? null;
    first?.focus();
    return Boolean(first);
  }

  /// The element of card `key` in the view in `box`: its button in place `slot` ("pause",
  /// "start", "priority", or a step's, "up:fix") when it has one there, else the card; null
  /// without that card. Where the focus goes back to, once the view was drawn again since it
  /// left.
  function elementOf(box, key, slot = null) {
    const st = shown.get(box);
    if (!st?.nodesG) return null;
    return (slot != null && actEl(st, key, slot)) || cardEl(st, key);
  }

  return { ZOOMS, layout, show, fit, focusFirst, elementOf, startAsk };
})();
