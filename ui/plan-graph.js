// The plan graph (#1042, drawn anew for #1399): a plan's steps as SVG, from the plan view's
// layout (ui/plan-layout.js), at 100% and never shrunk: no text is under 12 px, nothing is
// cut, and a long plan scrolls. Each step is a card as tall as its lines: its status as an
// icon, a color stripe and words, its name, what it does (the first sentence of its task, on
// two lines at most: the whole task shows on hover or focus), and its kind and who runs it.
// A running plan's cards say more, from their steps' tasks (docs/plan-view-data.md): a running
// step where it runs, its attempt, how long and what it is doing now; a done one where it ran
// and how long it took; a failed one why; a waiting one what it waits for (the plan's wait:
// issues and whether each is open, the steps before it, a free slot, CI, a person or an
// approval); and each its checks, its model and effort (and whether they are defaults), and its
// issue and pull request with how that stands. A plan of several parts (each pull request
// step with the steps that lead to it) has a header per part, with its number and title, its
// progress and its pull request, that folds and opens it, and Expand all. Only the arrows no
// other path implies are drawn, solid where a step builds on another's work (apply) and dotted
// where it only runs after it; the implied ones are counted, shown while their step is hovered
// or focused, and all of them with Show every dependency. A fan-in, a step that joins the work
// of several steps (apply=a,b, #2309), has a solid arrow from each and names them on its card;
// each step it joins that runs in parallel with another of them says which. Hovering or
// focusing a card lights up the steps it waits for and those that wait for it. Tab goes
// through the steps in plan order, the arrow keys follow the arrows (onto wrapped rows too),
// Enter opens a step, and +, − and 0 zoom (never below 100%). A legend in short says what its
// arrows and statuses are, on one line under the toolbar while it fits; How to read this, a
// button of the toolbar, opens what the view shows, the legend in full, what each card says
// and the keys, which are the drawing's description too, so the drawing takes the room
// (#1539). A table lists the same steps and links (docs/plan-table.md), what each depends on
// in one column (each step whose work it applies marked so), each step's model and effort as
// they resolve where a step has one, in a box of its own that scrolls with its Step column
// kept in view, no step name broken inside.
// Over a running plan's graph, its summary strip (ui/plan-summary.js) has a
// segment per step, colored by its status, that goes to its step and opens its part, the
// steps counted by status, the running ones, the plan's wait: lines, and when it started or
// how long it took; and its Timeline (ui/plan-timeline.js), a view beside the graph and the
// table, has a row per step, grouped by part, with a bar from when it started to when it ended
// or now, its waits apart from its work, a line for now, and what the steps not started wait
// for. The plan editor's Graph tab draws it from the plan's text, a plan card's
// View graph from its steps as they run, a playbook's from its plan and a run's report from
// the run. Only the view that shows is drawn, and drawn again as the plan moves on or the clock
// does: in place when only its words, numbers or statuses changed (patch, which the Plans view
// draws with too, #2332). Plain JavaScript, no library; text goes in with textContent only.
"use strict";

const planGraph = (() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  const KINDS = {
    model: "Model step",
    squad: "Squad step",
    approval: "Approval",
    pr: "Pull request step",
    team: "Team step",
    availability: "Availability step",
    workiq: "Microsoft 365 step",
  };
  /// Each status's word, as the one set says it (ui/app/12-status.js; tests/status_set.test.cjs
  /// holds them to it).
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
  /// The zoom levels + and − go through: never below 100%, so no text is under 12 px.
  const ZOOMS = [1, 1.25, 1.5, 2, 3];
  /// The width a graph is laid out for while its view can't be measured (it isn't shown yet).
  const WIDTH = 760;
  /// A status's icon beside its word, in 12 × 12, the shape of its chip's glyph (ui/app/12-status.js):
  /// a check, a cross, a play mark, three dots, a pause mark, a skip mark, a struck circle, a
  /// turning arrow, a clock run a quarter, a broken line, an exclamation mark, a dashed circle,
  /// and a dot for any other.
  const ICONS = {
    done: "M2.5 6.5 L5 9 L9.5 3.5",
    failed: "M3 3 L9 9 M9 3 L3 9",
    running: "M3.5 2.5 L9.5 6 L3.5 9.5 Z",
    waiting: "M2.5 6 h0.01 M6 6 h0.01 M9.5 6 h0.01",
    paused: "M4.5 2.5 V9.5 M7.5 2.5 V9.5",
    skipped: "M2.5 3 L5.5 6 L2.5 9 M6.5 3 L9.5 6 L6.5 9",
    cancelled: "M6 1.5 A4.5 4.5 0 1 1 5.99 1.5 Z M2.8 9.2 L9.2 2.8",
    resumed: "M10 6 A4 4 0 1 1 8.8 3.2 M9.2 1 V3.6 H6.6",
    timed_out: "M6 1.5 A4.5 4.5 0 1 1 5.99 1.5 Z M6 1.5 V6 H10.5",
    lost_contact: "M7 1.5 L4 6 H8 L5 10.5",
    needs_you: "M6 2 V7.5 M6 9.5 V10",
    cancelling: "M6 1.5 A4.5 4.5 0 0 1 9.2 2.8 M10.5 6 A4.5 4.5 0 0 1 9.2 9.2 M6 10.5 A4.5 4.5 0 0 1 2.8 9.2 M1.5 6 A4.5 4.5 0 0 1 2.8 2.8",
    other: "M5 6 H7",
  };
  /// How CI stands on a pull request's head (a step's card.pull.ci), in words.
  const CI = { passing: "CI passing", failing: "CI failing", pending: "CI running", not_started: "CI not started" };
  /// Where a step's model or effort comes from when it isn't the step's own (its card's
  /// `from`).
  const FROM = { plan: "plan default", agent: "its agent's", peer: "peer default" };
  /// How each check of a step under way is going (its progress's activity.checks).
  const CHECKING = { running: "running", passed: "passed", failed: "failed", no_result: "no result" };
  /// The statuses of a step that hasn't ended: the steps after it wait for it.
  const GOING = new Set(["waiting", "running", "paused", "needs_you", "lost_contact", "cancelling"]);
  /// What a step under way only waits for (the kind of its card's last wait, or what its
  /// progress says), as its card says it: `t` is its task.
  const WAITS = {
    // Held back by its peer's machine, in the words of the peer's badge (#4247).
    slot: (t) => (typeof holdWaitText === "function" ? holdWaitText(t.progress) : null)
      ?? `Waiting for a free slot${onPeer(t)}`,
    folder: (t) => `Waiting for a free folder${onPeer(t)}`,
    ci: () => "Waiting for CI",
    github: () => "Waiting on GitHub",
    merge: () => "Waiting to merge",
    person: () => "Waiting for a person",
    signoff: () => "Waiting for a sign-off",
    approval: (t) => (approverOf(t) ? `Waiting for ${approverOf(t)}'s approval` : "Waiting for your approval"),
    retry: () => "Waiting to try again",
    peer: () => "Waiting for its peer to finish its work",
    peer_paused: () => "Waiting for its peer to resume",
    holder: () => "Waiting for the peer that holds its branch",
    upgrade: () => "Waiting for its peer to upgrade",
    other: () => "Waiting",
  };
  /// The most lines a card gives what its step does: the whole task shows on hover or focus.
  const TITLE_LINES = 2;
  /// How often a drawing whose cards say how long something has gone on is drawn again (ms).
  const TICK = 30_000;
  /// How long the pointer rests on a card before its whole task shows (ms).
  const TIP_DELAY = 400;
  /// Each graph on the page, by its container: what it shows, its view and how it is moved.
  const shown = new WeakMap();
  let seq = 0;

  const hasOwn = (table, key) => typeof key === "string" && Object.hasOwn(table, key);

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

  /// The first line of `text` with words in it, trimmed: a step's error in a line.
  const firstLine = (text) => String(text ?? "").split("\n").map((line) => line.trim()).find(Boolean) ?? "";

  /// What a step does, in a sentence: the first sentence of its task `text` (of its first
  /// paragraph, which ends at a blank line, a list item or a heading; a heading's #s left out).
  function firstSentence(text) {
    const lines = String(text ?? "").split("\n").map((line) => line.trim());
    const start = lines.findIndex(Boolean);
    if (start < 0) return "";
    const paragraph = [];
    for (const line of lines.slice(start)) {
      if (!line || (paragraph.length && /^(#|[-*+>]\s|\d+[.)]\s)/.test(line))) break;
      paragraph.push(line);
      if (line.startsWith("#")) break;
    }
    const words = paragraph.join(" ").replace(/^#+\s*/, "").replace(/\s+/g, " ");
    const end = words.search(/(?<!\b(?:e\.g|i\.e))[.!?](?=\s|$)/);
    return end < 0 ? words : words.slice(0, end + 1);
  }

  /// `text` cut to `most` characters, ending with "…" when it was longer.
  const clip = (text, most) => ([...text].length > most ? `${[...text].slice(0, most - 1).join("")}…` : text);

  /// The steps whose work a step applies (its apply=: one step's name, or a list of them for a
  /// fan-in, #2309), each once, in the order it applies them.
  const appliedOf = (apply) => [...new Set([].concat(apply ?? []).filter((id) => id != null && id !== "").map(String))];

  /// The graph of `list` (steps in plan order): its nodes, and an arrow to each from each
  /// step it runs after. A step that applies the work of one it runs after has one arrow
  /// from it, an "apply" one; an apply of a step further back has its own. A fan-in, which
  /// applies the work of several (`apply` a list), has an "apply" arrow from each. A node of a
  /// running plan (`live`) also has what its card says of its run (see fromTasks).
  function graphOf(list) {
    const nodes = list.map((n, index) => ({
      index,
      target: "",
      model: null,
      modelOf: null,
      effortOf: null,
      todo: "",
      title: "",
      status: null,
      activity: null,
      pullState: null,
      live: false,
      peer: null,
      attempt: null,
      attempts: null,
      startedMs: null,
      finishedMs: null,
      failure: null,
      wait: null,
      waited: [],
      ...n,
      after: [...new Set(n.after ?? [])],
      apply: appliedOf(n.apply),
      checks: n.checks ?? [],
      checkResults: n.checkResults ?? [],
      leftToCi: n.leftToCi ?? [],
      notAffected: n.notAffected ?? [],
      checkLive: n.checkLive ?? [],
    }));
    const first = new Map();
    for (const n of nodes) if (!first.has(n.id)) first.set(n.id, n.index);
    const edges = [];
    const arrow = (from, n, kind) => {
      if (first.has(from) && from !== n.id) edges.push({ from, to: n.id, kind, source: first.get(from), target: n.index });
    };
    for (const n of nodes) {
      for (const a of n.after) arrow(a, n, n.apply.includes(a) ? "apply" : "after");
      for (const a of n.apply) if (!n.after.includes(a)) arrow(a, n, "apply");
    }
    return { nodes, edges };
  }

  /// The fan-ins of `graph` (#2309): each step that applies the work of several of its steps
  /// joins them, and `joins` has, by its index, those it joins, in the order it applies them;
  /// each step a fan-in joins that runs in parallel with another it joins (neither runs after
  /// the other, directly or through other steps) has, in `parallel` by its index, those it runs
  /// in parallel with, in plan order. Both are empty for a plan without a fan-in.
  function fanInsOf(graph) {
    const nodes = graph.nodes;
    const first = new Map();
    for (const n of nodes) if (!first.has(n.id)) first.set(n.id, n.index);
    const next = nodes.map(() => []);
    for (const n of nodes) {
      for (const id of new Set([...(n.after ?? []), ...appliedOf(n.apply)])) {
        if (first.has(id) && first.get(id) !== n.index) next[first.get(id)].push(n.index);
      }
    }
    const reach = new Map();
    /// Whether step `to` runs after step `from`, directly or through other steps.
    const runsAfter = (to, from) => {
      if (!reach.has(from)) {
        const seen = new Set();
        const todo = [from];
        while (todo.length) {
          for (const w of next[todo.pop()]) {
            if (!seen.has(w)) {
              seen.add(w);
              todo.push(w);
            }
          }
        }
        reach.set(from, seen);
      }
      return reach.get(from).has(to);
    };
    const joins = new Map();
    const parallel = new Map();
    for (const n of nodes) {
      const joined = appliedOf(n.apply).filter((id) => first.has(id) && id !== n.id);
      if (joined.length < 2) continue;
      joins.set(n.index, joined);
      for (const a of joined) {
        for (const b of joined) {
          const [i, j] = [first.get(a), first.get(b)];
          if (i === j || runsAfter(i, j) || runsAfter(j, i)) continue;
          (parallel.get(i) ?? parallel.set(i, new Set()).get(i)).add(j);
        }
      }
    }
    const inPlanOrder = (at) => [...at].sort((x, y) => x - y).map((v) => nodes[v].id);
    return { joins, parallel: new Map([...parallel].map(([v, at]) => [v, inPlanOrder(at)])) };
  }

  /// The graph of a parsed plan (planText.parsePlan): a step that runs a model names the
  /// model and effort it asks for, its own or else the plan's (a default).
  function fromPlan(plan) {
    return graphOf(plan.steps.map((s) => {
      const kind = kindOfStep(s);
      const runsModel = kind === "model" || kind === "squad";
      const chosen = (option, planValue) => {
        const own = planText.valuesOf(s, option)[0];
        if (!runsModel || !(own || planValue)) return null;
        return own ? { name: own, from: "step", default: false } : { name: planValue, from: "plan", default: true };
      };
      const todo = planText.taskOf(s) ?? "";
      return {
        id: s.id,
        kind,
        target: s.target ?? "",
        model: runsModel ? (planText.valuesOf(s, "model")[0] ?? plan.model ?? null) : null,
        modelOf: chosen("model", plan.model),
        effortOf: chosen("effort", plan.effort),
        checks: [...new Set([...planText.valuesOf(s, "verify"), ...planText.valuesOf(s, "force")])],
        after: s.after,
        apply: planText.valuesOf(s, "apply"),
        todo,
        title: firstSentence(todo),
      };
    }));
  }

  const fromText = (text) => fromPlan(planText.parsePlan(text));

  /// The graph of a saved run's steps (GET /api/runs/ID's `graph`: a step's `apply` is one
  /// step's name, or a list for a fan-in).
  function fromSteps(steps) {
    return graphOf(steps.map((s) => ({
      id: s.id,
      kind: KINDS[s.kind] ? s.kind : "model",
      target: s.target ?? "",
      model: s.model ?? null,
      checks: s.checks ?? [],
      after: s.after ?? [],
      apply: s.apply ?? null,
      status: s.state ?? s.status ?? null,
      activity: s.activity ?? null,
      issue: s.issue ?? null,
    })));
  }

  /// Where a running plan's step is, as its card shows it (its status in the one set,
  /// ui/app/12-status.js): a step its paused peer holds back is paused, and one that only waits
  /// for something outside its peer is waiting.
  function liveStatus(t) {
    if (typeof statusOfTask === "function") return statusOfTask(t);
    if (t.status === "waiting" && t.progress?.phase === "peer_paused" && !["holder", "upgrade"].includes(t.progress.waiting)) return "paused";
    if (t.status === "running" && (t.progress?.waiting || t.progress?.phase === "queued")) return "waiting";
    return t.status;
  }

  /// The graph of a plan's steps as the page has them (GET /api/tasks), live: each node with
  /// its status and activity, and its task, issue and pull request (with how it stands, its
  /// card's `pull`), and the steps whose work it applies (its shape's `apply`: one step's name,
  /// or a list for a fan-in); and what its card says of its run (docs/plan-view-data.md): the
  /// peer it runs or ran on, its attempt, when it started and ended, why it failed, what it
  /// waits for and the waits its card recorded (`waited`, for the Timeline), its checks as
  /// they go and end, and its model and effort as they resolve. Its `run` is the
  /// plan's, for its summary strip: when it started (else when its first step's task did, as
  /// its card says) and ended, and its wait: lines. `resumedIn(t)` names the plan that resumes
  /// step `t`, if one does.
  function fromTasks(tasks, { resumedIn = null } = {}) {
    const steps = tasks.filter((t) => t.step).map((t) => {
      const later = resumedIn?.(t) ?? null;
      return { t, later, status: later != null ? "resumed" : liveStatus(t) };
    });
    const statuses = new Map();
    for (const s of steps) if (!statuses.has(s.t.step)) statuses.set(s.t.step, s.status);
    const graph = graphOf(steps.map(({ t, later, status }) => {
      const kind = t.approval ? "approval" : t.pull_request ? "pr" : t.team_step ? "team"
        : t.availability ? "availability" : t.workiq ? "workiq"
          : t.squad || t.target?.startsWith("#") ? "squad" : "model";
      const card = t.card ?? {};
      const progress = t.progress ?? {};
      const activity = ["running", "waiting"].includes(t.status) ? progress.needs?.cause || progress.text || null : null;
      return {
        id: t.step,
        kind,
        target: t.squad ? `#${t.squad} (${t.target})` : t.target ?? "",
        model: t.model ?? t.shape?.model ?? null,
        modelOf: card.model ?? null,
        effortOf: card.effort ?? null,
        checks: t.shape?.checks ?? [],
        checkResults: card.checks ?? [],
        leftToCi: card.left_to_ci ?? [],
        notAffected: card.not_affected ?? [],
        checkLive: ["running", "waiting"].includes(t.status) ? progress.activity?.checks ?? [] : [],
        after: t.after ?? [],
        apply: t.shape?.apply ?? null,
        todo: t.prompt ?? t.title ?? "",
        title: firstSentence(t.prompt ?? t.title),
        status,
        activity,
        task: t.id,
        issue: t.issue ?? null,
        pull: t.pull ?? null,
        pullState: card.pull ?? null,
        resumedIn: later,
        carriedPlan: status === "done" ? t.carried_from?.plan ?? null : null,
        live: true,
        peer: card.peer ?? null,
        attempt: progress.attempt ?? card.attempt ?? null,
        attempts: progress.attempts ?? card.attempts ?? null,
        startedMs: card.started_ms ?? null,
        finishedMs: t.finished_ms ?? null,
        // Why it failed: its card's line, or (kept from before cards were) its error's first,
        // as its summary's `reason` says before its output is read.
        failure: t.status === "failed" ? card.failure || clip(firstLine(t.reason ?? t.output), 200) || null : null,
        wait: waitOf(t, status, statuses),
        waited: card.waits ?? [],
        placed: t.pull_request && (progress.needs || progress.head || t.finished_ms)
          ? null : placedOf(card.placed, activity, t.note),
        restart: restartOf(t),
        // How many files a fan-in's merge left with conflicts (#3830), as its card in Tasks says.
        conflicts: typeof stepConflictsText === "function" ? stepConflictsText(t) : null,
        // What its pull request left to CI as it opened (#3833); once it ends, its checks say so.
        openingWarning: ["running", "waiting"].includes(t.status) ? progress.opening_warning || null : null,
      };
    }));
    const run = steps.find((s) => s.t.plan_run)?.t.plan_run ?? {};
    graph.run = {
      plan: steps[0]?.t.plan ?? null,
      startedMs: run.started_ms ?? steps[0]?.t.started_ms ?? null,
      endedMs: run.ended_ms ?? null,
      waits: run.waits ?? [],
    };
    return graph;
  }

  /// Why the boss sent a step where it runs or ran (its card's `placed`, #1943), but for the
  /// parts of it that what its card shows already (`shown`: its progress or note) says; null
  /// when that leaves nothing.
  function placedOf(placed, ...shown) {
    if (!placed) return null;
    const said = shown.filter(Boolean);
    const all = typeof placedParts === "function" ? placedParts(placed) : String(placed).split("; ").filter(Boolean);
    const parts = all.filter((part) => !said.some((text) => text.includes(part)));
    return parts.length ? parts.join("; ") : null;
  }

  /// What became of step task `t` when the boss restarted (#1991), as its card in Tasks says it
  /// (stepRestartWords, ui/app/25-first-steps.js), in one line; null when that says nothing.
  function restartOf(t) {
    const words = typeof stepRestartWords === "function" ? stepRestartWords(t) : null;
    if (!words) return null;
    return words.lead ? `${words.lead}: ${words.text}` : words.text;
  }

  /// The peer task `t` runs on, as " on w1", if known.
  function onPeer(t) {
    const peer = t.card?.peer ?? (t.squad ? null : t.target);
    return peer ? ` on ${peer}` : "";
  }

  /// Who sign-off task `t` waits for: its approver's name, or null when that is you.
  function approverOf(t) {
    const name = String(t.card?.peer ?? t.target ?? "").replace(/^@/, "");
    return t.approval_wait?.owner || !name || name === "me" ? null : name;
  }

  /// What step task `t`, under way, only waits for, by its progress (as the agent reads it:
  /// GitHub while its pull request's CI runs is CI), or its sign-off for an answer; if it does.
  function waitKindOf(t) {
    const p = t.progress ?? {};
    if (p.waiting === "github" && (p.ci === "pending" || p.ci === "not_started")) return "ci";
    if (p.waiting) return hasOwn(WAITS, p.waiting) ? p.waiting : "other";
    if (t.status === "running" && p.phase === "queued") return "slot";
    return t.approval_wait?.kind === "answer" ? "approval" : null;
  }

  /// What step task `t`, whose card shows `status`, waits for now, in its card's words
  /// ("Waiting for CI"), and since when (by the agent's clock) where that is known; null unless
  /// it waits. `statuses` are the statuses its plan's cards show, by step. A step under way
  /// waits for what its card's last wait (or its progress) says, and a sign-off for its
  /// approver's answer, or for the steps it sent back to be redone. One that hasn't started
  /// waits for its owner, who paused it or its plan, else for the plan's wait: lines that
  /// still hold it, else for the steps before it that haven't ended. One whose merge is held
  /// says who held it, since when, and what then merges it (`then`, #2424).
  function waitOf(t, status, statuses) {
    if (!["waiting", "needs_you", "paused"].includes(status)) return null;
    if (t.approval_wait?.kind === "redo" && t.approval_wait.text) return { text: `Waiting: it ${t.approval_wait.text}`, since: null };
    const last = t.card?.waits?.at(-1);
    const open = last && last.until_ms == null ? last : null;
    const kind = open?.kind ?? waitKindOf(t);
    const hold = kind === "merge" ? t.paused?.merge : null;
    if (hold) {
      return { text: `Merge held by ${hold.by}`, since: hold.at_ms ?? null,
        then: "the boss merges it once the hold is released and CI is green" };
    }
    if (kind) return { text: (hasOwn(WAITS, kind) ? WAITS[kind] : WAITS.other)(t), since: open?.since_ms ?? t.waiting_since_ms ?? null };
    const held = t.paused?.step ? `${t.paused.step.by} paused it` : t.paused?.plan ? `${t.paused.plan.by} paused the plan` : null;
    if (held) return { text: `Waiting: ${held}`, since: null };
    const lines = (t.plan_run?.waits ?? []).filter((w) => w.state === "waiting" || w.state === "blocked");
    if (lines.length) return { text: planWaitsText(lines), since: null };
    const before = (t.after ?? []).filter((id) => GOING.has(statuses.get(id)));
    return before.length ? { text: `Waiting for ${andList(before)} to finish`, since: null } : null;
  }

  /// A plan's wait: lines that hold its steps (plan_run.waits), in words: "Waiting for #12
  /// (open) and plan 7"; one that waits for its owner, in the agent's words.
  function planWaitsText(lines) {
    const open = (w) => (w.open === true ? " (open)" : w.open === false ? " (closed)" : "");
    const waiting = lines.filter((w) => w.state === "waiting").map((w) => `${w.wait}${open(w)}`);
    const blocked = lines.filter((w) => w.state === "blocked").map((w) => w.text || `Waiting for you: ${w.wait}`);
    return [waiting.length ? `Waiting for ${andList(waiting)}` : null, ...blocked].filter(Boolean).join("; ");
  }

  // ---------- words ----------

  /// The changes a model suggests (show's marks): on the step (a line of its card, so in its
  /// name too), in the table and in the legend.
  const MARKS = {
    added: { short: "Added", line: "Suggested: add it", legend: "Added: a step the model suggests adding" },
    removed: { short: "Removed", line: "Suggested: remove it", legend: "Removed: a step the model suggests removing" },
    changed: { short: "Changed", line: "Suggested: change it", legend: "Changed: a step the model suggests changing" },
  };

  /// The mark `marks` (show's) puts on step `id`, if any.
  const markOf = (marks, id) => {
    const mark = marks && Object.hasOwn(marks, id) ? marks[id] : null;
    return hasOwn(MARKS, mark) ? mark : null;
  };

  /// "1", "1 and 2", "1, 2 and 3".
  const andList = (items) => (items.length > 1 ? `${items.slice(0, -1).join(", ")} and ${items.at(-1)}` : items.join(""));

  /// How long something took, `ms`, in words, as the Tasks list says it: "3.1 s", "12 s",
  /// "4 min 5 s", "12 min", "1 h 5 min".
  function span(ms) {
    if (ms < 9950) return `${(Math.max(0, ms) / 1000).toFixed(1)} s`;
    const secs = Math.floor((ms + 500) / 1000);
    if (secs < 60) return `${secs} s`;
    if (secs < 600) return secs % 60 ? `${Math.floor(secs / 60)} min ${secs % 60} s` : `${secs / 60} min`;
    const mins = Math.floor((secs + 30) / 60);
    const [h, m] = [Math.floor(mins / 60), mins % 60];
    return h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`;
  }

  /// How long something has gone on, `ms`, in words to the minute ("less than a minute",
  /// "4 min", "1 h 5 min"): its card is drawn again every so often (TICK), not every second.
  function elapsed(ms) {
    const mins = Math.floor(Math.max(0, ms) / 60_000);
    if (mins < 1) return "less than a minute";
    const [h, m] = [Math.floor(mins / 60), mins % 60];
    return h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`;
  }

  /// What node `n`'s status line says on its card as of `now` (ms), and whether that says how
  /// long something has gone on (`timed`: it changes as time passes). A running plan's step
  /// (`live`) says the peer it runs on, for how long and its attempt (x of y) while it runs;
  /// the peer it ran on (its approver or team lead: by) and how long it took once done; why it
  /// failed; and what it waits for while it waits.
  function statusLine(n, now) {
    const word = hasOwn(STATUSES, n.status) ? STATUSES[n.status] : String(n.status);
    if (n.status === "resumed") return { text: n.resumedIn != null ? `Resumed in plan ${n.resumedIn}` : word, timed: false };
    if (!n.live) return { text: word, timed: false };
    if (n.status === "running") {
      const since = n.startedMs != null ? ` for ${elapsed(now - n.startedMs)}` : "";
      const attempt = n.attempt != null && n.attempts != null ? ` · attempt ${n.attempt} of ${n.attempts}` : "";
      return { text: `${word}${n.peer ? ` on ${n.peer}` : ""}${since}${attempt}`, timed: Boolean(since) };
    }
    if (n.status === "done") {
      const origin = n.carriedPlan != null ? ` in plan ${n.carriedPlan}` : "";
      const where = n.peer ? ` ${n.kind === "approval" || n.kind === "team" ? "by" : "on"} ${n.peer}` : "";
      const took = n.startedMs != null && n.finishedMs != null ? ` in ${span(n.finishedMs - n.startedMs)}` : "";
      return { text: `${word}${origin}${where}${took}`, timed: false };
    }
    if (["failed", "timed_out", "lost_contact"].includes(n.status) && n.failure) return { text: `${word}: ${n.failure}`, timed: false };
    if (["waiting", "needs_you", "paused"].includes(n.status) && n.wait) {
      const since = n.wait.since != null ? ` for ${elapsed(now - n.wait.since)}` : "";
      // Under a chip other than Waiting, its word leads: "Paused: alice paused it".
      const said = n.status === "waiting" ? n.wait.text
        : n.wait.text.startsWith("Waiting: ") ? `${word}: ${n.wait.text.slice(9)}`
        : `${word} · ${n.wait.text.charAt(0).toLowerCase()}${n.wait.text.slice(1)}`;
      return { text: `${said}${since}${n.wait.then ? `: ${n.wait.then}` : ""}`, timed: Boolean(since) };
    }
    return { text: word, timed: false };
  }

  /// A node's status in one line, as the table says it as of `now`: its card's status line,
  /// with what it is doing.
  function statusText(n, now = Date.now()) {
    if (!n.status) return "";
    const line = statusLine(n, now).text.replaceAll(" · ", ", ");
    return n.activity && n.status !== "resumed" ? `${line}: ${n.activity}` : line;
  }

  /// Node `n`'s checks in words: how each that ran ended once its step has ("test passed
  /// (3.0 s)"), none when none ran, how each is going while they run ("lint running"), else the
  /// ones it asks for.
  function checksWords(n) {
    if (n.checkResults.length || n.leftToCi.length) {
      const { results, left } = signedCheckResults(n.checkResults, n.leftToCi);
      const ran = results.map(({ text, millis, versions }) =>
        `${text}${Number.isFinite(millis) ? ` (${span(millis)})` : ""}${versions}`);
      return [...ran, ...left.map((name) => `${name} left to CI`)].join(", ");
    }
    if (n.notAffected.length) return "";
    if (n.checkLive.length) return n.checkLive.map((c) =>
      `${c.name} ${hasOwn(CHECKING, c.status) ? CHECKING[c.status] : CHECKING.no_result}${checkToolchainText(c.toolchain)}`).join(", ");
    return n.checks.join(", ");
  }

  /// Node `n`'s checks its worker didn't run because its change touches none of their files
  /// (#2884), in words: "clippy: not affected (Markdown only)", never as passed.
  const unaffectedWords = (n) => n.notAffected
    .map((c) => `${c.name}: not affected${c.why ? ` (${c.why})` : ""}`).join(", ");

  /// Node `n`'s model and reasoning effort in words, each saying where it comes from when it
  /// is a default: ["model gpt-5.1 (plan default)", "effort high (peer default)"].
  function modelWords(n) {
    const said = (what, c) => `${what} ${c.name}${c.default ? ` (${hasOwn(FROM, c.from) ? FROM[c.from] : "default"})` : ""}`;
    return [
      n.modelOf?.name ? said("model", n.modelOf) : n.model ? `model ${n.model}` : null,
      n.effortOf?.name ? said("effort", n.effortOf) : null,
    ].filter(Boolean);
  }

  /// Node `n`'s model and reasoning effort as the table says them: as they resolve, each saying
  /// when it is a default (["claude-opus-5.5", "high (default)"]), else the model its peer said
  /// did the work; none for a step that runs no model.
  function modelParts(n) {
    const said = (c) => `${c.name}${c.default ? " (default)" : ""}`;
    const model = n.modelOf?.name ? said(n.modelOf) : n.model || null;
    const effort = n.effortOf?.name ? said(n.effortOf) : null;
    return model ? [model, effort].filter(Boolean) : effort ? [`effort ${effort}`] : [];
  }

  /// What node `n`'s accessible name says after its card's lines: its pull request, which a
  /// running plan's pull request step links to apart from its card, and what it runs after and
  /// whose work it applies, which only its arrows show (a fan-in's card names the steps it
  /// joins: `joins`).
  function unshown(n, joins = false) {
    const pull = n.live && n.kind === "pr" && n.pull?.url ? pullText(n).replace(" · ", ", ") : null;
    const applied = appliedOf(n.apply);
    return [
      pull ? `${pull.charAt(0).toLowerCase()}${pull.slice(1)}` : null,
      n.after.length ? `after ${n.after.join(", ")}` : null,
      applied.length && !joins ? `applies the work of ${andList(applied)}` : null,
    ].filter(Boolean);
  }

  /// How pull request step `n`'s pull request stands, in words: open (and how its CI stands),
  /// merged or closed without merging; null while that isn't known.
  function pullWords(n) {
    const state = n.pullState?.state;
    const ci = hasOwn(CI, n.pullState?.ci) ? CI[n.pullState.ci] : null;
    return state === "open" ? (ci ? `open, ${ci}` : "open")
      : state === "merged" ? "merged" : state === "closed" ? "closed without merging" : null;
  }

  /// That pull request step `n` has no pull request to link to: not open yet, none opened by a
  /// step that ended without one, or, for a done step whose record didn't keep its number (a
  /// run saved before #2468), how it ended, if its card says.
  function notOpen(n) {
    if (["failed", "timed_out", "lost_contact", "skipped", "cancelled"].includes(n.status)) return "No pull request opened";
    if (n.status !== "done") return "Pull request not open yet";
    return `Pull request ${pullWords(n) ?? "ended"}, its number not kept`;
  }

  /// How pull request step `n`'s pull request stands, in words: its number, and whether it is
  /// open (and how its CI stands), merged or closed; or that it isn't open (yet).
  function pullText(n) {
    if (!n.pull?.number) return notOpen(n);
    const words = pullWords(n);
    return words ? `Pull request #${n.pull.number} · ${words}` : `Pull request #${n.pull.number}`;
  }

  /// What part `part` of `graph`'s layout (planLayout's heading) says in its header: its
  /// number and title (its pull request step's), its progress and the parts it runs after,
  /// and, in a running plan, its pull request and how it stands. `into` keeps, by the part's
  /// number, its name and progress (the Timeline's part headings) and its pull request step.
  function heading(graph, part, into) {
    const pr = part.pr == null ? null : graph.nodes[part.pr];
    const nodes = part.members.map((i) => graph.nodes[i]);
    const live = graph.nodes.some((n) => n.status);
    const count = (status) => nodes.filter((n) => n.status === status).length;
    const title = pr ? pr.title || `pull request step ${pr.id}` : "after the last pull request";
    const progress = [
      live ? `${count("done")}/${nodes.length} done` : `${nodes.length} step${nodes.length === 1 ? "" : "s"}`,
      ...(live ? ["running", "failed"] : []).filter((s) => count(s)).map((s) => `${count(s)} ${s}`),
      part.after.length ? `after part${part.after.length === 1 ? "" : "s"} ${andList(part.after)}` : "",
    ].filter(Boolean);
    const pull = pr && live ? pullText(pr) : "";
    const name = `Part ${part.number} of ${part.count} · ${title}`;
    into.set(part.number, { pr: part.pr, name, progress: progress.join(" · ") });
    return [
      { role: "name", text: name },
      { role: "progress", text: progress.join(" · ") },
      { role: "pull", text: pull },
    ];
  }

  /// The links of node `n`: its issue (its Task, for a run tracked in Azure Boards, #1891) and
  /// its pull request (with how that stands), each a line of its card, and in short (`short`,
  /// its number) in the table. A link's name starts with what it shows, then says whose it is
  /// (`whose`), and in the table how it stands (`words`).
  const linksOf = (n) => {
    const words = n.pull?.url ? pullWords(n) : null;
    const task = planText.isWorkItem(n.issue);
    const issue = n.issue?.url ? (task ? `Task ${n.issue.number}` : `Issue #${n.issue.number}`) : null;
    return [
      issue ? {
        role: "issue", href: n.issue.url, text: issue, short: issue,
        whose: `step ${n.id}'s ${task ? "Task" : "issue"}`, words: null,
      } : null,
      n.pull?.url ? {
        role: "pull", href: n.pull.url, text: `PR #${n.pull.number}${words ? ` · ${words}` : ""}`, short: `PR #${n.pull.number}`,
        whose: `step ${n.id}'s pull request`, words,
      } : null,
    ].filter(Boolean);
  };

  /// What node `n`'s card says under its name, title, kind and status: what it is doing now
  /// (under its status's words), why the boss sent it there and what became of it when the boss
  /// restarted, how many files its merge left with conflicts, what its pull request left to CI
  /// as it opened (while it is under way), the change a model suggests (`mark`), the plan check's
  /// `problems` with it, the steps it joins as a fan-in (`fan.joins`) and those it runs in
  /// parallel with before a fan-in joins them (`fan.parallel`, see fanInsOf), its checks, those
  /// its change didn't affect on a line of their own, its model and effort, and its issue and
  /// pull request (a running plan's pull request step says when it has none yet).
  function cardLines(n, problems, mark, fan = {}) {
    const checks = checksWords(n);
    const unaffected = unaffectedWords(n);
    const model = modelWords(n).join(" · ");
    return [
      n.status && n.status !== "resumed" && n.activity ? { role: "now", text: n.activity, indent: true } : null,
      n.status && n.status !== "resumed" && n.placed ? { role: "placed", text: n.placed, indent: true } : null,
      n.status && n.status !== "resumed" && n.restart ? { role: "restart", text: n.restart, indent: true } : null,
      n.status && n.status !== "resumed" && n.conflicts ? { role: "conflicts", text: n.conflicts, indent: true } : null,
      n.status && n.status !== "resumed" && n.openingWarning ? { role: "warning", text: `Warning: ${n.openingWarning}` } : null,
      mark ? { role: "mark", text: MARKS[mark].line } : null,
      ...problems.map((p) => ({ role: p.error ? "error" : "warning", text: `${p.error ? "Error" : "Warning"}: ${p.message}` })),
      fan.joins?.length ? { role: "fan-in", text: `Fan-in: joins the work of ${andList(fan.joins)}` } : null,
      fan.parallel?.length ? { role: "parallel", text: `In parallel with ${andList(fan.parallel)}` } : null,
      checks ? { role: "checks", text: `Checks: ${checks}` } : null,
      unaffected ? { role: "unaffected", text: unaffected } : null,
      model ? { role: "model", text: `${model.charAt(0).toUpperCase()}${model.slice(1)}` } : null,
      ...linksOf(n).map((l) => ({ role: l.role, text: l.text })),
      n.live && n.kind === "pr" && !n.pull?.url ? { role: "pull-state", text: notOpen(n) } : null,
    ].filter(Boolean);
  }

  // ---------- measuring text ----------

  /// The page's way of measuring text, made once: false where it has no canvas.
  let measurer = null;

  /// The width of `text` in `font` ({ size, weight, mono }) in CSS pixels, as the graph draws
  /// it: measured on a canvas in the page's fonts, or, where there is no canvas (the page's
  /// tests), at a fixed width per character.
  function measure(text, font) {
    measurer ??= canvasMeasurer() ?? false;
    if (measurer) return measurer(text, font);
    return [...String(text)].length * font.size * (font.mono ? 0.62 : 0.6);
  }

  /// Measures text on a canvas in the page's fonts (--font, and --mono for monospace), keeping
  /// what it measured.
  function canvasMeasurer() {
    const ctx = document.createElement("canvas").getContext?.("2d");
    if (typeof ctx?.measureText !== "function") return null;
    const css = typeof getComputedStyle === "function" ? getComputedStyle(document.documentElement) : null;
    const family = (name, fallback) => css?.getPropertyValue(name)?.trim() || fallback;
    const families = { mono: family("--mono", "monospace"), text: family("--font", "sans-serif") };
    const widths = new Map();
    return (text, font) => {
      const key = `${font.weight} ${font.size} ${font.mono ? "mono" : "text"} ${text}`;
      if (!widths.has(key)) {
        if (widths.size > 20000) widths.clear();
        ctx.font = `${font.weight} ${font.size}px ${font.mono ? families.mono : families.text}`;
        widths.set(key, ctx.measureText(String(text)).width);
      }
      return widths.get(key);
    };
  }

  // ---------- the layout ----------

  /// The layout of `graph` (planLayout's, ui/plan-layout.js) for a view `width` CSS pixels
  /// wide, as of `now` (ms): each card with what its step does (on TITLE_LINES lines at most),
  /// its kind and who runs it, its status line, what it is doing now, the change a model
  /// suggests (`marks`), the plan check's `problems` with it, the steps a fan-in joins and
  /// those each of them runs in parallel with, its checks, model and effort, and
  /// its issue and pull request; each part header with its number and title, progress and pull
  /// request. `open` and `expandAll` say which parts the user opened or folded. Its `headings`
  /// keep each header's name, progress and pull request step, `timed` says whether a card
  /// says how long something has gone on, and `fanIns` whether the plan has a fan-in.
  function layout(graph, { width = WIDTH, open = null, expandAll = false, problems = null, marks = null, now = Date.now() } = {}) {
    const byStep = new Map();
    for (const p of problems ?? []) if (p.step) (byStep.get(p.step) ?? byStep.set(p.step, []).get(p.step)).push(p);
    const headings = new Map();
    const { joins, parallel } = fanInsOf(graph);
    let timed = false;
    const laid = planLayout.layout(graph.nodes.map((n) => {
      const status = n.status ? statusLine(n, now) : null;
      timed ||= Boolean(status?.timed);
      return {
        id: n.id,
        title: n.title,
        kind: n.kind,
        who: n.target,
        after: n.after,
        apply: n.apply,
        pr: n.kind === "pr",
        status: n.status,
        statusText: status?.text ?? "",
        lines: cardLines(n, byStep.get(n.id) ?? [], markOf(marks, n.id), { joins: joins.get(n.index), parallel: parallel.get(n.index) }),
      };
    }), { width, measure, open, expandAll, titleLines: TITLE_LINES, heading: (part) => heading(graph, part, headings) });
    laid.headings = headings;
    laid.timed = timed;
    laid.fanIns = joins.size > 0;
    laid.height = drawnHeight(laid);
    return laid;
  }

  /// How tall `laid` is drawn (#1395): down to its lowest card, part header or arrow (an
  /// implied one too), with the layout's margin under it. The layout leaves room under its last
  /// row for arrows that go under it; where none does, the drawing ends at the row, so a
  /// one-row plan's drawing is as tall as its row and the margins around it.
  function drawnHeight(laid) {
    const { pad } = planLayout.SIZE;
    const lowest = Math.max(pad,
      ...laid.cards.map((c) => c.y + c.h),
      ...laid.parts.map((p) => (p.header ? p.header.y + p.header.h : 0)),
      ...[...laid.arrows, ...laid.impliedArrows].flatMap((a) => (a.points ?? []).map((pt) => pt.y)));
    return Math.min(laid.height, lowest + pad);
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

  // ---------- drawn again in place (#2332) ----------

  /// The attributes that say which step, part, card, link or button an element of a drawing is:
  /// its listeners act on what these name, so an element drawn again saying another is another.
  const IDENTITY = [
    "data-index", "data-step", "data-part", "data-key", "data-acts-of", "data-act-of", "data-action", "data-slot",
    "data-link", "data-link-of",
  ];

  /// Whether `fresh`, part of a drawing drawn again, is `old` saying other words, numbers or
  /// attributes only: the same kind of node, the same element (IDENTITY) with as many children,
  /// each of the same shape in turn.
  function sameShape(old, fresh) {
    if (old.nodeType !== fresh.nodeType) return false;
    if (old.nodeType !== 1) return true;
    if (old.localName !== fresh.localName || IDENTITY.some((k) => old.getAttribute(k) !== fresh.getAttribute(k))) return false;
    const [was, now] = [old.childNodes, fresh.childNodes];
    if (was.length !== now.length) return false;
    for (let i = 0; i < was.length; i += 1) if (!sameShape(was[i], now[i])) return false;
    return true;
  }

  /// Makes `old` say what `fresh` (of the same shape: sameShape) says: its attributes and its
  /// words, changing only what differs.
  function copyInto(old, fresh) {
    if (old.nodeType !== 1) {
      if (old.textContent !== fresh.textContent) old.textContent = fresh.textContent;
      return;
    }
    for (const k of old.getAttributeNames()) if (!fresh.hasAttribute(k)) old.removeAttribute(k);
    for (const k of fresh.getAttributeNames()) {
      const v = fresh.getAttribute(k);
      if (old.getAttribute(k) !== v) old.setAttribute(k, v);
    }
    const [was, now] = [old.childNodes, fresh.childNodes];
    for (let i = 0; i < was.length; i += 1) copyInto(was[i], now[i]);
  }

  /// Puts `kids` (a drawing, or a part of the page, drawn again) in `parent`. When what it holds
  /// is of the same shape (a timer or a count moved on, a status changed: sameShape), what
  /// differs changes in place: its elements stay, with the focus, the pointer and their
  /// listeners, and nothing is drawn again. Otherwise `kids` take the place of what it held.
  /// Whether it changed in place.
  function patch(parent, kids) {
    const old = [...parent.childNodes];
    if (old.length === kids.length && old.every((n, i) => sameShape(n, kids[i]))) {
      old.forEach((n, i) => copyInto(n, kids[i]));
      return true;
    }
    parent.replaceChildren(...kids);
    return false;
  }

  /// Builds the graph's frame in `box` once: the summary strip over a running plan's graph;
  /// the toolbar (Graph, a running plan's Timeline, or Table; Expand all, the implied arrows'
  /// count with Show every dependency, the zoom, and How to read this); what How to read this
  /// opens, closed at first: what the view shows, the legend in full, what each card says and
  /// the keys; the legend in short, on one line; then the canvas the drawing scrolls in, with the
  /// implied arrows listed under the drawing, the table or the Timeline, last, so the one shown
  /// takes all the room left (#1539).
  function frame(box) {
    const id = `pg-${++seq}`;
    const st = {
      id, box, view: "graph", zoom: 1, width: null, size: null, laid: null, graph: { nodes: [], edges: [] }, opts: {},
      problems: new Map(), open: new Map(), expandAll: false, showEvery: false, hover: null, focus: null,
      label: undefined, link: null, dragged: false, nodesG: null, observer: null, now: 0, tick: null,
      tipAt: null, tipHover: null, tipGone: null, tipWait: null, timelineTimed: false, painted: false, tableDue: true,
    };
    const pick = (view, label) => html("button", { type: "button", role: "radio", "data-pg-view": view, "aria-checked": String(view === "graph"), tabindex: view === "graph" ? "0" : "-1", text: label });
    // The Timeline is offered for a running plan only (offerViews).
    st.picks = { graph: pick("graph", "Graph"), timeline: pick("timeline", "Timeline"), table: pick("table", "Table") };
    st.switch = html("div", { class: "segmented", role: "radiogroup", "aria-label": "Show the steps as" }, st.picks.graph, st.picks.table);
    st.expand = html("button", { type: "button", class: "btn small", hidden: true, title: "Open every part of the plan", text: "Expand all" });
    st.zoomIn = html("button", { type: "button", class: "btn small", "aria-label": "Zoom in", title: "Zoom in (+)", text: "+" });
    st.zoomOut = html("button", { type: "button", class: "btn small", "aria-label": "Zoom out", title: "Zoom out (−), down to 100%", text: "−" });
    st.zoomReset = html("button", { type: "button", class: "btn small", title: "Back to 100% (0)", text: "Reset zoom" });
    st.level = html("span", { class: "muted small pg-zoom-level", text: "100%" });
    st.zoomBar = html("span", { class: "pg-zoom" }, st.zoomIn, st.zoomOut, st.zoomReset, st.level);
    // How to read this: what the view shows, the legend in full, what each card says and the
    // keys, behind a button of the toolbar so the drawing has the room. Hidden, they are the
    // drawing's description all the same: screen readers say them as the focus comes to it.
    st.intro = html("p", { class: "small pg-intro", id: `${id}-intro` });
    st.legend = html("ul", { class: "pg-legend", "aria-label": "Legend" });
    st.cards = html("p", { class: "small pg-cards", id: `${id}-cards`, text: "Each step: its name, what it does (hover or focus it for its whole task), its kind and who runs it, its status (what it is doing, what it waits for, or why it failed), its checks, its model and reasoning effort, and its issue and pull request" });
    st.help = html("p", { class: "small pg-help", id: `${id}-help`, text: "Tab moves through the steps in plan order, and to each part's header, where Enter folds or opens the part; the arrow keys follow the arrows, onto the next row too (Up and Down move in a stack of steps); + and − zoom, and 0 goes back to 100%." });
    st.about = html("div", { class: "pg-about", id: `${id}-about`, hidden: true }, st.intro, st.legend, st.cards, st.help);
    st.aboutBtn = html("button", { type: "button", class: "btn small", "aria-expanded": "false", "aria-controls": `${id}-about`, text: "How to read this" });
    // The arrows and the statuses in short, under the toolbar while they fit on one line (fitKey).
    st.key = html("ul", { class: "pg-key", "aria-label": "Legend in short" });
    st.caption = html("p", { class: "small pg-caption", hidden: true });
    st.svg = svg("svg", { class: "pg-svg", role: "group", "aria-describedby": `${id}-intro ${id}-cards ${id}-help` });
    // A card's whole task, under it while it is hovered or focused: its card's description
    // (its desc) says the same to screen readers.
    st.tip = html("div", { class: "pg-tip", "aria-hidden": "true", hidden: true });
    st.count = html("span", { class: "pg-implied-count" });
    st.everyBtn = html("button", { type: "button", class: "btn small", "aria-pressed": "false", "aria-controls": `${id}-implied`, text: "Show every dependency" });
    st.deps = html("span", { class: "pg-deps", hidden: true }, st.count, st.everyBtn);
    st.impliedList = html("ul", { class: "pg-implied-list", id: `${id}-implied`, hidden: true });
    st.backLine = html("p", { class: "muted small pg-back", hidden: true });
    // Under the drawing, in the canvas it scrolls in, so the canvas keeps its height as they show
    // and hide with the step hovered or focused (#1539).
    st.notes = html("div", { class: "pg-notes", hidden: true }, st.impliedList, st.backLine);
    st.stage = html("div", { class: "pg-stage" }, st.svg, st.tip);
    st.canvas = html("div", { class: "pg-canvas" }, st.stage, st.notes);
    // The table scrolls in its box, a region named by the table's caption that Tab stops on, so
    // the keys scroll it too.
    st.tableBox = html("div", { class: "pg-table-box", role: "region", tabindex: "0", "aria-labelledby": `${id}-table`, hidden: true });
    // The Timeline scrolls in its box too, a named region Tab stops on.
    st.timelineBox = html("div", { class: "pg-timeline-box", role: "region", tabindex: "0", "aria-label": "Timeline", hidden: true });
    st.summary = html("div", { class: "pg-summary", hidden: true });
    st.root = html("div", { class: "pg" }, st.summary,
      html("div", { class: "pg-tools" }, st.switch, st.expand, st.deps, html("span", { class: "pg-tools-end" }, st.zoomBar, st.aboutBtn)),
      st.about, st.key, st.caption, st.canvas, st.tableBox, st.timelineBox);
    box.replaceChildren(st.root);

    st.setView = (view, focus) => {
      const changed = view !== st.view;
      st.view = view;
      for (const b of st.switch.children) {
        const on = b.getAttribute("data-pg-view") === view;
        b.setAttribute("aria-checked", String(on));
        b.setAttribute("tabindex", on ? "0" : "-1");
        if (on && focus) b.focus();
      }
      const graph = view === "graph";
      st.canvas.hidden = !graph;
      st.help.hidden = !graph;
      st.zoomBar.hidden = !graph;
      st.tableBox.hidden = view !== "table";
      st.timelineBox.hidden = view !== "timeline";
      // The legend and what each card says are the graph's: the Timeline says what its own
      // bars do.
      st.legend.hidden = view === "timeline";
      st.cards.hidden = view === "timeline";
      fitKey(st);
      showTools(st);
      if (graph) relayout(st);
      else if (view === "table" && st.tableDue) drawTable(st);
      else if (view === "timeline" && changed) refreshTimeline(st);
    };
    st.switch.addEventListener("click", (e) => {
      const b = e.target.closest?.("[data-pg-view]");
      if (b) st.setView(b.getAttribute("data-pg-view"), false);
    });
    // The arrow keys move to the next view the switch offers, or the one before, round.
    st.switch.addEventListener("keydown", (e) => {
      const by = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
      if (!by) return;
      e.preventDefault();
      const views = [...st.switch.children].map((b) => b.getAttribute("data-pg-view"));
      st.setView(views[(views.indexOf(st.view) + by + views.length) % views.length], true);
    });
    st.expand.addEventListener("click", () => {
      if (!st.laid || st.laid.parts.every((p) => p.open)) return;
      st.open = new Map();
      st.expandAll = true;
      draw(st);
    });
    st.everyBtn.addEventListener("click", () => {
      st.showEvery = !st.showEvery;
      trace(st);
    });
    st.aboutBtn.addEventListener("click", () => {
      const open = st.about.hidden;
      st.about.hidden = !open;
      st.aboutBtn.setAttribute("aria-expanded", String(open));
    });
    st.zoomIn.addEventListener("click", () => zoomBy(st, 1));
    st.zoomOut.addEventListener("click", () => zoomBy(st, -1));
    st.zoomReset.addEventListener("click", () => setZoom(st, ZOOMS[0]));
    st.svg.addEventListener("keydown", (e) => onKey(st, e));
    st.svg.addEventListener("click", (e) => onClick(st, e));
    st.svg.addEventListener("pointerleave", () => hover(st, null, st.hover));
    // The tip stays while the pointer is on it, and Escape hides it without moving anything.
    st.tip.addEventListener("pointerleave", (e) => {
      if (st.tipHover != null) tipLeave(st, st.tipHover, e.relatedTarget);
    });
    st.root.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || e.defaultPrevented || st.tipAt == null) return;
      e.preventDefault();
      st.tipGone = st.tipAt;
      showTip(st);
    });
    st.svg.addEventListener("pointerdown", (e) => {
      const port = e.button === 0 && st.opts.onConnect ? e.target.closest?.(".pg-port") : null;
      if (!port) return;
      // From a step's handle: drawing an arrow to the step that is to run after it.
      e.preventDefault?.();
      st.link = { from: Number(port.closest(".pg-node").getAttribute("data-index")) };
      st.svg.setPointerCapture?.(e.pointerId);
    });
    st.svg.addEventListener("pointermove", (e) => {
      if (st.link) drawLink(st, e);
    });
    const endDrag = (e) => {
      if (st.link) endLink(st, e);
    };
    st.svg.addEventListener("pointerup", endDrag);
    st.svg.addEventListener("pointercancel", endDrag);
    // Laid out again for its view's width as that changes (a dialog opens, the window resizes),
    // in the next frame, so the drawing's new size isn't seen while the change is.
    if (typeof ResizeObserver === "function") {
      st.observer = new ResizeObserver(() => {
        if (!st.root.isConnected) st.observer.disconnect();
        else requestAnimationFrame(() => relayout(st));
      });
      st.observer.observe(st.canvas);
    }
    return st;
  }

  /// Where pointer event `e` is, in the drawing's units (CSS pixels at 100%).
  function pointAt(st, e) {
    const r = st.svg.getBoundingClientRect?.();
    if (!r?.width) return null;
    return { x: (e.clientX - r.left) / st.zoom, y: (e.clientY - r.top) / st.zoom };
  }

  /// The arrow being drawn from a step's handle, to the pointer.
  function drawLink(st, e) {
    const from = st.laid?.cards.find((c) => c.index === st.link.from);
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
    st.opts.onConnect(st.graph.nodes[from], st.graph.nodes[to]);
  }

  // ---------- size and zoom ----------

  /// The width the graph has to fill: its canvas's (its box's while the canvas is hidden), or
  /// 0 while it isn't shown.
  const viewWidth = (st) => Math.floor(st.canvas.clientWidth || st.box.clientWidth || 0);

  /// Lays the graph out again if its view's width changed (it was shown, or resized), or draws it
  /// once it shows again after the table or the Timeline, and shows its legend in short if that
  /// fits on one line at that width.
  function relayout(st) {
    const width = viewWidth(st);
    if (st.view !== "graph" || !st.laid || !width || (width === st.width && st.painted)) return;
    draw(st);
    fitKey(st);
  }

  /// Shows the legend in short under the toolbar, with the graph, only while it fits on one
  /// line: it never wraps, so it would be cut, and How to read this has the legend in full.
  function fitKey(st) {
    st.key.hidden = st.view !== "graph";
    if (!st.key.hidden && st.key.scrollWidth > st.key.clientWidth) st.key.hidden = true;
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
    // How tall the drawing is, for its canvas's least height in the graph dialog (ui/app.css).
    st.canvas.style.setProperty("--pg-drawn", `${h}px`);
    st.level.textContent = `${Math.round(st.zoom * 100)}%`;
    st.zoomIn.setAttribute("aria-disabled", String(st.zoom >= ZOOMS.at(-1)));
    st.zoomOut.setAttribute("aria-disabled", String(st.zoom <= ZOOMS[0]));
    st.zoomReset.setAttribute("aria-disabled", String(st.zoom <= ZOOMS[0]));
  }

  /// Zooms to `zoom` (one of ZOOMS), the focused step kept in view, and its tip under it.
  function setZoom(st, zoom) {
    if (!st.size) return;
    st.zoom = zoom;
    sizeSvg(st);
    showTip(st);
    const active = document.activeElement;
    if (active && st.svg.contains(active)) active.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

  /// One zoom level in (`by` 1) or out (-1): never under 100%.
  const zoomBy = (st, by) => setZoom(st, ZOOMS[Math.min(ZOOMS.length - 1, Math.max(0, ZOOMS.indexOf(st.zoom) + by))]);

  // ---------- the drawing ----------

  /// The class of each kind of line on a card; a link's lines are links of their own.
  const CARD_TEXT = {
    name: "pg-name",
    title: "pg-line pg-title",
    kind: "pg-line pg-kind",
    status: "pg-line pg-status-line",
    mark: "pg-line pg-mark",
    error: "pg-line pg-problem",
    warning: "pg-line pg-problem",
    now: "pg-line pg-now",
    placed: "pg-line pg-placed",
    restart: "pg-line pg-restart",
    conflicts: "pg-line pg-conflicts",
    "fan-in": "pg-line pg-fan-in",
    parallel: "pg-line pg-parallel",
    checks: "pg-line pg-checks",
    unaffected: "pg-line pg-unaffected",
    model: "pg-line pg-model",
    "pull-state": "pg-line pg-pull-state",
  };
  const LINKED = new Set(["issue", "pull"]);

  /// Line `l` of the layout (its text, place and font) as SVG text of class `cls`: its font's
  /// size and weight are attributes, so the page draws it as the layout measured it.
  const textOf = (l, cls) => svgText({
    class: l.mono ? `${cls} pg-mono` : cls, x: l.x, y: l.y, "font-size": l.size, "font-weight": l.weight, "data-role": l.role,
  }, l.text);

  /// SVG text elements `texts`, a space between each two in the page's text, as markup keeps
  /// whitespace between its elements: what a control shows then reads as its lines with their
  /// words apart, as its accessible name says them, also where its text is read as one string
  /// (axe's label-content-name-mismatch, #1676). The space is drawn nowhere: SVG draws only the
  /// text in a text element.
  const apart = (texts) => texts.flatMap((t, i) => (i ? [" ", t] : [t]));

  /// The icon of `status` at `x`, `y` (its 12 × 12 box's corner).
  const statusIcon = (status, x, y) => svg("g", {
    class: "pg-icon", "data-status": status, "aria-hidden": "true", transform: `translate(${x} ${y})`,
  }, svg("path", { d: hasOwn(ICONS, status) ? ICONS[status] : ICONS.other }));

  /// What laid-out `lines` say, in one line for an accessible name: each line's words as drawn,
  /// the lines of one kind (a title on two) one after another, and the kinds apart, with no
  /// stop at their ends. A name that starts with these has the visible text of what it names
  /// in it as shown (WCAG 2.5.3), wherever a line wraps.
  function linesSaid(lines) {
    const said = [];
    let role = null;
    for (const l of lines) {
      if (!l.text) continue;
      if (said.length && l.role === role) said[said.length - 1] += ` ${l.text}`;
      else said.push(l.text);
      role = l.role;
    }
    return said.map((s) => s.replace(/[.,;:]+$/, "")).join(", ");
  }

  /// Lays the graph out for its view's width and draws it: each part's header and its cards in
  /// tab order, over the arrows and the implied arrows (shown when asked for), with what is
  /// traced. The focused step, part header or link keeps the focus, and the part a focused step
  /// (or a link on its card) is in stays open as the plan moves on: focus never moves by itself.
  /// While the table or the Timeline shows, only its layout is worked out (#2332): it serves the
  /// summary strip, the legend and the Timeline, and the graph is drawn as it shows again.
  function draw(st) {
    const active = document.activeElement;
    const attr = (name) => active.getAttribute?.(name) ?? null;
    const kept = active && active !== st.svg && st.svg.contains(active)
      ? { step: attr("data-step"), part: attr("data-part"), link: attr("data-link"), of: attr("data-link-of") }
      : null;
    // No card has the focus unless one is focused now (one drawn before may be gone).
    if (!kept?.step) st.focus = null;
    st.width = viewWidth(st) || st.width || WIDTH;
    st.now = st.opts.now ?? Date.now();
    // A link on a step's card is that step's; on a part's header, that part's.
    const step = kept?.step ?? (kept?.link != null && kept.link !== "part" ? kept.of : null);
    const part = kept?.part ?? (kept?.link === "part" ? kept.of : null);
    const held = step == null ? null : st.laid?.parts.find((p) => p.steps.includes(step))?.key ?? null;
    const open = held != null && !st.open.has(held) ? new Map([...st.open, [held, true]]) : st.open;
    st.laid = layout(st.graph, {
      width: st.width, open, expandAll: st.expandAll, problems: st.opts.problems, marks: st.opts.marks, now: st.now,
    });
    st.painted = st.view === "graph";
    if (st.painted) paint(st, kept, step, part);
    keepTime(st);
    drawSummary(st);
  }

  /// Draws the graph laid out (st.laid), the focus back where it was (`kept`, on `step` or
  /// `part`), in place when only words, numbers or statuses changed (a step's time as the clock
  /// moves on, #2332: see patch).
  function paint(st, kept, step, part) {
    const laid = st.laid;
    const count = st.graph.nodes.length;
    st.size = { w: laid.width, h: count ? laid.height : Math.max(laid.height, 48) };
    st.svg.setAttribute("viewBox", `0 0 ${st.size.w} ${st.size.h}`);
    sizeSvg(st);
    const parts = laid.parts.length;
    st.svg.setAttribute("aria-label", `${st.opts.label ?? "Plan graph"}: ${count} step${count === 1 ? "" : "s"}${parts > 1 ? ` in ${parts} parts` : ""}`);
    const nodesG = svg("g", { class: "pg-nodes" });
    // Each card's whole task, its description by reference, goes with what the drawing refers
    // to and never draws: out of the card, so it isn't part of what the card shows.
    const descs = [];
    for (const p of laid.parts) {
      if (p.header) nodesG.append(drawHeader(st, p));
      for (const c of laid.cards) if (c.part === p.number) nodesG.append(...drawCard(st, c, descs));
    }
    patch(st.svg, [
      svg("defs", {}, marker(st, "after"), marker(st, "apply"), marker(st, "implied"), ...descs),
      svg("g", { class: "pg-edges", "aria-hidden": "true" }, ...drawEdges(st, laid.arrows, (a) => a.kind)),
      svg("g", { class: "pg-implied-edges", "aria-hidden": "true" }, ...drawEdges(st, laid.impliedArrows, () => "implied")),
      nodesG,
      ...(count ? [] : [svgText({ class: "pg-line", x: 16, y: 30, "font-size": 12 }, "No steps yet")])]);
    st.nodesG = st.svg.querySelector(".pg-nodes");
    const back = laid.back.map((l) => `${l.from} → ${l.to}`);
    st.backLine.textContent = back.length
      ? `Not drawn: ${back.join(", ")}, which ${back.length === 1 ? "closes a loop" : "close loops"} the plan check refuses`
      : "";
    st.backLine.hidden = !back.length;
    showTools(st);
    if (kept) {
      const home = step == null ? null : laid.parts.find((p) => p.steps.includes(step));
      const again = (kept.link != null && linkEl(st, kept.link, kept.of)) || (step != null && stepEl(st, step))
        || (part != null && partEl(st, part)) || (home?.header ? partEl(st, home.key) : null);
      // Back where it was, without scrolling: an update never moves the view.
      if (again) again.focus({ preventScroll: true });
    }
    trace(st);
    showTip(st);
  }

  // ---------- the summary strip ----------

  /// The icon of `status` for the summary strip's segments and counts (aria-hidden: the words
  /// are on them), as the cards draw it.
  const summaryIcon = (status) => svg("svg", { class: "psum-icon", viewBox: "0 0 12 12", "aria-hidden": "true" },
    svg("path", { d: hasOwn(ICONS, status) ? ICONS[status] : ICONS.other }));

  /// Draws the summary strip (ui/plan-summary.js) over a running plan's graph (fromTasks's,
  /// with its plan's `run`), as of the drawing: each step's segment named with its status as
  /// its card says it, the counts, the running steps with where they run, the plan's wait:
  /// lines and its time. A segment goes to its step. Other graphs have none.
  function drawSummary(st) {
    const run = st.graph.run ?? null;
    st.summary.hidden = !run || !st.graph.nodes.length;
    if (st.summary.hidden) {
      st.summary.replaceChildren();
      return;
    }
    const steps = st.graph.nodes.map((n) => ({
      id: n.id,
      status: n.status,
      said: n.status ? statusLine(n, st.now).text.replaceAll(" · ", ", ") : "",
      where: n.peer ?? (n.target || null),
    }));
    planSummary.draw(st.summary, planSummary.of(steps, run), { goTo: (id) => goTo(st, id), icon: summaryIcon });
  }

  // ---------- the Timeline ----------

  /// The views the switch offers: the graph and the table, and between them a running plan's
  /// Timeline (fromTasks's graph, with its plan's `run`). A view no longer offered (another
  /// plan is drawn in its place) gives way to the graph.
  function offerViews(st) {
    const views = st.graph.run ? ["graph", "timeline", "table"] : ["graph", "table"];
    if (!views.includes(st.view)) st.view = "graph";
    const offered = [...st.switch.children].map((b) => b.getAttribute("data-pg-view"));
    if (offered.join() !== views.join()) st.switch.replaceChildren(...views.map((v) => st.picks[v]));
  }

  /// Draws the Timeline (ui/plan-timeline.js) of a running plan's graph, as of the drawing: a
  /// row per step, grouped by the layout's parts (each headed as its header is, when there are
  /// several), each step as its card says it, with the waits its card recorded. Keeps whether
  /// it changes as time passes (`timelineTimed`).
  function drawTimeline(st) {
    const parts = st.laid.parts.map((p) => {
      const said = st.laid.headings.get(p.number);
      return { key: p.key, title: said?.name ?? null, progress: said?.progress ?? "", steps: p.steps };
    });
    const steps = st.graph.nodes.map((n) => ({
      id: n.id,
      status: n.status,
      said: n.status ? statusLine(n, st.now).text.replaceAll(" · ", ", ") : "",
      peer: n.peer,
      carriedPlan: n.carriedPlan,
      startedMs: n.startedMs,
      endedMs: n.finishedMs,
      waits: n.waited,
      failure: n.failure,
    }));
    const timeline = planTimeline.of(steps, { parts, run: st.graph.run, now: st.now });
    planTimeline.draw(st.timelineBox, timeline, st.opts.onTimeline);
    st.timelineTimed = timeline.timed;
  }

  /// Draws the Timeline again as of now (the page's clock, unless the drawing is as of a set
  /// time), with the summary strip over it, kept up to date while it shows.
  function refreshTimeline(st) {
    st.now = st.opts.now ?? Date.now();
    drawSummary(st);
    drawTimeline(st);
    keepTime(st);
  }

  /// Goes to step `id`, from its segment in the summary strip: the graph shows (from the
  /// table or the Timeline too), the step's part opens, as its header would open it (it stays
  /// open as the plan moves on), and its card takes the focus, scrolled into view.
  function goTo(st, id) {
    if (st.view !== "graph") st.setView("graph", false);
    const part = st.laid?.parts.find((p) => p.steps.includes(id));
    if (part && !part.open) {
      st.open.set(part.key, true);
      draw(st);
    }
    const g = stepEl(st, id);
    if (!g) return;
    g.focus({ preventScroll: true });
    g.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

  /// Draws the graph again in a while (TICK) when its cards say how long something has gone on
  /// by the page's clock (its layout is `timed`), so they keep up, while it shows: in place, the
  /// cards' times changing where they are (#2332, paint); or the Timeline, with the summary strip,
  /// while that shows and its cards or the Timeline are timed. Never for a drawing as of a set
  /// time (show's `now`).
  function keepTime(st) {
    clearTimeout(st.tick);
    st.tick = null;
    const timed = Boolean(st.laid?.timed) || (st.view === "timeline" && st.timelineTimed);
    if (!timed || st.opts.now != null) return;
    st.tick = setTimeout(() => {
      st.tick = null;
      // Not while it doesn't show (its dialog closed): it is drawn, and ticks, again once shown.
      if (!st.root.isConnected || !viewWidth(st)) return;
      if (st.view === "graph") draw(st);
      else if (st.view === "timeline") refreshTimeline(st);
    }, TICK);
    // Node's timers (the page's tests) have unref, so they never wait for it; a browser's are
    // numbers.
    st.tick?.unref?.();
  }

  /// The SVG of part `p`'s header: a button that folds and opens the part, with its chevron and
  /// its lines (its number and title, progress and pull request), and its pull request, a link
  /// of its own after it. Each is named with its lines as drawn: the button with its pull
  /// request's after them, and the link with whose it is.
  function drawHeader(st, p) {
    const h = p.header;
    const said = st.laid.headings.get(p.number);
    const pr = said?.pr == null ? null : st.graph.nodes[said.pr];
    const href = pr?.pull?.url ?? null;
    const linked = (l) => href != null && l.role === "pull";
    const own = h.lines.filter((l) => !linked(l));
    const pulls = h.lines.filter(linked);
    const toggle = svg("g", {
      class: "pg-part-toggle", tabindex: "0", role: "button", "aria-expanded": String(p.open),
      "aria-label": [linesSaid(own), linesSaid(pulls)].filter(Boolean).join(", "), "data-part": p.key,
    },
    svg("rect", { class: "pg-part-box", width: h.w, height: h.h, rx: 6 }),
    svg("path", { class: "pg-chevron", d: p.open ? "M13 15.5 L18 20.5 L23 15.5" : "M15.5 13 L20.5 18 L15.5 23" }),
    ...apart(own.map((l) => textOf(l, l.role === "name" ? "pg-part-name" : "pg-part-line"))));
    const link = pulls.length ? svg("a", {
      class: "pg-link", href, target: "_blank", rel: "noopener",
      "aria-label": `${linesSaid(pulls)}: part ${p.number}'s pull request (opens a new tab)`,
      "data-link": "part", "data-link-of": p.key,
    }, ...apart(pulls.map((l) => textOf(l, "pg-line")))) : null;
    return svg("g", { class: "pg-part", "data-part": p.key, "data-state": p.state, transform: `translate(${h.x} ${h.y})` }, toggle, link);
  }

  /// The SVG of card `c` (the layout's): a focusable group with its box, its status stripe,
  /// icon and words, its name, what it does, its kind and who runs it and its other lines; then
  /// its issue and pull request, links of their own. Its whole task is its description, by
  /// reference: a desc it adds to `descs` (the drawing's defs), out of the card, so it isn't
  /// part of what the card shows. Its accessible name says its lines as drawn, then what only
  /// its arrows and links show and what activating it does; each link's starts with what the
  /// link shows. Hovering or focusing it traces it, and shows its whole task under it.
  function drawCard(st, c, descs) {
    const n = st.graph.nodes[c.index];
    const problems = st.problems.get(n.id) ?? [];
    const worst = problems.some((p) => p.error) ? "error" : problems.length ? "warning" : null;
    const action = st.opts.onActivate ? st.opts.actionLabel ?? "Show it" : null;
    const mark = markOf(st.opts.marks, n.id);
    const own = c.lines.filter((l) => !LINKED.has(l.role));
    const name = [linesSaid(own), ...unshown(n, own.some((l) => l.role === "fan-in"))].join(", ");
    const task = String(n.todo ?? "").trim();
    // The card's description, by reference: hidden, so it is read only as its description.
    const descId = task ? `${st.id}-desc-${c.index}` : null;
    if (task) {
      const desc = svg("desc", { id: descId, "aria-hidden": "true" });
      desc.textContent = task;
      descs.push(desc);
    }
    const selected = st.opts.selected != null && st.opts.selected === n.id;
    const status = c.lines.find((l) => l.role === "status");
    const port = st.opts.onConnect ? svg("title") : null;
    if (port) port.textContent = `Drag to another step to make it run after ${n.id}`;
    const g = svg("g", {
      class: "pg-node", tabindex: "0", role: action ? "button" : "img",
      "aria-label": action ? `${name}. ${action}` : name, "aria-describedby": descId,
      "data-index": c.index, "data-step": c.id, "data-kind": c.kind, "data-status": c.status, "data-problem": worst,
      "data-mark": mark,
      "data-selected": selected ? "true" : null, "aria-current": selected ? "true" : null,
      transform: `translate(${c.x} ${c.y})`,
    },
    svg("rect", { class: "pg-box", width: c.w, height: c.h, rx: 8 }),
    svg("rect", { class: "pg-bar", x: 4, y: 8, width: 6, height: Math.max(0, c.h - 16), rx: 3 }),
    status ? statusIcon(c.status, status.x - planLayout.SIZE.statusIcon, status.top + (status.lineHeight - 12) / 2) : null,
    ...apart(own.map((l) => textOf(l, hasOwn(CARD_TEXT, l.role) ? CARD_TEXT[l.role] : "pg-line"))),
    // A handle to drag an arrow from (a shortcut: the designer's panel does the same).
    st.opts.onConnect ? svg("circle", { class: "pg-port", cx: c.w, cy: c.h / 2, r: 8, "aria-hidden": "true" }, port) : null);
    g.addEventListener("pointerenter", () => {
      hover(st, c.index);
      tipSoon(st, c.index);
    });
    g.addEventListener("pointerleave", (e) => {
      hover(st, null, c.index);
      tipLeave(st, c.index, e.relatedTarget);
    });
    g.addEventListener("focus", () => focusOn(st, c.index));
    g.addEventListener("blur", () => focusOn(st, null, c.index));
    const links = linksOf(n).map((l) => {
      const lines = c.lines.filter((x) => x.role === l.role);
      return lines.length ? svg("a", {
        class: "pg-link", href: l.href, target: "_blank", rel: "noopener",
        "aria-label": `${linesSaid(lines)}: ${l.whose} (opens a new tab)`,
        "data-link": l.role, "data-link-of": c.id, transform: `translate(${c.x} ${c.y})`,
      }, ...apart(lines.map((x) => textOf(x, "pg-line")))) : null;
    }).filter(Boolean);
    return [g, ...links];
  }

  /// The paths of `arrows` that are drawn (both ends in open parts), each with its kind's line
  /// and arrowhead (`kindOf`: "after", "apply" or "implied") and the steps it joins.
  const drawEdges = (st, arrows, kindOf) => arrows.filter((a) => a.d).map((a) => svg("path", {
    class: `pg-edge pg-edge-${kindOf(a)}`, d: a.d, "marker-end": `url(#${st.id}-${kindOf(a)})`, "data-from": a.from, "data-to": a.to,
  }));

  const marker = (st, kind) => svg("marker", {
    id: `${st.id}-${kind}`, viewBox: "0 0 10 10", refX: 9, refY: 5, markerWidth: 9, markerHeight: 9,
    markerUnits: "userSpaceOnUse", orient: "auto-start-reverse",
  }, svg("path", { d: "M0 0L10 5L0 10z", class: `pg-arrowhead pg-arrowhead-${kind}` }));

  const setFlag = (node, name, value) => (value == null ? node.removeAttribute(name) : node.setAttribute(name, value));
  const stepEl = (st, id) => [...(st.nodesG?.querySelectorAll(".pg-node") ?? [])].find((g) => g.getAttribute("data-step") === id) ?? null;
  const partEl = (st, key) => [...(st.nodesG?.querySelectorAll(".pg-part-toggle") ?? [])].find((g) => g.getAttribute("data-part") === key) ?? null;
  /// The link of kind `kind` (issue or pull on a step's card, part on a part's header) on step
  /// or part `of`.
  const linkEl = (st, kind, of) => [...(st.nodesG?.querySelectorAll("a") ?? [])]
    .find((a) => a.getAttribute("data-link") === kind && a.getAttribute("data-link-of") === of) ?? null;
  const cardOf = (st, g) => (g ? st.laid?.cards.find((c) => c.index === Number(g.getAttribute("data-index"))) ?? null : null);

  /// Lights up the card hovered, or else focused: it, the steps it waits for and those that
  /// wait for it, and its arrows, dimming the rest; its implied arrows are shown and listed.
  /// With Show every dependency, every implied arrow is shown and listed.
  function trace(st) {
    const laid = st.laid;
    if (!laid || !st.nodesG) return;
    const at = st.hover ?? st.focus;
    const card = at == null ? null : laid.cards.find((c) => c.index === at) ?? null;
    const near = new Set();
    if (card) {
      for (const a of laid.arrows) {
        if (a.from === card.id) near.add(a.to);
        if (a.to === card.id) near.add(a.from);
      }
      for (const l of card.implied) near.add(l.from === card.id ? l.to : l.from);
    }
    setFlag(st.svg, "data-tracing", card ? "true" : null);
    for (const g of st.nodesG.querySelectorAll(".pg-node")) {
      const self = card && Number(g.getAttribute("data-index")) === card.index;
      setFlag(g, "data-lit", self ? "self" : card && near.has(g.getAttribute("data-step")) ? "near" : null);
    }
    for (const p of st.svg.querySelectorAll(".pg-edges .pg-edge")) {
      const touches = card && (p.getAttribute("data-from") === card.id || p.getAttribute("data-to") === card.id);
      setFlag(p, "data-lit", touches ? "true" : null);
    }
    const own = new Set((card?.implied ?? []).map((l) => `${l.from} ${l.to}`));
    for (const p of st.svg.querySelectorAll(".pg-implied-edges .pg-edge")) {
      const shown = st.showEvery || own.has(`${p.getAttribute("data-from")} ${p.getAttribute("data-to")}`);
      setFlag(p, "data-shown", shown ? "true" : null);
    }
    const n = laid.implied.length;
    st.count.textContent = st.showEvery ? `${n} implied arrow${n === 1 ? "" : "s"} shown, dashed` : laid.impliedText;
    st.everyBtn.setAttribute("aria-pressed", String(st.showEvery));
    const listed = st.showEvery ? laid.implied : card?.implied ?? [];
    st.impliedList.replaceChildren(...listed.map((l) => html("li", { text: l.text })));
    st.impliedList.hidden = !listed.length;
    showNotes(st);
  }

  /// The card the pointer is over (`index`), or none as it leaves card `from`: traced.
  function hover(st, index, from = null) {
    if (index == null && st.hover !== from) return;
    st.hover = index;
    trace(st);
  }

  /// The card with the focus (`index`), or none as card `from` loses it: traced, and its whole
  /// task shown under it (again, after Escape hid another's).
  function focusOn(st, index, from = null) {
    if (index == null && st.focus !== from) return;
    st.focus = index;
    if (index != null && index !== st.tipGone) st.tipGone = null;
    trace(st);
    showTip(st);
  }

  // ---------- the whole task, on hover or focus ----------

  /// Shows card `index`'s whole task once the pointer has rested on it a moment (TIP_DELAY),
  /// even after Escape hid it: resting on a card again asks for it again.
  function tipSoon(st, index) {
    clearTimeout(st.tipWait);
    st.tipWait = setTimeout(() => {
      st.tipWait = null;
      if (st.hover !== index) return;
      st.tipGone = null;
      st.tipHover = index;
      showTip(st);
    }, TIP_DELAY);
  }

  /// The pointer left card `index`, or the tip that shows its task, for `to`: the tip goes
  /// unless the pointer went onto it, or back onto the card.
  function tipLeave(st, index, to) {
    if (to && (st.tip.contains(to) || to.closest?.(".pg-node")?.getAttribute("data-index") === String(index))) return;
    clearTimeout(st.tipWait);
    st.tipWait = null;
    if (st.tipHover === index) st.tipHover = null;
    showTip(st);
  }

  /// Shows the whole task of the card the pointer rests on, else of the focused card, under it
  /// (unless Escape hid it); hides the tip when there is none, or when the card already shows
  /// all of it.
  function showTip(st) {
    const at = st.tipHover ?? st.focus;
    const card = at == null || at === st.tipGone ? null : st.laid?.cards.find((c) => c.index === at) ?? null;
    const n = card ? st.graph.nodes[card.index] : null;
    const task = String(n?.todo ?? "").trim();
    const squash = (text) => text.replace(/\s+/g, " ").trim();
    const title = card?.lines.filter((l) => l.role === "title").map((l) => l.text) ?? [];
    const more = Boolean(task) && (title.at(-1)?.endsWith("…") || squash(task) !== squash(n.title));
    st.tipAt = more ? card.index : null;
    st.tip.hidden = !more;
    if (!more) {
      st.tip.textContent = "";
      setFlag(st.tip, "data-step", null);
      st.stage.style.minHeight = "";
      return;
    }
    st.tip.textContent = task;
    setFlag(st.tip, "data-step", card.id);
    // Under its card, from its left edge, or its right edge for a card on the right half.
    const z = st.zoom;
    const right = card.x + card.w / 2 > st.size.w / 2;
    const top = Math.round((card.y + card.h - 1) * z);
    st.tip.style.top = `${top}px`;
    st.tip.style.left = right ? "auto" : `${Math.round(card.x * z)}px`;
    st.tip.style.right = right ? `${Math.round((st.size.w - card.x - card.w) * z)}px` : "auto";
    // The drawing's stage reaches down to the tip's bottom, so a canvas as tall as the drawing
    // (in the graph dialog) holds the tip while it shows, under a one-row plan's card too.
    st.stage.style.minHeight = `${top + (st.tip.offsetHeight || 0)}px`;
  }

  /// Expand all, for a plan of several parts (offered while one is folded), the implied
  /// arrows' count with Show every dependency, and the notes under the drawing (in its canvas),
  /// while the graph shows.
  function showTools(st) {
    const graph = st.view === "graph";
    const laid = st.laid;
    st.expand.hidden = !graph || !laid || laid.parts.length < 2;
    st.expand.setAttribute("aria-disabled", String(!laid || laid.parts.every((p) => p.open)));
    st.deps.hidden = !graph || !laid?.implied.length;
    showNotes(st);
  }

  /// The notes under the drawing, while the graph shows and they say something: the implied
  /// arrows listed (a step's, or every one) and the links not drawn.
  function showNotes(st) {
    st.notes.hidden = st.view !== "graph" || (st.impliedList.hidden && st.backLine.hidden);
  }

  /// Folds part `key` if it is open, else opens it: the user's own choice, kept as the graph
  /// is drawn again.
  function fold(st, key) {
    const part = st.laid?.parts.find((p) => p.key === key);
    if (!part) return;
    st.open.set(key, !part.open);
    draw(st);
  }

  /// The keys: + and − zoom and 0 goes back to 100%; on a part's header, Enter or Space folds or
  /// opens it; on a step, Enter or Space activates it, the arrow keys follow the arrows (and Up
  /// and Down its stack), and Home and End go to the first and last steps.
  function onKey(st, e) {
    if (e.key === "+" || e.key === "=") zoomBy(st, 1);
    else if (e.key === "-" || e.key === "_" || e.key === "−") zoomBy(st, -1);
    else if (e.key === "0") setZoom(st, ZOOMS[0]);
    else {
      const toggle = e.target.closest?.(".pg-part-toggle");
      if (toggle) {
        if (e.key !== "Enter" && e.key !== " ") return;
        e.preventDefault();
        fold(st, toggle.getAttribute("data-part"));
        return;
      }
      const card = cardOf(st, e.target.closest?.(".pg-node"));
      if (!card) return;
      if (e.key === "Enter" || e.key === " ") {
        if (!st.opts.onActivate) return;
        e.preventDefault();
        st.opts.onActivate(st.graph.nodes[card.index]);
        return;
      }
      const to = e.key === "Home" ? st.laid.first : e.key === "End" ? st.laid.last
        : hasOwn(card.keys, e.key) ? card.keys[e.key] : undefined;
      if (to === undefined) return;
      e.preventDefault();
      if (to != null) stepEl(st, to)?.focus();
      return;
    }
    e.preventDefault();
  }

  /// A click on a part's header folds or opens it; on a step, it activates the step.
  function onClick(st, e) {
    if (st.dragged) return;
    const toggle = e.target.closest?.(".pg-part-toggle");
    if (toggle) {
      fold(st, toggle.getAttribute("data-part"));
      return;
    }
    const card = cardOf(st, e.target.closest?.(".pg-node"));
    if (card && st.opts.onActivate) st.opts.onActivate(st.graph.nodes[card.index]);
  }

  /// `items` for a cell of the table, each whole on one line (a step name such as own-status
  /// never wraps at its hyphen), with `between` them where the cell may wrap; "—" for none.
  const wholes = (items, between = ", ") => (items.length
    ? items.flatMap((text, i) => [...(i ? [between] : []), html("span", { class: "pg-whole", text })])
    : ["—"]);

  /// `text` for a cell of the table that wraps between its words (a status, a problem), each
  /// word whole on one line: a step's or a peer's name in it (waiting for wire-passkey-sign-in,
  /// running on builder-two) never wraps at its hyphen (#1395). A run longer than any line could
  /// hold (over 48 characters without a space, such as a hash or an address) may still break.
  const wordsWhole = (text) => text.split(/(\s+)/).filter(Boolean)
    .map((part) => (/^\S{1,48}$/.test(part) ? html("span", { class: "pg-whole", text: part }) : part));

  /// What node `n` depends on, for its cell of the table (#1539): the steps it runs after, and
  /// each step whose work it builds on marked "(applies)" ("account (applies)"; a fan-in's
  /// several, #2309), last where it doesn't run after it too. Each name and the mark are whole
  /// on one line, the cell wrapping between them; "—" for none.
  function dependsOn(n) {
    const applied = appliedOf(n.apply);
    const ids = [...n.after, ...applied.filter((id) => !n.after.includes(id))];
    if (!ids.length) return ["—"];
    return ids.flatMap((id, i) => [
      ...(i ? [", "] : []),
      html("span", { class: "pg-whole", text: id }),
      ...(applied.includes(id) ? [" ", html("span", { class: "pg-whole pg-applies", text: "(applies)" })] : []),
    ]);
  }

  /// The icon of the table's button that activates a step, an arrow to it: its button is named.
  const goIcon = () => svg("svg", { viewBox: "0 0 24 24", "aria-hidden": "true" },
    svg("path", { d: "M5 12h14" }), svg("path", { d: "M13 6l6 6-6 6" }));

  /// The control of the table that has the focus, if one has: its step's row and which of the
  /// row's buttons and links it is.
  function tableFocus(st) {
    const active = document.activeElement;
    const row = active && active !== st.tableBox && st.tableBox.contains(active) ? active.closest?.("tr") : null;
    return row ? { step: row.getAttribute("data-step"), at: [...row.querySelectorAll("button, a")].indexOf(active) } : null;
  }

  /// The table of the same steps, in plan order, with the same links, in its box, which scrolls
  /// with its header row and Step column kept in view (ui/app.css). It is as narrow as its words
  /// let it be, so a long plan fits a 1024 px window (#1539): what a step runs after and the step
  /// it applies share one column, Depends on, and the Model column shows only where a step has a
  /// model or an effort to show. Step names (in Step and Depends on), kinds, peers, models and
  /// efforts and checks never break inside: a cell of several wraps between them only, and a
  /// status or a problem between its words, each word whole (a name in it never wraps at its
  /// hyphen). Each step's model and effort are as they resolve
  /// ("claude-opus-5.5 · high (default)"). Its links are an icon button, named for what
  /// activating the step does, and its issue and pull request by number. Drawn again, the
  /// control that had the focus has it again, without scrolling. Drawn only while the table
  /// shows (#2332): otherwise it is drawn as it shows again (setView).
  function drawTable(st) {
    st.tableDue = st.view !== "table";
    if (st.tableDue) return;
    const nodes = st.graph.nodes;
    const live = nodes.some((n) => n.status);
    const checked = st.problems.size > 0;
    const marked = nodes.some((n) => markOf(st.opts.marks, n.id));
    const action = st.opts.onActivate ? st.opts.actionLabel ?? "Show it" : null;
    const models = nodes.map((n) => modelParts(n));
    const modeled = models.some((m) => m.length > 0);
    const heads = ["Step", "Kind", "Runs on", "Depends on", ...(modeled ? ["Model"] : []), "Checks",
      ...(marked ? ["Suggested"] : []),
      ...(live ? ["Status"] : []), ...(checked ? ["Problems"] : []), ...(action || live ? ["Links"] : [])];
    const kept = tableFocus(st);
    const rows = nodes.map((n, i) => {
      const named = action && `${action}: step ${n.id}`;
      const go = named ? html("button", { type: "button", class: "btn small pg-go", "aria-label": named, title: named }, goIcon()) : null;
      go?.addEventListener("click", () => st.opts.onActivate(n));
      const links = linksOf(n).map((l) => outLink(l.href, l.short, `${l.short}: ${[l.whose, l.words].filter(Boolean).join(", ")}`, false));
      const mark = markOf(st.opts.marks, n.id);
      const problems = (st.problems.get(n.id) ?? []).map((p) => `${p.error ? "Error" : "Warning"}: ${p.message}`).join(" ");
      const cells = [
        html("th", { scope: "row", class: "pg-step-cell mono", text: n.id }),
        html("td", { class: "pg-whole", text: KINDS[n.kind] ?? KINDS.model }),
        html("td", { class: "pg-whole mono", text: n.target || "—" }),
        html("td", {}, ...dependsOn(n)),
        modeled ? html("td", {}, ...wholes(models[i], " · ")) : null,
        html("td", {}, ...wholes(n.checks)),
        marked ? html("td", { text: mark ? MARKS[mark].short : "—" }) : null,
        live ? html("td", { class: "pg-said" }, ...wordsWhole(statusText(n, st.now) || "—")) : null,
        checked ? html("td", { class: "pg-said" }, ...wordsWhole(problems || "—")) : null,
        action || live ? html("td", {}, html("div", { class: "pg-links" }, go, ...links)) : null,
      ];
      return html("tr", { "data-step": n.id }, ...cells);
    });
    st.tableBox.replaceChildren(html("table", { class: "pg-table" },
      html("caption", { class: "visually-hidden", id: `${st.id}-table`, text: st.opts.label ?? "The plan's steps" }),
      html("thead", {}, html("tr", {}, ...heads.map((h) => html("th", { scope: "col", class: h === "Step" ? "pg-step-cell" : null, text: h })))),
      html("tbody", {}, ...rows)));
    if (!kept) return;
    const row = [...st.tableBox.querySelectorAll("tbody tr")].find((r) => r.getAttribute("data-step") === kept.step);
    // Back where it was, or on the table's box if it is gone: an update never moves the view.
    const again = row ? [...row.querySelectorAll("button, a")][kept.at] : null;
    (again ?? st.tableBox).focus({ preventScroll: true });
  }

  /// What the lines, statuses and marks mean: in full in How to read this, and the arrows and
  /// the statuses in short under the toolbar. A plan with a fan-in has its solid arrows that
  /// join in one step in them too.
  function drawLegend(st) {
    const line = (kind) => svg("svg", { viewBox: "0 0 28 10", "aria-hidden": "true" },
      svg("line", { x1: 1, y1: 5, x2: 27, y2: 5, class: `pg-edge pg-edge-${kind}` }));
    // Two solid arrows that join in one: a fan-in.
    const joined = () => svg("svg", { viewBox: "0 0 28 10", "aria-hidden": "true" },
      svg("path", { d: "M1 1 L14 5 M1 9 L14 5 L27 5", class: "pg-edge pg-edge-apply" }));
    const icon = (s) => svg("svg", { class: "pg-icon", "data-status": s, viewBox: "0 0 12 12", "aria-hidden": "true" }, svg("path", { d: ICONS[s] }));
    const nodes = st.graph.nodes;
    const statuses = Object.keys(STATUSES).filter((s) => nodes.some((n) => n.status === s));
    const marks = Object.keys(MARKS).filter((m) => nodes.some((n) => markOf(st.opts.marks, n.id) === m));
    const implied = st.laid.implied.length > 0;
    const fanIns = st.laid.fanIns;
    st.legend.replaceChildren(...[
      html("li", {}, line("apply"), "Solid arrow: builds on the work of the step it comes from (apply)"),
      fanIns ? html("li", {}, joined(), "Solid arrows into one step: a fan-in, which joins the work of the steps they come from (apply=a,b)") : null,
      html("li", {}, line("after"), "Dotted arrow: runs after the step it comes from"),
      implied ? html("li", {}, line("implied"), "Dashed arrow: an implied dependency, which a path of other arrows already makes it wait for") : null,
      ...statuses.map((s) => html("li", {}, icon(s), STATUSES[s])),
      ...marks.map((m) => html("li", {}, html("span", { class: "pg-swatch", "data-mark": m, "aria-hidden": "true" }), MARKS[m].legend)),
      st.problems.size ? html("li", {}, html("span", { class: "pg-dot pg-dot-problem", "aria-hidden": "true", text: "!" }), "A problem the plan check found") : null,
      st.opts.onConnect ? html("li", {}, html("span", { class: "pg-dot pg-dot-port", "aria-hidden": "true" }), "Drag from a step's handle to another step to make that one run after it") : null,
    ].filter(Boolean));
    st.key.replaceChildren(...[
      html("li", {}, line("apply"), "Builds on its work (apply)"),
      fanIns ? html("li", {}, joined(), "Joins their work (fan-in)") : null,
      html("li", {}, line("after"), "Runs after it"),
      implied ? html("li", {}, line("implied"), "Implied") : null,
      ...statuses.map((s) => html("li", {}, icon(s), STATUSES[s])),
    ].filter(Boolean));
  }

  /// What the view shows, in a few sentences, first in How to read this: its cards (with their
  /// status, once its steps have one), its arrows, its fan-ins and the steps they join, and its
  /// parts, and over a running plan's graph its strip and its Timeline.
  function introOf(st) {
    const live = st.graph.nodes.some((n) => n.status);
    const fanIns = fanInsOf(st.graph).joins.size > 0;
    return [
      `Each step is a card with ${live ? "its status, " : ""}its kind and who runs it.`,
      "A solid arrow goes to a step that builds on another's work, a dotted one to a step that only runs after it; arrows another path already implies are hidden.",
      fanIns ? "Steps that can run at the same time are stacked in one column. A fan-in joins the work of several steps, a solid arrow from each: its card names them, and each of them that runs in parallel with another says which." : "",
      "A plan with several pull requests is shown in parts, one per pull request, each folding to its header.",
      st.graph.run ? "Over the graph, a strip has a segment per step, in its status's color, that goes to the step. The Timeline shows when each step ran, its waits apart from its work, and what the steps not started wait for." : "",
    ].filter(Boolean).join(" ");
  }

  /// Draws `graph` in `box`, or draws it again there: while it shows the same plan (`label`),
  /// the view (graph, table, or a running plan's Timeline), its zoom, the parts opened and
  /// folded and the focused step stay. `opts`: label (the graph's name), caption, problems (the
  /// plan check's, on their steps), onActivate(node) and actionLabel (what activating a step
  /// does), onTimeline(plan) (open an earlier plan's Timeline), selected (the step marked as
  /// chosen), onConnect(from, to) (each step gets a handle
  /// to drag an arrow from to another step), marks ({step: "added" | "removed" | "changed"}:
  /// the changes a model suggests, marked on their steps in words and in the legend), and now
  /// (the time in ms the cards say how long things have gone on as of; by default the page's
  /// clock, read as it draws and again every so often while a card or the Timeline says how
  /// long something has gone on).
  function show(box, graph, opts = {}) {
    let st = shown.get(box);
    if (!st || !box.contains(st.root)) {
      st = frame(box);
      shown.set(box, st);
    }
    // Another plan in its place starts with its parts as the layout opens them.
    if (st.label !== (opts.label ?? null)) {
      st.label = opts.label ?? null;
      st.open = new Map();
      st.expandAll = false;
      st.showEvery = false;
      st.hover = null;
      st.tipHover = null;
      st.tipGone = null;
    }
    st.opts = opts;
    st.graph = graph;
    st.problems = new Map();
    for (const p of opts.problems ?? []) if (p.step) (st.problems.get(p.step) ?? st.problems.set(p.step, []).get(p.step)).push(p);
    st.caption.textContent = opts.caption ?? "";
    st.caption.hidden = !opts.caption;
    st.intro.textContent = introOf(st);
    offerViews(st);
    draw(st);
    drawTable(st);
    drawLegend(st);
    // The Timeline is drawn only while it shows, and kept up to date then.
    if (st.view === "timeline") {
      drawTimeline(st);
      keepTime(st);
    }
    st.setView(st.view, false);
    return st.laid;
  }

  /// Lays the graph in `box` out again for its view, at 100%, and fits its legend in short
  /// (after the dialog it is in opens).
  const fitShown = (box) => {
    const st = shown.get(box);
    if (!st?.laid) return;
    st.zoom = ZOOMS[0];
    draw(st);
    fitKey(st);
  };

  /// Focuses the first step of the graph in `box` (its first part's header when every part is
  /// folded), or the chosen view's switch while the table or the Timeline shows; whether there
  /// was one.
  const focusFirst = (box) => {
    const st = shown.get(box);
    const first = st?.view === "graph"
      ? st.nodesG?.querySelector(".pg-node") ?? st.nodesG?.querySelector(".pg-part-toggle") ?? null
      : st?.switch.querySelector('[aria-checked="true"]') ?? null;
    first?.focus();
    return Boolean(first);
  };

  return {
    KINDS, STATUSES, MARKS, ZOOMS, fromText, fromPlan, fromSteps, fromTasks, liveStatus, layout, measure, statusText,
    show, fit: fitShown, focusFirst, patch,
  };
})();
