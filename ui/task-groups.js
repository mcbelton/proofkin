// Proofkin web UI: Tasks grouped by status (#2498, #4602). Each plan family (a plan and the runs
// that resume it, ui/plan-family.js) and each task on its own is one item, in the group its
// newest run says:
// - Needs you: what waits for its owner now (a failed run, a paused step, a held merge that is
//   due, a sign-off or question for the owner, a plan whose start waits for its owner or for stuck
//   work); not a failed step an automatic or queued resume follows while its run goes on (#2961).
// - Running: a step runs now.
// - Waiting: it has started, and waits for something else, a slot for its next step too.
// - Not started: none of its steps has, whether it is queued or waits for other plans, pull
//   requests or its start time.
// - Done, Failed, Cancelled: it ended today, so. The failed ones here wait for no one: an
//   automatic resume of theirs is queued, or a later plan superseded them by doing their work
//   (#2785).
// - Ended before today: the same three, its count saying how many ended each way.
// A group without work isn't shown. One shows its count ("2 of 5" while filters or the find hide
// some) and collapses; what is collapsed is kept per profile in the browser's storage, and Ended
// before today starts collapsed. A group draws a page of its cards, with Show more for the next,
// and a collapsed one draws none until it expands; a live update draws again only the cards whose
// tasks changed, the others staying the same elements (#3184).
//
// The section's toolbar (ui/pane-filter.js) filters by status, kind, the peers and squads the
// work runs on, repository, priority, a pull request and a held merge, and sorts within each
// group; the pane's find bar (ui/pane-find.js) applies on top. Select failed and Clear finished
// (ui/task-clear.js) act on the cards shown, through taskGroupsShown. renderTasks
// (ui/app/25-first-steps.js) draws the list through taskGroupsDraw. The links that go to a card
// (showStep, a plan's links) do so through taskGroupsReveal: it expands the group that holds
// the card, or says over the list, with Clear, that the filters or the find hide it. The pure
// helpers are tested in node (tests/task_groups.test.cjs); the rest uses app.js's helpers ($,
// el, renderTasks).
"use strict";

/** The groups, in the list's order. */
const TASK_GROUPS = [
  { id: "needs", label: "Needs you" },
  { id: "running", label: "Running" },
  { id: "waiting", label: "Waiting" },
  { id: "not-started", label: "Not started" },
  { id: "done", label: "Done" },
  { id: "failed", label: "Failed" },
  { id: "cancelled", label: "Cancelled" },
  { id: "ended-earlier", label: "Ended before today" },
];

/** The groups of the work that ended today, by outcome, and the group of what ended before. */
const TASK_GROUP_OUTCOMES = ["done", "failed", "cancelled"];
const TASK_GROUP_EARLIER = "ended-earlier";

/** The Status choices from before a group was split (#4602), each with the groups that hold its
 * work now: a link or the browser may still name one (paneFilterClean). */
const TASK_GROUPS_RENAMED = { ended: [...TASK_GROUP_OUTCOMES, TASK_GROUP_EARLIER] };

/** The kinds the Kind filter offers. */
const TASK_GROUP_KINDS = [
  { value: "plan", label: "Plans" },
  { value: "task", label: "Single tasks" },
  { value: "chat", label: "Chat questions" },
  { value: "lead", label: "Started by a lead" },
  { value: "inbox", label: "Started by the Inbox" },
  { value: "schedule", label: "Started by a schedule" },
];

/** A task's `via` for each kind that says who started it. */
const TASK_GROUP_VIA = { Develop: "lead", Inbox: "inbox", Schedule: "schedule" };

const TASK_GROUP_PRIORITIES = ["urgent", "high", "normal", "low"];

const taskGroupGoing = (s) => s.status === "running" || s.status === "waiting";

/** Whether step or task `s`, still going, waits for its owner: paused (by its owner, or by its
 * peer), its held merge due, a sign-off or question for the owner, their approval to share
 * knowledge with its peer before it is sent, a merge left to the owner or theirs to make, a pull
 * request step that needs a person, a .proofkin/ change for the owner to approve, or its plan's
 * start held by a blocked wait or stuck work. A held merge is due once
 * its pull request is ready (its progress `waiting` for `merge`) and nothing else holds it, which
 * the server's `state` says (as in mergeHoldDue, #4575). A step that goes on by itself once the
 * peer holding its branch is back (its progress `waiting` for `holder`, #4013) doesn't. */
function taskGroupWaitsForYou(s) {
  if (!taskGroupGoing(s)) return false;
  if (s.paused?.step || s.paused?.plan) return true;
  if (s.paused?.merge && s.progress?.waiting === "merge" && (!s.state || s.state === "needs_you")) return true;
  if (s.status === "waiting" && s.progress?.phase === "peer_paused" && !["holder", "upgrade"].includes(s.progress.waiting)) return true;
  if (s.approval_wait?.kind === "answer" && s.approval_wait.owner) return true;
  // Only before it is sent: a running step's sign-off is its peer's owner's (Status::of_progress).
  if (s.status === "waiting" && s.progress?.waiting === "signoff") return true;
  const p = s.progress ?? {};
  // As the Needs you strip lists them (needsYouTaskWhy); a .proofkin/ change its owner approved
  // is merged in its turn (#3040).
  const left = p.merge_left && !p.owner_merge?.approved;
  if (s.status === "running" && (p.needs || left || p.merge_owner || p.retry || p.waiting === "person")) return true;
  // A .proofkin/ change left to its owner to approve: Merge as owner… on its card (#3040).
  if (s.status === "running" && s.progress?.owner_merge && !s.progress.owner_merge.approved) return true;
  return (s.paused?.waits ?? []).some((w) => w.blocked || w.work?.stuck);
}

/** Whether the run of `steps` is one later plans superseded by finishing every issue it worked
 * on (GET /api/state's `run_superseded` with nothing `left`, #2785, #2975): a failed run that
 * is no longer needed leaves Needs you. One with issues still to do stays. */
function taskGroupNoLongerNeeded(steps) {
  const superseded = typeof state === "object" && state ? state.runSuperseded : null;
  const run = steps.find((s) => s.run)?.run;
  return Boolean(run && superseded?.some((x) => x.id === run && !x.left?.length));
}

/** Whether failed step `s` goes on by itself while its run goes on (#2961): an automatic
 * resume follows it, or its owner queued one. */
function taskGroupRetryFollows(s) {
  return s.retry?.kind === "automatic" || s.retry?.kind === "queued";
}

/** Whether the run of `steps`, which ended, is one this agent resumes by itself: its automatic
 * resume is queued (GET /api/state's `auto_resumes`). */
function taskGroupResumeQueued(steps) {
  const queued = typeof state === "object" && state ? state.autoResumes : null;
  const run = steps.find((s) => s.run)?.run;
  return Boolean(run && queued?.some((x) => x.run === run));
}

/** Whether step or task `s` has started: it is done, its peer has worked on it (`card.ran`, kept
 * while it queues again and once it failed or is cancelled), it waits for a sign-off, or it runs
 * now, not only on its way to its peer (queued for a slot or a folder, held for a peer that is
 * away, or its connection lost). The time it was sent (`card.started_ms`) doesn't say so: a step
 * still queued at its peer has one. Nor does having failed: a step fails unsent when its peer
 * doesn't come back from an upgrade. One saved before `card.ran` was kept has its evidence or
 * pull request. */
function taskGroupStarted(s) {
  if (s.status === "done") return true;
  if (s.status === "skipped") return false;
  if (s.card?.ran || s.card?.attempt || s.redo || s.approval_wait) return true;
  if (s.status === "failed") return Boolean(s.evidence || s.pull);
  const { phase, waiting } = s.progress ?? {};
  return s.status === "running" && !["queued", "peer_paused", "reconnecting"].includes(phase)
    && !["folder", "holder", "upgrade"].includes(waiting);
}

/** The group of the work whose newest run is `steps` (a task: [it]), as if what ended did so
 * today (taskGroupItems tells Ended before today by the time). A failed step that an automatic
 * or queued resume follows doesn't need its owner. `all` are the steps of all its runs: resumed
 * work has started once one of them has, or once it resumes a run Tasks no longer lists. */
function taskGroupOf(steps, all = steps) {
  const going = steps.some(taskGroupGoing);
  const failed = steps.some((s) => s.status === "failed" && !(going && taskGroupRetryFollows(s)));
  const settled = taskGroupNoLongerNeeded(steps) || (!going && taskGroupResumeQueued(steps));
  if ((failed && !settled) || steps.some(taskGroupWaitsForYou)) return "needs";
  if (!going) {
    if (failed) return "failed";
    return steps.every((s) => s.status === "done") ? "done" : "cancelled";
  }
  const shown = (s) => (typeof shownStatus === "function" ? shownStatus(s) : s.status);
  // One whose connection dropped waits for its peer: nothing says it runs now.
  if (steps.some((s) => shown(s) === "running" && s.progress?.phase !== "reconnecting")) return "running";
  const started = all.some(taskGroupStarted)
    || steps.some((s) => s.resumes && !all.some((x) => x.run === s.resumes));
  return started ? "waiting" : "not-started";
}

/** The repository a step or task works in, as its card says: its folder's linked repository,
 * else its pull request's or issue's. */
function taskGroupRepoOf(t) {
  const of = typeof paneFindRepoOf === "function" ? paneFindRepoOf : () => null;
  return t.shape?.repo ?? of(planStepPull(t)?.url) ?? of(t.issue?.url) ?? of(t.plan_issue?.url) ?? null;
}

/** Midnight today, by `now`'s clock. */
function taskGroupToday(now) {
  const day = new Date(now);
  day.setHours(0, 0, 0, 0);
  return day.getTime();
}

/** What Tasks lists of `tasks` (GET /api/state's, oldest first), newest first as the list has
 * always been: a task on its own, or a plan family once, where its newest step is. Each
 * { key, kind, id, task, steps, newest, order, group, outcome, ended_ms, active_ms, kinds,
 * on, repos, priority, has, done, total }: `key` as ui/task-clear.js keys it, `steps` all the
 * family's steps, `newest` its newest run's (a task: [it]), `order` the place of its newest
 * step, `outcome` how it ended (one of TASK_GROUP_OUTCOMES, else null), which is its `group` too
 * unless it ended before today (by `now`). */
function taskGroupItems(tasks, links = [], now = Date.now()) {
  const plans = planFamilies(tasks, links);
  const today = taskGroupToday(now);
  const superseded = typeof state === "object" && state ? state.runSuperseded : null;
  const resumes = typeof state === "object" && state ? state.autoResumes : null;
  // What an item says is worked out again only once its tasks change (#3184): a live update
  // changes one, and the list is drawn again many times a second.
  const was = taskGroupItems.made ?? new Map();
  const made = new Map();
  const same = (a, b) => a.length === b.length && a.every((s, j) => s === b[j]);
  // Whether `steps` are the steps of the plans `ids`, in order, without listing them anew.
  const sameSteps = (steps, ids) => {
    let at = 0;
    for (const id of ids) {
      for (const s of plans.get(id).steps) if (steps[at++] !== s) return false;
    }
    return at === steps.length;
  };
  const kept = (before) => before && before.today === today && before.superseded === superseded
    && before.resumes === resumes;
  // An item kept as it was, at place `order`: the same object while its place is too.
  const keep = (before, order) => {
    const item = before.item.order === order ? before.item : { ...before.item, order };
    made.set(item.key, item === before.item ? before : { ...before, item });
    return item;
  };
  const items = [];
  const seen = new Set();
  for (let i = tasks.length - 1; i >= 0; i -= 1) {
    const t = tasks[i];
    let item;
    if (t.plan == null) {
      const before = was.get(`task:${t.id}`);
      if (kept(before) && before.item.task === t) {
        items.push(keep(before, i));
        continue;
      }
      item = { key: `task:${t.id}`, kind: "task", id: t.id, task: t, steps: [t], newest: [t] };
    } else {
      const root = plans.get(t.plan).root;
      if (seen.has(root)) continue;
      seen.add(root);
      const before = was.get(`plan:${root}`);
      const members = planFamilyIds(plans, root);
      const newest = plans.get(members.at(-1)).steps;
      if (kept(before) && sameSteps(before.item.steps, members) && same(before.item.newest, newest)) {
        items.push(keep(before, i));
        continue;
      }
      item = {
        key: `plan:${root}`, kind: "plan", id: root, task: null,
        steps: members.flatMap((id) => plans.get(id).steps), newest,
      };
    }
    item.order = i;
    item.group = taskGroupOf(item.newest, item.steps);
    const times = (s, keys) => keys.map((k) => (k === "since_ms" ? s.progress?.since_ms : s[k])).filter((v) => typeof v === "number");
    // Work an agent restart cut off has no finished_ms: it ended when it was restored.
    const finished = item.newest.flatMap((s) => times(s, ["finished_ms", "stopped_ms"]));
    item.ended_ms = Math.max(0, ...(finished.length ? finished : item.newest.flatMap((s) => times(s, ["started_ms"]))));
    item.outcome = TASK_GROUP_OUTCOMES.includes(item.group) ? item.group : null;
    if (item.outcome && item.ended_ms < today) item.group = TASK_GROUP_EARLIER;
    item.active_ms = Math.max(0, ...item.newest.flatMap((s) => times(s, ["started_ms", "finished_ms", "stopped_ms", "waiting_since_ms", "since_ms"])));
    const via = item.steps.map((s) => TASK_GROUP_VIA[s.via]).filter(Boolean);
    item.kinds = [item.kind === "plan" ? "plan" : t.chat ? "chat" : "task", ...new Set(via)];
    item.on = [...new Set(item.steps.flatMap((s) => [s.target, s.squad ? `squad:${s.squad}` : null]).filter(Boolean))];
    item.repos = [...new Set(item.steps.map(taskGroupRepoOf).filter(Boolean))];
    item.priority = item.kind === "plan" ? item.newest[0]?.plan_run?.priority ?? "normal" : null;
    item.has = [
      item.steps.some(planStepPull) ? "pull" : null,
      item.newest.some((s) => taskGroupGoing(s) && s.paused?.merge) ? "held" : null,
    ].filter(Boolean);
    item.total = item.newest.length;
    item.done = item.newest.filter((s) => s.status === "done").length;
    made.set(item.key, { today, superseded, resumes, item });
    items.push(item);
  }
  taskGroupItems.made = made;
  return items;
}

/** How items compare by priority: urgent first; a task counts as normal. */
function taskGroupRank(item) {
  const i = TASK_GROUP_PRIORITIES.indexOf(item.priority ?? "normal");
  return i < 0 ? 2 : i;
}

/** The sorts, each within its group; ties are newest first. */
const TASK_GROUP_SORTS = [
  { value: "newest", label: "Newest started", compare: (a, b) => b.order - a.order },
  { value: "oldest", label: "Oldest started", compare: (a, b) => a.order - b.order },
  { value: "active", label: "Recently active", compare: (a, b) => b.active_ms - a.active_ms || b.order - a.order },
  { value: "priority", label: "Priority", compare: (a, b) => taskGroupRank(a) - taskGroupRank(b) || b.order - a.order },
  {
    value: "progress", label: "Most progress",
    compare: (a, b) => b.done / Math.max(1, b.total) - a.done / Math.max(1, a.total) || b.order - a.order,
  },
  {
    value: "plan", label: "Plan number",
    compare: (a, b) => (a.kind === "plan" ? 0 : 1) - (b.kind === "plan" ? 0 : 1)
      || (a.kind === "plan" ? a.id - b.id : 0) || b.order - a.order,
  },
];

/** What a "runs on" value says: this agent's own work ("local") as such, a peer by the name the
 * page shows it by, a squad as such. */
function taskGroupOnLabel(value) {
  if (value === "local") return "This agent";
  if (value.startsWith("squad:")) return `Squad ${value.slice(6)}`;
  return typeof peerShown === "function" ? peerShown(value) : value;
}

/** The values of an open filter that `items` have, by their label: { value, label } each. */
function taskGroupValues(items, field, label = (v) => v) {
  const values = [...new Set(items.flatMap((i) => i[field]))].map((value) => ({ value, label: label(value) }));
  return values.sort((a, b) => a.label.localeCompare(b.label));
}

/** The Tasks section's toolbar (ui/pane-filter.js). */
function taskGroupsSpec() {
  const chips = [
    ...TASK_GROUPS.map((g) => ({ param: "is", value: g.id, label: g.label, test: (i) => i.group === g.id })),
    ...TASK_GROUP_KINDS.map((k) => ({ param: "kind", value: k.value, label: k.label, test: (i) => i.kinds.includes(k.value) })),
    ...TASK_GROUP_PRIORITIES.map((p) => ({
      param: "priority", value: p, label: p[0].toUpperCase() + p.slice(1), test: (i) => i.priority === p,
    })),
    { param: "has", value: "pull", label: "Has a pull request", test: (i) => i.has.includes("pull") },
    { param: "has", value: "held", label: "Merge held", test: (i) => i.has.includes("held") },
  ];
  return {
    id: "tasks", pane: "tasks", prefix: "", label: "Tasks", chips, renamed: { is: TASK_GROUPS_RENAMED },
    groups: [
      { param: "is", label: "Status" },
      { param: "kind", label: "Kind", more: true },
      {
        param: "on", label: "Runs on", more: true,
        values: (items) => taskGroupValues(items, "on", taskGroupOnLabel), test: (i, v) => i.on.includes(v),
      },
      { param: "repo", label: "Repository", more: true, values: (items) => taskGroupValues(items, "repos"), test: (i, v) => i.repos.includes(v) },
      { param: "priority", label: "Priority", more: true },
      { param: "has", label: "Pull request", more: true },
    ],
    sorts: TASK_GROUP_SORTS,
  };
}

/** `items` (in the order to show them) by group: { id: items } for each of TASK_GROUPS, each in
 * that order. */
function taskGroupSplit(items) {
  const split = Object.fromEntries(TASK_GROUPS.map((g) => [g.id, []]));
  for (const item of items) split[item.group].push(item);
  return split;
}

/** What a group's toggle says of its count: "5", or "2 of 5" while some are hidden. */
function taskGroupCount(shown, total) {
  return shown === total ? String(total) : `${shown} of ${total}`;
}

/** What Ended before today's toggle says of its items `all`, of which `shown` show: how many
 * ended each way ("12 done, 2 failed, 1 cancelled", without those none did), after how many show
 * while some are hidden ("3 of 15: 2 done, 1 failed"). */
function taskGroupOutcomes(shown, all) {
  const words = TASK_GROUP_OUTCOMES.map((o) => [shown.filter((i) => i.outcome === o).length, o])
    .filter(([n]) => n).map(([n, o]) => `${n} ${o}`).join(", ");
  if (shown.length === all.length) return words;
  return [taskGroupCount(shown.length, all.length), words].filter(Boolean).join(": ");
}

/** Where the card `key` names is among `items` (taskGroupItems'), of which the list shows the
 * keys `shown` (null: all): "task:ID" is a task or a plan's step, "plan:ID" a plan or a run of
 * its family. Null when no item holds it; else { item, hidden: whether the filters or the find
 * hide it }; the item says which group holds it. */
function taskGroupPlace(items, shown, key) {
  const [kind, raw] = String(key).split(":");
  const id = Number(raw);
  const has = kind === "plan" ? (s) => s.plan === id : (s) => s.id === id;
  const item = items.find((i) => i.steps.some(has));
  if (!item) return null;
  return { item, hidden: Boolean(shown && !shown.has(item.key)) };
}

// ---------- what is collapsed, kept in the browser ----------
/** Where the browser keeps which groups are collapsed, for `profile`. */
function taskGroupsKey(profile) {
  return `proofkin-task-groups:${profile}`;
}

/** Whether group `id` is collapsed, as `saved` keeps it: only Ended before today by default. */
function taskGroupCollapsed(saved, id) {
  return typeof saved?.[id] === "boolean" ? saved[id] : id === TASK_GROUP_EARLIER;
}

/** What `storage` keeps under `key`: { group: collapsed }, {} when nothing is, the browser
 * refuses, or it isn't that (left by an older page). A group there is no more (Ended, before
 * #4602) is left out: the groups that hold its work now start as they do by default. */
function taskGroupsLoad(storage, key) {
  try {
    const kept = JSON.parse(storage?.getItem(key) ?? "{}");
    if (!kept || typeof kept !== "object" || Array.isArray(kept)) return {};
    const ids = TASK_GROUPS.map((g) => g.id);
    return Object.fromEntries(Object.entries(kept).filter(([id, v]) => ids.includes(id) && typeof v === "boolean"));
  } catch {
    return {};
  }
}

/** Keeps `saved` in `storage` under `key`, only what differs from the defaults. False when the
 * browser refuses: the groups still collapse, until the page is opened again. */
function taskGroupsSave(storage, key, saved) {
  const kept = Object.fromEntries(Object.entries(saved).filter(([id, v]) => v !== taskGroupCollapsed({}, id)));
  try {
    if (Object.keys(kept).length) storage.setItem(key, JSON.stringify(kept));
    else storage.removeItem(key);
    return true;
  } catch {
    return false;
  }
}

// ---------- the list ----------
/** What the section was set up with: { win, storage, profile, now, page } (tests give their
 * own; `page` how many cards a group draws at a time, TASK_GROUP_PAGE when not given). */
let taskGroupsOptions = {};
/** The toolbar, once made; which groups are collapsed; the keys shown while some are hidden. */
let taskGroupsToolbar = null;
let taskGroupsSaved = null;
let taskGroupsShownKeys = null;
/** What the list last drew: { items, shown } (taskGroupsDraw's), or null before it has. */
let taskGroupsDrawn = null;
/** The card the note over the list says the filters or the find hide, by key, or null. */
let taskGroupsHiddenKey = null;
/** Whether the find was on as the list was last drawn: a card then draws what it holds closed. */
let taskGroupsFinding = false;

/** Whether the find is on, as the list was last drawn (taskGroupsDraw): a card drawn then draws
 * what it holds closed (its plan's steps) too, for the find to see and mark. */
function taskGroupsFindOn() {
  return taskGroupsFinding;
}

/** Sets the section up with `options` (win, storage, profile, now, page), its toolbar made again. */
function taskGroupsInit(options = {}) {
  taskGroupsOptions = options;
  taskGroupsToolbar = null;
  taskGroupsSaved = null;
  taskGroupsShownKeys = null;
  taskGroupsDrawn = null;
  taskGroupsFinding = false;
  taskGroupsNote(null);
}

function taskGroupsStorage() {
  if (taskGroupsOptions.storage !== undefined) return taskGroupsOptions.storage;
  try {
    return (taskGroupsOptions.win ?? window).localStorage;
  } catch {
    return null;
  }
}

function taskGroupsStoreKey() {
  return taskGroupsKey(taskGroupsOptions.profile ?? paneFilterProfile());
}

/** The keys (task:ID, plan:ID) of the cards Tasks shows while its filters or the find hide
 * some, else null: it shows them all. */
function taskGroupsShown() {
  return taskGroupsShownKeys;
}

/** The toolbar, made once into #task-filter-host. */
function taskGroupsBar() {
  if (taskGroupsToolbar) return taskGroupsToolbar;
  const host = document.getElementById("task-filter-host");
  if (!host || typeof paneFilterBar !== "function") return null;
  taskGroupsToolbar = paneFilterBar(taskGroupsSpec(), {
    win: taskGroupsOptions.win, storage: taskGroupsOptions.storage, profile: taskGroupsOptions.profile,
    onChange: () => renderTasks(),
  });
  host.replaceChildren(taskGroupsToolbar.node);
  return taskGroupsToolbar;
}

/** The group whose toggle in `list` has focus, if one has: it gets it back once drawn again. */
function taskGroupsFocused(list) {
  const active = document.activeElement;
  return active && list.contains(active) ? active.getAttribute?.("data-group-toggle") ?? null : null;
}

/** Collapses or expands group `id`, kept in the browser; its toggle keeps the focus. */
function taskGroupsToggle(id, button, inner) {
  const collapsed = button.getAttribute("aria-expanded") === "true";
  button.setAttribute("aria-expanded", String(!collapsed));
  inner.hidden = collapsed;
  taskGroupsSaved[id] = collapsed;
  taskGroupsSave(taskGroupsStorage(), taskGroupsStoreKey(), taskGroupsSaved);
  // A collapsed group's cards weren't drawn (taskGroupFill): they are as it expands.
  if (!collapsed && inner.windowOptions) windowList(inner, inner.windowItems, inner.windowOptions);
}

/** Group `g`'s item in the list, empty: a heading with its toggle and count, then its list,
 * which taskGroupFill fills. */
function taskGroupNode(g) {
  const listId = `task-group-${g.id}`;
  const inner = el("ol", { class: "task-list task-group-list", id: listId });
  const count = el("span", { class: "count" });
  const toggle = el("button", {
    type: "button", class: "task-group-toggle", "aria-expanded": "true", "aria-controls": listId,
    "data-group-toggle": g.id, onclick: () => taskGroupsToggle(g.id, toggle, inner),
  }, el("span", { class: "task-group-label", text: g.label }), " ", count);
  const node = el("li", { class: `task-group task-group-${g.id}`, "data-group": g.id, "data-find-group": g.id },
    el("h3", { class: "task-group-head" }, toggle), inner);
  node.taskGroup = { inner, count, toggle, empty: null };
  return node;
}

/** How many cards a group draws at first, and each Show more after: the rest wait (#3184). */
const TASK_GROUP_PAGE = 4;

/** Fills group `node` (taskGroupNode's) with `items`, drawn a page at a time (windowList), each
 * card by `cardOf(item)`; all of them while the find is on (`all`), as it counts and marks what
 * each says. A collapsed group draws none until it expands (taskGroupsToggle), but while the
 * find is on. Its toggle says `count`; a placeholder says when none is shown (`anyShown`: the
 * find hides the others). The cards drawn. */
function taskGroupFill(node, g, count, items, cardOf, { anyShown = items.length > 0, all = false } = {}) {
  const parts = node.taskGroup;
  const collapsed = taskGroupCollapsed(taskGroupsSaved, g.id);
  parts.inner.hidden = collapsed;
  parts.toggle.setAttribute("aria-expanded", String(!collapsed));
  if (parts.count.textContent !== count) parts.count.textContent = count;
  const placeholder = anyShown ? null
    : (parts.empty ??= el("li", { class: "empty" }, "None shown: the filters or the find hide them."));
  // Drawn whole while the find was on, the group shows a page again once it is off.
  if (parts.all && !all) parts.inner.windowShown = 0;
  parts.all = all;
  const options = {
    key: (item) => item.key, create: cardOf, update: (_, item) => cardOf(item),
    page: all ? Math.max(1, items.length) : taskGroupsOptions.page ?? TASK_GROUP_PAGE, noun: "cards", tail: [placeholder],
  };
  if (!collapsed || all) return windowList(parts.inner, items, options);
  reconcileList(parts.inner, [], options);
  windowMore(parts.inner, items, options);
  return [];
}

/** Draws `tasks` (with `links`, run_links) into `list` by group, each card made by
 * `cardOf(item)` (which may answer the card it made before), through the toolbar's filters and
 * sort and the find on top. A group draws its first cards, with Show more for the rest; the
 * groups and the cards kept stay the same elements, so the focus and the scroll stay where they
 * are. `focused` is a group whose toggle had the focus, given it back. { cards, shown }: the
 * cards drawn, and the keys shown while some are hidden (else null). */
function taskGroupsDraw(list, tasks, links, cardOf, focused = null) {
  const now = taskGroupsOptions.now?.() ?? Date.now();
  if (!taskGroupsSaved) taskGroupsSaved = taskGroupsLoad(taskGroupsStorage(), taskGroupsStoreKey());
  const bar = taskGroupsBar();
  const host = document.getElementById("task-filter-host");
  if (host) host.hidden = !tasks.length;
  if (!tasks.length) {
    taskGroupsShownKeys = null;
    taskGroupsDrawn = { items: [], shown: new Set() };
    if (taskGroupsHiddenKey) taskGroupsNote(null);
    return { cards: [], shown: null };
  }
  const items = taskGroupItems(tasks, links, now);
  const filtered = bar ? bar.apply(items) : items;
  const query = typeof paneFindQuery === "function" ? paneFindQuery() : "";
  const parsed = typeof paneFindParse === "function" ? paneFindParse(query, now) : null;
  const finding = Boolean(parsed && paneFindActive(parsed));
  taskGroupsFinding = finding;
  const shown = new Set();
  // While the find is on, every card is made, to see if it matches as the find bar marks it, so
  // the counts below agree with what it shows; else every card the filters keep shows.
  const made = new Map();
  for (const item of filtered) {
    if (!finding) {
      shown.add(item.key);
      continue;
    }
    const node = cardOf(item);
    const miss = !paneFindMatch(parsed, node.textContent, node.paneFind ?? null);
    node.classList.toggle("pane-find-miss", miss);
    if (!miss) shown.add(item.key);
    made.set(item.key, node);
  }
  const card = (item) => {
    if (made.has(item.key)) return made.get(item.key);
    const node = cardOf(item);
    node.classList.toggle("pane-find-miss", false);
    return node;
  };
  const all = taskGroupSplit(items);
  const drawn = taskGroupSplit(filtered);
  const groups = TASK_GROUPS.filter((g) => all[g.id].length);
  const nodes = reconcileList(list, groups, { key: (g) => g.id, create: taskGroupNode });
  const cards = groups.flatMap((g, i) => {
    const showing = drawn[g.id].filter((item) => shown.has(item.key));
    const count = g.id === TASK_GROUP_EARLIER ? taskGroupOutcomes(showing, all[g.id])
      : taskGroupCount(showing.length, all[g.id].length);
    return taskGroupFill(nodes[i], g, count, drawn[g.id], card, { anyShown: showing.length > 0, all: finding });
  });
  if (focused) {
    const toggle = list.querySelector(`[data-group-toggle="${focused}"]`);
    if (toggle && document.activeElement !== toggle) toggle.focus();
  }
  const hiding = shown.size < items.length;
  taskGroupsShownKeys = hiding ? shown : null;
  taskGroupsDrawn = { items, shown };
  // The note of a hidden card goes once the card shows, or is gone.
  if (taskGroupsHiddenKey && !taskGroupPlace(items, shown, taskGroupsHiddenKey)?.hidden) taskGroupsNote(null);
  return { cards, shown: taskGroupsShownKeys };
}

/** What a card's key names in words: "Plan 41", "Task #7". */
function taskGroupName(key) {
  const [kind, id] = String(key).split(":");
  return kind === "plan" ? `Plan ${id}` : `Task #${id}`;
}

/** The note over the list that the filters or the find hide card `key`, with Clear, which
 * shows it; none for null. */
function taskGroupsNote(key) {
  taskGroupsHiddenKey = key;
  const note = typeof document === "object" ? document.getElementById("task-reveal") : null;
  if (!note) return;
  note.hidden = !key;
  if (!key) {
    note.replaceChildren();
    return;
  }
  note.replaceChildren(
    el("span", { id: "task-reveal-text", text: `${taskGroupName(key)} is hidden by the filters or the find.` }), " ",
    el("button", {
      type: "button", class: "btn small", id: "task-reveal-clear", "aria-describedby": "task-reveal-text",
      title: "Clear the filters and the find, and show it", onclick: () => taskGroupsClearFor(key),
    }, "Clear"));
}

/** Clear on the note of card `key`: the toolbar's filters and the find cleared, then the card
 * shown. */
function taskGroupsClearFor(key) {
  taskGroupsNote(null);
  taskGroupsToolbar?.clear();
  if (typeof paneFindClear === "function") paneFindClear();
  renderTasks();
  taskGroupsReveal(key);
}

/** Group `group`'s list drawn on to the card of item `key`, when it is past the cards drawn. */
function taskGroupsDrawTo(group, key) {
  const inner = document.getElementById(`task-group-${group}`);
  const at = inner?.windowItems?.findIndex((item) => item.key === key) ?? -1;
  if (at < 0 || at < inner.windowShown) return;
  inner.windowShown = at + 1;
  windowList(inner, inner.windowItems, inner.windowOptions);
}

/** Shows card `key` in Tasks, for a link that goes to it: "task:ID" (a task, or a plan's step)
 * or "plan:ID" (a plan, or a run in its family). The group that holds it expands, and stays so,
 * then it is scrolled into view with the focus. When the filters or the find hide it, a note
 * over the list says so, with the focus on its Clear; when Tasks hasn't it, `onGone()` runs,
 * else a toast says so. The card, or null. */
function taskGroupsReveal(key, onGone = null) {
  // A redraw asked for (#3184), and a list put off while hidden (#2332), are drawn first, so the
  // card found is its latest.
  if (typeof flushRedraws === "function") flushRedraws();
  if (typeof drawPutOff === "function" && typeof document === "object") drawPutOff(document.getElementById("task-list"), true);
  const [kind, id] = String(key).split(":");
  const drawn = taskGroupsDrawn;
  const place = drawn ? taskGroupPlace(drawn.items, drawn.shown, key) : null;
  if (place?.hidden) {
    taskGroupsNote(key);
    const clear = document.getElementById("task-reveal-clear");
    clear?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
    clear?.focus();
    return null;
  }
  if (taskGroupsHiddenKey) taskGroupsNote(null);
  if (place) {
    const { group } = place.item;
    const button = document.querySelector(`#task-list [data-group-toggle="${group}"]`);
    const inner = document.getElementById(`task-group-${group}`);
    if (button && inner && button.getAttribute("aria-expanded") === "false") taskGroupsToggle(group, button, inner);
    // A card past the cards its group draws (Show more's) is drawn, with those before it.
    taskGroupsDrawTo(group, place.item.key);
  }
  // A plan's steps, drawn as they open (planNode), are drawn to find the step in them.
  const holder = place ? document.querySelector(`#task-list [data-key="${place.item.key}"]`) : null;
  for (const steps of holder?.querySelectorAll("details.plan-steps") ?? []) steps.drawSteps?.();
  const card = kind === "plan" ? document.getElementById(`plan-${id}`) : document.querySelector(`[data-task="${id}"]`);
  if (!card) {
    if (onGone) onGone();
    else toast(`${taskGroupName(key)} isn't in Tasks any more`, "error");
    return null;
  }
  // A step shows inside its plan's steps, a run inside its family's card.
  for (let d = card.closest("details"); d; d = d.parentElement?.closest("details") ?? null) d.open = true;
  card.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  card.focus({ preventScroll: true });
  return card;
}
