// The Plans view's graph (issue #1499): every plan running, waiting or paused here, and each
// that ended in the last day, as one graph, with the chains their waits make, what holds each
// and which peers run their steps. Worked out from the page's state with no DOM: the Plans
// view draws it, and works it out again as the state changes, as the plan cards in Tasks do.
// - Each plan is a node: its title and the issue it is for, its steps by status for its
//   progress strip, its running steps with the peers they run on, when it started or when it
//   ended and how, and its wait: lines.
// - Plan B gets an arrow from plan A for each of its wait: lines on an issue A works on (one
//   its steps name with issue= or are tracked on, or its run's, from track:) or on A itself,
//   or the run that resumes A; the arrow says what B waits for, as its card in Tasks words it
//   ("#1399 to merge"). A plan that waits for two issues gets two arrows.
// - A wait no plan will meet is a node of its own, with an arrow to each plan it holds,
//   flagged as holding their chain: an open issue no running, waiting or paused plan works on
//   (one whose plan failed, was cancelled, or ended while the issue stayed open too), one
//   closed as not planned, or a plan that failed or was cancelled.
// - Plans joined by arrows make a chain, each plan after those it waits for.
// - The squad's peers, each with the plan steps it runs now, its free slots and this agent's
//   tasks in its queue, next first; a peer offline (on standby) and a squad's member that isn't
//   connected say they are offline, and a peer whose machine runs as many tasks as its task
//   budget allows is full (#2332).
// - Each plan's priority, and what moves by hand within its priority (#1839): a plan waiting to
//   start, among the plans waiting at its priority, and a step that waits for room, among those
//   waiting where it does (the boss's line for its squad or peer, or its peer's queue).
// It reads a plan's family with ui/plan-family.js, its steps' statuses as the plan view's cards
// show them (ui/plan-graph.js), and its priority and its steps' places in line with
// ui/plan-priority.js, so the page loads it after those.
"use strict";

const plansGraph = (() => {
  /// How long an ended plan stays in the graph, in ms.
  const DAY = 24 * 60 * 60 * 1000;
  /// The statuses a plan's steps are counted by, in this order (any other after them), on a page
  /// without the one set (ui/app/12-status.js), whose order is worst first.
  const STATUSES = ["done", "running", "paused", "waiting", "failed", "skipped", "cancelled", "resumed"];
  /// The states of a wait: line that still holds its plan: it waits, or waits for its owner.
  const HOLDING = new Set(["waiting", "blocked"]);
  /// How the agent starts the words of a wait that holds its plan for its owner.
  const FOR_YOU = "Waiting for you: ";
  /// The most characters of a step's task a plan's title takes when nothing else names it.
  const TITLE_CHARS = 80;

  /// Whether step task `t` hasn't ended.
  const going = (t) => t.status === "running" || t.status === "waiting";

  /// Whether a plan that ended `how` met what waits for it.
  const endedWell = (how) => how === "merged" || how === "done";

  /// The repository of a GitHub issue's or pull request's link, in lower case, if it names one.
  function repoOf(url) {
    const m = /^https?:\/\/[^/]+\/([^/]+\/[^/]+)\/(?:issues|pull)\/\d+/.exec(String(url ?? ""));
    return m ? m[1].toLowerCase() : null;
  }

  /// What the value of a wait: line names: { plan } for "plan N", { repo, number } for "#N"
  /// (repo null) or "owner/repo#N"; null for anything else.
  function named(text) {
    const s = String(text ?? "").trim();
    const plan = /^plan\s+(\d+)$/i.exec(s);
    if (plan) return { plan: Number(plan[1]) };
    const issue = /^(?:([^\s#/]+\/[^\s#/]+))?#(\d+)$/.exec(s);
    return issue ? { repo: issue[1] ? issue[1].toLowerCase() : null, number: Number(issue[2]) } : null;
  }

  /// The peer step task `t` runs or ran on: its card's, else its target's (`peer:folder`);
  /// none for a step no peer runs (Microsoft 365, availability) or a squad's no member has yet.
  function peerOf(t) {
    if (t.workiq || t.availability) return null;
    const who = t.card?.peer || String(t.target ?? "").split(":")[0];
    return who && !who.startsWith("#") ? who.replace(/^@/, "") : null;
  }

  /// The first line of the first of `steps`' tasks with words in it, as a plan's title when
  /// nothing else names it: TITLE_CHARS at most, ending with "…" when cut.
  function firstLine(steps) {
    for (const t of steps) {
      const line = String(t.prompt ?? t.title ?? "").split("\n").map((l) => l.trim()).find(Boolean);
      if (!line) continue;
      const chars = [...line.replace(/\s+/g, " ")];
      return chars.length > TITLE_CHARS ? `${chars.slice(0, TITLE_CHARS - 1).join("")}…` : chars.join("");
    }
    return "";
  }

  /// Plan `steps`' wait: lines in order (plan_run.waits: its wait: lines, then the waits its
  /// owner added), each { wait, state, text, open, by }, with any its cards still wait for
  /// (paused.waits) that plan_run doesn't list, as an older agent's don't.
  function waitLines(steps) {
    const lines = (steps.find((t) => t.plan_run?.waits?.length)?.plan_run.waits ?? []).map((w) => ({
      wait: String(w.wait ?? ""),
      state: String(w.state ?? "waiting"),
      text: String(w.text ?? ""),
      open: typeof w.open === "boolean" ? w.open : null,
      by: Number.isFinite(w.by?.plan) ? w.by.plan : null,
      // Why it ended before the plan it was for did (#4172).
      ...(w.why ? { why: String(w.why) } : {}),
    }));
    for (const w of steps.find((t) => t.paused?.waits?.length)?.paused.waits ?? []) {
      if (lines.some((l) => l.wait === String(w.wait))) continue;
      lines.push({ wait: String(w.wait ?? ""), state: w.blocked ? "blocked" : "waiting", text: String(w.text ?? ""), open: null, by: null });
    }
    return lines.filter((l) => l.wait);
  }

  /// How plan `p` (planFamilies's) ended, from its steps: "resumed" when a later run took it
  /// up, "cancelled", "failed" (a step failed or was skipped, or its pull request was closed
  /// without being merged), "merged" (its pull requests merged) or "done".
  function endedHow(p) {
    const steps = p.steps;
    if (p.children.length) return "resumed";
    if (steps.some((t) => t.status === "cancelled")) return "cancelled";
    if (steps.some((t) => t.status === "failed" || t.status === "skipped" || t.card?.pull?.state === "closed")) return "failed";
    return steps.some((t) => t.pull_request) ? "merged" : "done";
  }

  /// Plan `p` (planFamilies's: its steps' tasks, in plan order, and the runs that resume it)
  /// as its node shows it, and the issues it works on; `runs` are the saved runs, which name
  /// an ended plan whose steps don't say what it is about, and `peers` the connected peers,
  /// whose queues say where its steps wait for a slot.
  function planOf(p, runs, peers) {
    const steps = p.steps;
    const run = (key) => steps.map((t) => t.plan_run?.[key]).find((v) => v != null && v !== "");
    const live = steps.some(going);
    // Once one of its steps has started, or asks a person to approve it, it runs.
    const started = steps.some((t) => t.status !== "waiting" || t.approval_wait);
    const pause = live ? steps.find((t) => t.paused?.plan)?.paused.plan ?? null : null;
    const statuses = steps.map((t) => planFamilyStatus(t, p, planGraph.liveStatus));
    // Worst first, as every roll-up of statuses (ui/app/12-status.js; any other after them).
    const known = typeof statusSet === "function" ? statusSet().map((s) => s.key) : STATUSES;
    const order = [...known, ...new Set(statuses.filter((s) => !known.includes(s)))];
    const finished = steps.map((t) => t.finished_ms).filter(Number.isFinite);
    const startedAt = steps.map((t) => t.started_ms).filter(Number.isFinite);
    const lead = steps.find((t) => t.for_peer)?.for_peer ?? null;
    const runId = steps.find((t) => t.run)?.run ?? null;
    const saved = runId ? runs.find((r) => r.id === runId)?.title : null;
    const own = steps.find((t) => t.shape?.named_issue && t.issue)?.issue ?? null;
    const record = steps.find((t) => t.plan_issue)?.plan_issue ?? null;
    // The P0 issue the boss drafted it from (#1879, Fix main first), when no step names its own.
    const p0 = run("p0_issue");
    const fixes = p0 ? { number: p0.issue, url: p0.url } : null;
    const works = [];
    for (const issue of steps.flatMap((t) => [t.issue, t.plan_issue])) {
      // A wait names a GitHub issue: a run's work item in Azure Boards (#1891) is none.
      if (!Number.isFinite(issue?.number) || planText.isWorkItem(issue)) continue;
      const repo = repoOf(issue.url);
      if (!works.some((w) => w.number === issue.number && w.repo === repo)) works.push({ number: issue.number, repo });
    }
    const how = live ? null : endedHow(p);
    const node = {
      type: "plan",
      key: `plan:${p.id}`,
      id: p.id,
      title: run("title") || saved || (lead ? `Team run for ${lead}'s team step` : firstLine(steps)),
      issue: own ?? fixes ?? record,
      state: !live ? "ended" : pause ? "paused" : started ? "running" : "waiting",
      live,
      paused: pause,
      lead,
      resumes: p.parent ?? null,
      startedMs: run("started_ms") ?? (startedAt.length ? Math.min(...startedAt) : null),
      endedMs: live ? null : run("ended_ms") ?? (finished.length ? Math.max(...finished) : null),
      ended: how ? { how, resumedIn: how === "resumed" ? p.children.at(-1) : null } : null,
      total: steps.length,
      steps: steps.map((t, i) => ({ step: t.step, task: t.id, status: statuses[i] })),
      counts: order.map((status) => ({ status, count: statuses.filter((s) => s === status).length })).filter((c) => c.count),
      running: steps.filter((_, i) => statuses[i] === "running").map((t) => ({
        step: t.step,
        task: t.id,
        peer: peerOf(t),
        since: t.card?.started_ms ?? t.started_ms ?? null,
        doing: t.progress?.text || null,
      })),
      waits: waitLines(steps).map((w) => ({ ...w, label: labelOf(w, null), from: [], hold: null })),
      holding: [],
      after: [],
      heldBy: [],
      chain: null,
      priority: planPriorityOf(steps),
      waitingToStart: false,
      queued: [],
      moves: [],
    };
    node.holding = live ? node.waits.filter((w) => HOLDING.has(w.state)).map((w) => w.wait) : [];
    // None of its steps started and its waits hold it: it waits to start (#1839).
    node.waitingToStart = live && !started && !lead && node.holding.length > 0;
    // Its steps that wait for room, each with where and its place (#1839).
    node.queued = live && !lead ? steps.flatMap((t) => {
      const spot = stepInLine(t, peers);
      return spot ? [{ step: t.step, task: t.id, ...spot, text: stepInLineText(spot), raisedText: stepRaisedText(spot), moves: [] }] : [];
    }) : [];
    // Its bare #N waits are in the plans' tracker repository, where its own record is.
    return { node, works, repo: repoOf(record?.url) };
  }

  /// The plans of `plans` (by id: { node, works, repo }) that work on what wait `w` of plan
  /// `b` waits for: for "plan N", the newest run of N's family (`families`), the one that goes
  /// on with it; for an issue, each plan whose steps work on it or whose run is tracked on it.
  /// When none of them runs, the plan the agent says works on it (`by`), if it runs.
  function workersOf(w, b, plans, families) {
    const what = named(w.wait);
    const found = [];
    if (what?.plan != null) {
      let id = what.plan;
      for (const seen = new Set([id]); ;) {
        const next = families.get(id)?.children.at(-1);
        if (next == null || seen.has(next)) break;
        seen.add(next);
        id = next;
      }
      if (plans.has(id)) found.push(plans.get(id));
    } else if (what) {
      const repo = what.repo ?? b.repo;
      for (const p of plans.values()) {
        if (p.works.some((i) => i.number === what.number && (!repo || !i.repo || i.repo === repo))) found.push(p);
      }
    }
    const by = w.by != null ? plans.get(w.by) : null;
    if (by?.node.live && !found.some((p) => p.node.live) && !found.includes(by)) found.push(by);
    return found.filter((p) => p.node.id !== b.node.id).map((p) => p.node);
  }

  /// What plan `from` (none: a wait no plan will meet) gives wait `w`, as an arrow's label:
  /// what the plan waits for, as its card in Tasks says it without the title: "#1399 to merge",
  /// "plan 752 to finish and merge its pull requests", or, when a later run goes on with that
  /// plan, "plan 752, resumed as plan 760, to finish and merge its pull requests".
  function labelOf(w, from) {
    const what = named(w.wait);
    if (what?.plan == null) return `${w.wait} to merge`;
    const resumed = from && from.id !== what.plan ? `, resumed as plan ${from.id},` : "";
    return `${w.wait}${resumed} to finish and merge its pull requests`;
  }

  /// What the node of wait `w`, which no plan will meet, says (`why`: "no-plan", "blocked",
  /// "failed" or "cancelled"): "#1398: open, and no plan works on it"; for one that holds its
  /// plan for its owner, the agent's words for it ("#1455 (Old idea) was closed as not
  /// planned"); "plan 650: failed, and no run resumes it".
  function holdText(w, why) {
    if (why === "blocked") {
      const said = w.text.startsWith(FOR_YOU) ? w.text.slice(FOR_YOU.length) : w.text;
      return said || `${w.wait}: it waits for you`;
    }
    if (why === "failed" || why === "cancelled") return `${w.wait}: ${why}, and no run resumes it`;
    return `${w.wait}: ${w.open === true ? "open, and " : ""}no plan works on it`;
  }

  /// Chain `members` (nodes) in order: each after the nodes whose arrows (of `arrows`) go to
  /// it, the oldest plan first of those that can come next, a wait no plan will meet just
  /// before the first plan it holds. Should waits go round in a ring, the oldest left breaks it.
  function ordered(members, arrows) {
    const rank = (n) => (n.type === "plan" ? n.id : Math.min(...n.holds) - 0.5);
    const first = (a, b) => rank(a) - rank(b) || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
    const left = new Map(members.map((n) => [n.key, 0]));
    const out = new Map(members.map((n) => [n.key, []]));
    for (const a of arrows) {
      if (!left.has(a.to)) continue;
      left.set(a.to, left.get(a.to) + 1);
      out.get(a.from).push(a.to);
    }
    const order = [];
    const placed = new Set();
    while (order.length < members.length) {
      const open = members.filter((n) => !placed.has(n.key));
      const free = open.filter((n) => left.get(n.key) === 0);
      const next = [...(free.length ? free : open)].sort(first)[0];
      placed.add(next.key);
      order.push(next);
      for (const to of out.get(next.key)) left.set(to, left.get(to) - 1);
    }
    return order;
  }

  /// The Plans view's graph of the page's `state` (`tasks`, `runLinks`, `runs`, `peers`, `squads`
  /// and `trusted`, as GET /api/state, GET /api/runs and the live messages give them), as of `now`
  /// (ms):
  /// - `nodes`, chain by chain, each chain's in order (see ordered): a plan's (`type` "plan")
  ///   for each plan running, waiting or paused, and each that ended in the last day:
  ///   - `key` ("plan:752"), `id`, `title` (what it is about), `issue` ({ number, url }: the
  ///     one its steps name with issue=, else its run's), `lead` (the peer whose team step it
  ///     runs, for a team run this agent leads) and `resumes` (the plan whose run it resumes);
  ///   - `state`: "running" (one of its steps started), "waiting", "paused" (`paused`: who
  ///     paused it and when, { by, at_ms }) or "ended", and `live` (it hasn't ended);
  ///   - `startedMs`, `endedMs` and `ended`: { how, resumedIn }, `how` being "merged" (its
  ///     pull requests merged), "done", "failed", "cancelled" or "resumed" (in plan
  ///     `resumedIn`);
  ///   - its progress: `total`, `steps` ({ step, task, status } in plan order, each status as
  ///     its card in the plan view shows it) and `counts` ({ status, count } by status, in the
  ///     order of STATUSES);
  ///   - `running`: each running step, { step, task, peer, since, doing }: the peer it runs
  ///     on, since when and what it is doing now;
  ///   - `waits`: its wait: lines in order, { wait, state, text, open, by, label, from, hold }:
  ///     what it waits for ("#1399", "plan 752"), "waiting", "blocked" (it waits for its
  ///     owner), "met" or "dropped" (started without it), the card's words, whether the issue
  ///     is open, the plan the agent says works on it, what it waits for in words (its arrows'
  ///     label), the keys of the plans its arrows come from, and the key of its node if no plan
  ///     will meet it;
  ///   - `holding`: the waits that still hold it, which Start now drops;
  ///   - `after`: the keys of the nodes its arrows come from, in wait order; `heldBy`: the
  ///     keys of the waits no plan will meet that hold it, directly or through the plans it
  ///     waits for; `chain`: its chain's index;
  ///   - `priority` ("urgent", "high", "normal" or "low", #1839); `waitingToStart` (none of its
  ///     steps started and its waits hold it) and `moves`, the ways it moves by hand among the
  ///     plans waiting at its priority ("up", "down", "top"; none when it waits alone there: the
  ///     agent says which of them goes first);
  ///   - `queued`: each of its steps that waits for room, { step, task, where ("line": the boss's
  ///     line, "peer": a peer's queue for a slot), place, of (the squad or peer it waits for, or
  ///     the peer it is queued at), peer, ranked, priority, raised, asNormal, text, raisedText,
  ///     moves }: its place in words ("2nd in line on belton-devbox", and ", which ranks it as
  ///     normal among other bosses' tasks" when the peer does, `asNormal`) and whether it moved up
  ///     for waiting long, and the ways it moves among those waiting where it does at its
  ///     priority, next first (none on an older peer, which starts its queue first in, first out).
  ///   A wait no plan will meet is a node (`type` "hold") of its own: `key` ("wait:#1398"),
  ///   `wait`, `why` ("no-plan", "blocked", "failed" or "cancelled"), `text` (what it says:
  ///   "#1398: open, and no plan works on it"), `open`, `plans` (the plans here that work or
  ///   worked on what it waits for), `holds` (the plans it holds), `held` (those and the plans
  ///   that wait for them), `flagged` (always: it holds its chain), `after` and `chain`.
  /// - `arrows`, chain by chain, by the node they go to, in its wait order: { from, to (node
  ///   keys), wait, label, text, state (the wait's), flagged (from a wait no plan will meet),
  ///   chain }. A met wait keeps its arrow from the plan that met it; a dropped one has none,
  ///   nor has one that ended before the plan it was for did (`why`), even once that plan ends.
  /// - `chains`: each chain's node keys, in order: the chains with a plan that hasn't ended
  ///   first, then by their oldest plan.
  /// - `peers`: each of the squad's peers (`peers`), { id, name, machine, steps, slots, running,
  ///   queued, free, paused, offline, full, queue }: the plan steps it runs now ({ plan, step,
  ///   task }), its task slots, how many tasks it runs and has queued, its free slots (when it
  ///   says its load; none while its machine is full), whether it is paused, why it is offline
  ///   (#2332: "yours", on standby at your request; "standby", on standby otherwise;
  ///   "disconnected", a squad's member that isn't connected; null while it is online, and it is
  ///   never paused then), whether its machine runs as many tasks as its budget allows ({ running,
  ///   budget }, as its own report says, else another connected peer's on that machine, as
  ///   placement reads them; null otherwise), and this agent's tasks in its queue for a slot
  ///   (#1839), { ranked, tasks: { place, plan, step, task, priority, text } next first }, or null
  ///   when the agent doesn't say: an older peer (not `ranked`) starts its queue first in, first
  ///   out, and its places count only this agent's tasks. The connected peers come first, in their
  ///   order, then the members of the squads (`squads`, the built-in #any's being every peer on
  ///   the allowlist) that aren't connected, in the order the squads list them.
  function of(state, { now = Date.now() } = {}) {
    const families = planFamilies(state?.tasks ?? [], state?.runLinks ?? []);
    const runs = state?.runs ?? [];
    const peerList = state?.peers ?? [];
    const plans = new Map([...families.values()].sort((a, b) => a.id - b.id).map((p) => [p.id, planOf(p, runs, peerList)]));
    const shown = [...plans.values()].filter(({ node: n }) => n.live || (n.endedMs != null && now - n.endedMs <= DAY));
    const isShown = new Set(shown.map((p) => p.node.id));
    const holds = new Map();
    const arrows = [];
    const hold = (w, why, workers, b) => {
      const key = `wait:${w.wait}`;
      let h = holds.get(key);
      if (!h) {
        h = { type: "hold", key, wait: w.wait, why, text: holdText(w, why), open: w.open, plans: [], holds: [], held: [], flagged: true, after: [], chain: null };
        holds.set(key, h);
      } else if (why === "blocked" && h.why !== "blocked") {
        Object.assign(h, { why, text: holdText(w, why) });
      }
      for (const p of workers) if (!h.plans.includes(p.id)) h.plans.push(p.id);
      if (!h.holds.includes(b.id)) h.holds.push(b.id);
      return h;
    };
    for (const b of shown) {
      for (const w of b.node.waits) {
        if (w.state === "dropped" || (!b.node.live && w.state !== "met")) continue;
        const workers = workersOf(w, b, plans, families);
        let from = [];
        let held = null;
        if (w.state === "met") {
          from = w.why ? [] : workers.filter((p) => isShown.has(p.id) && endedWell(p.ended?.how));
        } else if (w.state === "blocked") {
          held = hold(w, "blocked", workers, b.node);
        } else if (workers.some((p) => p.live)) {
          from = workers.filter((p) => p.live);
        } else if (named(w.wait)?.plan != null) {
          // The plan it waits for ended: met once its pull requests merged, never otherwise.
          const [p] = workers;
          if (p && endedWell(p.ended?.how)) from = isShown.has(p.id) ? [p] : [];
          else if (p) held = hold(w, p.ended?.how === "cancelled" ? "cancelled" : "failed", workers, b.node);
        } else {
          held = hold(w, "no-plan", workers, b.node);
        }
        w.label = labelOf(w, from[0] ?? null);
        w.from = from.map((p) => p.key);
        w.hold = held?.key ?? null;
        const arrow = (source) => arrows.push({
          from: source.key, to: b.node.key, wait: w.wait, label: w.label, text: w.text, state: w.state,
          flagged: source.type === "hold", chain: null, seq: arrows.length,
        });
        for (const p of from) arrow(p);
        if (held) arrow(held);
      }
    }

    // Chains: the nodes joined by arrows, each in order.
    const all = [...shown.map((p) => p.node), ...holds.values()];
    const root = new Map(all.map((n) => [n.key, n.key]));
    const find = (key) => {
      let k = key;
      while (root.get(k) !== k) k = root.get(k);
      return k;
    };
    for (const a of arrows) root.set(find(a.from), find(a.to));
    const groups = new Map();
    for (const n of all) {
      const k = find(n.key);
      if (!groups.has(k)) groups.set(k, []);
      groups.get(k).push(n);
    }
    const chains = [...groups.values()].map((members) => ({
      members,
      live: members.some((n) => n.type === "hold" || n.live),
      oldest: Math.min(...members.filter((n) => n.type === "plan").map((n) => n.id)),
    })).sort((a, b) => Number(b.live) - Number(a.live) || a.oldest - b.oldest)
      .map(({ members }) => ordered(members, arrows));
    const nodes = chains.flat();
    const at = new Map(nodes.map((n, i) => [n.key, i]));
    chains.forEach((chain, i) => {
      for (const n of chain) n.chain = i;
    });
    arrows.sort((a, b) => at.get(a.to) - at.get(b.to) || a.seq - b.seq);
    for (const a of arrows) {
      delete a.seq;
      a.chain = nodes[at.get(a.to)].chain;
      const to = nodes[at.get(a.to)];
      if (!to.after.includes(a.from)) to.after.push(a.from);
    }

    // What each wait no plan will meet holds: its plans, and those that wait for them.
    const byKey = new Map(nodes.map((n) => [n.key, n]));
    for (const h of holds.values()) {
      const held = new Set();
      const queue = h.holds.map((id) => `plan:${id}`);
      while (queue.length) {
        const key = queue.shift();
        if (held.has(key)) continue;
        held.add(key);
        for (const a of arrows) if (a.from === key && HOLDING.has(a.state)) queue.push(a.to);
      }
      const keys = [...held].sort((x, y) => at.get(x) - at.get(y));
      h.held = keys.map((key) => byKey.get(key).id);
      for (const key of keys) byKey.get(key).heldBy.push(h.key);
    }

    const running = nodes.filter((n) => n.type === "plan" && n.live)
      .flatMap((n) => n.running.map((r) => ({ plan: n.id, step: r.step, task: r.task, peer: r.peer })));
    movesOf(nodes.filter((n) => n.type === "plan" && n.live), peerList);
    const count = (n) => (Number.isFinite(n) ? n : null);
    const stepsOn = (name) => running.filter((r) => r.peer === name).map(({ plan, step, task }) => ({ plan, step, task }));
    const peers = peerList.map((p) => {
      const load = p.load ?? null;
      const [slots, busy] = [count(load?.slots), count(load?.running)];
      const report = p.availability?.pause;
      // On standby it is offline (#2332), and the report says whose: yours, or its owner's.
      const offline = p.availability?.standby ? (report === "at_your_request" ? "yours" : "standby") : null;
      const full = budgetFull(p, peerList);
      return {
        id: p.id ?? null,
        name: p.name,
        machine: p.machine?.id ?? null,
        steps: stepsOn(p.name),
        slots,
        running: busy,
        queued: count(load?.queued),
        free: slots == null ? null : full ? 0 : Math.max(0, slots - (busy ?? 0)),
        paused: !offline && Boolean(p.paused || (report != null ? report !== "online" : load?.paused)),
        offline,
        full,
        queue: queueOf(p),
      };
    });
    // The squads' members that aren't connected are offline (#2332), with the plan steps still
    // said to run on them.
    for (const member of (state?.squads ?? []).flatMap((s) => s.members ?? [])) {
      const name = member?.name;
      if (!name || peers.some((p) => p.name === name)) continue;
      peers.push({
        id: (state?.trusted ?? []).find((t) => t.name === name)?.id ?? null,
        name,
        machine: null,
        steps: stepsOn(name),
        slots: null,
        running: null,
        queued: null,
        free: null,
        paused: false,
        offline: "disconnected",
        full: null,
        queue: null,
      });
    }
    return { now, nodes, arrows, chains: chains.map((chain) => chain.map((n) => n.key)), peers };
  }

  /// Whether peer `p`'s machine runs as many tasks as its task budget allows (#2266), as its own
  /// last report says, else another of `peers` on that machine (one agent's report of their
  /// machine can lag behind another's), as the boss's placement reads them: { running, budget },
  /// or null (a machine with no budget, or one an older peer doesn't report, is never full).
  function budgetFull(p, peers) {
    const id = p.machine?.id;
    if (id == null) return null;
    for (const q of [p, ...peers]) {
      const m = q.machine;
      if (m?.id !== id || !Number.isFinite(m.task_budget) || !Number.isFinite(m.tasks_running)) continue;
      if (m.tasks_running >= m.task_budget) return { running: m.tasks_running, budget: m.task_budget };
    }
    return null;
  }

  /// Peer `p`'s queue as the agent says it (its `queue`), or null when it doesn't: whether it
  /// starts it by rank, and this agent's tasks in it, next first, each with its place, the plan
  /// step it is (or the task, `task`, of one that isn't a plan's) and the priority it waits at,
  /// and what the peer's card says of it ("plan 668: graph · 2nd in line · urgent", with ",
  /// ranked as normal among other bosses' tasks" when the peer ranks it so).
  function queueOf(p) {
    if (!p.queue) return null;
    const ranked = Boolean(p.queue.ranked);
    const tasks = (p.queue.tasks ?? []).filter((q) => Number.isFinite(q.place)).map((q) => {
      const [plan, step] = [q.origin?.plan ?? null, q.origin?.step ?? null];
      const priority = planPriorityLevel(q.rank?.priority).value;
      const what = plan != null && step != null ? `plan ${plan}: ${step}` : q.origin?.task != null ? `task #${q.origin.task}` : "a task";
      const place = ranked ? `${lineOrdinal(q.place)} in line` : `${lineOrdinal(q.place)} of yours`;
      const ranks = priority === "normal" ? "" : ` · ${priority}${q.as_normal ? `, ranked as ${PEER_AS_NORMAL}` : ""}`;
      return { place: q.place, plan, step, task: q.origin?.task ?? null, priority, text: `${what} · ${place}${ranks}` };
    }).sort((a, b) => a.place - b.place);
    return { ranked, tasks };
  }

  /// What moves by hand within its priority (#1839), the agent being the judge: a plan waiting to
  /// start among the plans waiting at its priority (all ways, while another waits there: which
  /// goes first is the agent's), and a step that waits for room among the steps waiting where it
  /// does at its priority, next first: in the boss's line, those waiting for the same squad or
  /// peer; in a peer's queue (one that starts it by rank), this agent's plan steps queued there.
  /// The first one doesn't move up or to the top, nor the last down; a step alone, or queued at
  /// an older peer, doesn't move. `live` are the plans' nodes that haven't ended, `peers` the
  /// connected peers with their queues.
  function movesOf(live, peers) {
    for (const n of live) {
      const others = live.some((m) => m !== n && m.waitingToStart && m.priority === n.priority);
      n.moves = n.waitingToStart && others ? ["up", "down", "top"] : [];
    }
    const groups = new Map();
    const join = (key, member) => (groups.get(key) ?? groups.set(key, []).get(key)).push(member);
    const queued = new Map();
    for (const n of live) {
      for (const q of n.queued) {
        queued.set(`${n.id}\u0000${q.step}`, q);
        if (q.where === "line") join(`line\u0000${q.of}\u0000${q.priority}`, { q, place: q.place, order: q.task });
      }
    }
    const ids = new Set(live.map((n) => n.id));
    for (const p of peers) {
      if (!p.queue?.ranked) continue;
      for (const e of p.queue.tasks ?? []) {
        const [plan, step] = [e.origin?.plan, e.origin?.step];
        if (plan == null || step == null || !ids.has(plan) || !Number.isFinite(e.place)) continue;
        const q = queued.get(`${plan}\u0000${step}`);
        const own = q?.where === "peer" && q.of === p.name ? q : null;
        join(`peer\u0000${p.name}\u0000${planPriorityLevel(e.rank?.priority).value}`, { q: own, place: e.place, order: e.task_id ?? 0 });
      }
    }
    for (const group of groups.values()) {
      group.sort((a, b) => a.place - b.place || a.order - b.order);
      group.forEach(({ q }, i) => {
        if (!q || group.length < 2) return;
        const last = i === group.length - 1;
        q.moves = i === 0 ? ["down"] : last ? ["up", "top"] : ["up", "down", "top"];
      });
    }
  }

  return { DAY, STATUSES, of };
})();
