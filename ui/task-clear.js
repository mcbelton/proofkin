// Proofkin web UI: picking finished plans and tasks in Tasks and clearing only those
// (DELETE /api/tasks with their IDs), next to Clear finished, which clears the done and
// cancelled ones and keeps the failed, timed-out and lost-contact ones alike, as the agent says
// of each task (its clear_keeps, #3118). Each finished card has a checkbox; once one is
// ticked, a bar offers Clear selected (N), Select failed and Select all finished. A plan and
// the runs that resume it are one card, with one checkbox on its outer card, and clear
// together (ui/plan-family.js). While the section's filters or the pane's find hide some cards
// (ui/task-groups.js), Select failed, Select all finished and Clear finished act on the cards
// shown and say how many are hidden. They go by how each card's work ended, whichever group holds
// it (#4602): a failed one can be in Needs you, Failed or Ended before today. Clearing is
// recoverable, so each clear runs at once and offers Undo under the Tasks head while the agent
// keeps what it cleared (#2672). The pure helpers at the top are tested in node
// (tests/task_clear.test.cjs); the rest uses app.js helpers ($, el, api, toast, busyButton,
// offerUndo, stamp, state, renderTasks) when it runs.
"use strict";

/** The plans and tasks ticked to clear, by key: "plan:ID" or "task:ID". */
const taskClearPicked = new Set();
/** While Clear selected's request runs. */
let taskClearBusy = false;

const taskClearGoing = (t) => t.status === "running" || t.status === "waiting";

/** How `tasks` (a task, or a plan's steps) ended, as { status, keeps }: `status` in the
 * closed set (#2620, statusOfTask), the worst of failed, timed_out, lost_contact and
 * cancelled one of them ended in, else done; `keeps` whether Clear finished keeps it, which
 * the agent says of each task as clear_keeps (#3118: it ended Failed, Timed out or Lost
 * contact), true when it says so of one of them. */
function taskClearEnd(tasks) {
  const states = new Set(tasks.map(statusOfTask));
  const status = ["failed", "timed_out", "lost_contact", "cancelled"].find((s) => states.has(s)) ?? "done";
  return { status, keeps: tasks.some((t) => t.clear_keeps === true) };
}

/** What Tasks can clear of `tasks`: each task on its own that has ended and each plan (or
 * team run this agent leads) whose steps all have, in list order, as { key, kind, id,
 * status, keeps, started_ms, lead, plans } (`status` and `keeps` as taskClearEnd says). A
 * plan and the runs that resume it (see planFamilies) are one item, keyed by its first plan,
 * with all their plans (`plans`): finished once none of them goes on, it ended as its newest
 * run did. Running and waiting ones, and a plan that goes on, can't. Asked again of the same
 * tasks (the same objects, in the same order), it answers what it found before: Tasks asks
 * several times a draw (#3184). */
function taskClearItems(tasks) {
  const last = taskClearItems.last;
  if (last && last.tasks.length === tasks.length && last.tasks.every((t, i) => t === tasks[i])) return last.items;
  // How each task and family ended is worked out again only once its steps change: a live
  // update changes one of them.
  const ends = (taskClearItems.ends ??= new WeakMap());
  const endOf = (key, steps) => {
    const at = ends.get(steps[0]);
    if (at?.key === key && at.steps.length === steps.length && at.steps.every((s, i) => s === steps[i])) return at.end;
    const end = taskClearEnd(steps);
    ends.set(steps[0], { key, steps, end });
    return end;
  };
  const families = planFamilies(tasks);
  // A family's item is made again only once one of its steps changes: the same step objects,
  // in the same order, end the same (#3184).
  const was = taskClearItems.families ?? new Map();
  const made = new Map();
  const sameSteps = (steps, ids) => {
    let at = 0;
    for (const id of ids) {
      for (const s of families.get(id).steps) if (steps[at++] !== s) return false;
    }
    return at === steps.length;
  };
  const items = [];
  const seen = new Set();
  for (const t of tasks) {
    if (t.plan == null) {
      if (!taskClearGoing(t)) {
        items.push({ key: `task:${t.id}`, kind: "task", id: t.id, ...endOf(`task:${t.id}`, [t]), started_ms: t.started_ms, lead: null, plans: [] });
      }
      continue;
    }
    const root = families.get(t.plan).root;
    if (seen.has(root)) continue;
    seen.add(root);
    const plans = planFamilyIds(families, root);
    if (plans.some((id) => families.get(id).steps.some(taskClearGoing))) continue;
    // A plan going on that builds on one of its runs' work (base=, #2534) keeps the family.
    if (plans.some((id) => families.get(id).continuedIn?.length) && taskClearContinuedIn(families, plans) != null) continue;
    const before = was.get(root);
    if (before && sameSteps(before.steps, plans)) {
      made.set(root, before);
      items.push(before.item);
      continue;
    }
    const steps = families.get(root).steps;
    const item = {
      key: `plan:${root}`, kind: "plan", id: root, ...endOf(`plan:${root}`, planFamilyNewest(families, root).steps),
      started_ms: steps[0].plan_run?.started_ms ?? steps[0].started_ms,
      lead: steps.find((s) => s.for_peer)?.for_peer ?? null, plans: [...plans],
    };
    made.set(root, { steps: plans.flatMap((id) => families.get(id).steps), item });
    items.push(item);
  }
  taskClearItems.families = made;
  taskClearItems.last = { tasks: [...tasks], items };
  return items;
}

/** What Clear finished clears of `tasks`, as the agent does without a body: the items of
 * taskClearItems it doesn't keep. Those it keeps (a task that ended Failed, Timed out or Lost
 * contact, a plan whose family's newest run has such a step) stay until they are picked and
 * cleared. */
function taskClearFinished(tasks) {
  return taskClearItems(tasks).filter((i) => !i.keeps);
}

/** Why Clear finished is disabled while nothing can be cleared. */
const TASK_CLEAR_NOTHING = "Nothing finished to clear: plans that run, wait or are being resumed stay";

/** The families in `tasks` whose earlier run Clear finished would keep (it failed, timed out
 * or lost contact) and that a resume still going takes up: their first plan's id → the plan
 * going on from it. They can't be cleared until it ends. */
function taskClearResumed(tasks) {
  const families = planFamilies(tasks);
  const found = new Map();
  for (const p of families.values()) {
    if (p.id !== p.root || !p.children.length) continue;
    const plans = planFamilyMembers(families, p.id);
    const newest = planFamilyNewest(families, p.id);
    const failed = plans.some((id) => id !== newest.id && families.get(id).steps.some((s) => s.clear_keeps === true));
    if (failed && newest.steps.some(taskClearGoing)) found.set(p.id, newest.id);
  }
  return found;
}

/** A plan going on that builds on the work of a run of family `plans` (their ids, in
 * `families`; see planFamilyContinued), or null. */
function taskClearContinuedIn(families, plans) {
  for (const id of plans) {
    const going = planFamilyContinued(families.get(id), families).find((c) => c.going);
    if (going) return going.plan;
  }
  return null;
}

/** What the Clear selected bar says of the families taskClearResumed finds in `tasks`, and of
 * those a plan going on builds on (#2534), which have no checkbox: "Plan 80 is resumed in plan
 * 90: clear it with that run.", "Plan 70 is continued in plan 95: it stays while that plan
 * runs." each. */
function taskClearKept(tasks) {
  const families = planFamilies(tasks);
  // Only a family a run resumes, or one a plan builds on, has one: most lists have none (#3184).
  if (![...families.values()].some((p) => p.children.length || p.continuedIn?.length)) return [];
  const resumed = [...taskClearResumed(tasks)].map(([plan, going]) => `Plan ${plan} is resumed in plan ${going}: clear it with that run.`);
  const continued = [...families.values()].filter((p) => p.id === p.root).flatMap((p) => {
    const plans = planFamilyMembers(families, p.id);
    if (plans.some((id) => families.get(id).steps.some(taskClearGoing))) return [];
    const going = taskClearContinuedIn(families, plans);
    return going == null ? [] : [`Plan ${p.id} is continued in plan ${going}: it stays while that plan runs.`];
  });
  return [...resumed, ...continued];
}

/** The Tasks head: Clear finished, aria-disabled with the reason while nothing can be cleared
 * (#2670: it keeps the focus, and pressed, does nothing), and how many failed plans and tasks
 * are kept, with Select failed: Failed ones only, as their chips say, not those that timed out
 * or lost contact, which it keeps too (#3118). While filters or the find hide some cards
 * (`shown`, the keys of those shown; null shows all), both count only the cards shown and say
 * how many more the filters hide. While it clears, it stays busy as it is. */
function renderTaskClearHead(tasks, shown = null) {
  const button = $("#clear-tasks-btn");
  const finished = taskClearFinished(tasks);
  const here = shown ? finished.filter((i) => shown.has(i.key)) : finished;
  const none = !here.length;
  const hidden = finished.length - here.length;
  const why = !none ? hidden ? `Clears the ${here.length} finished shown; ${hidden} more ${hidden === 1 ? "is" : "are"} hidden and stay${hidden === 1 ? "s" : ""}` : ""
    : hidden ? `Nothing finished is shown: ${hidden} ${hidden === 1 ? "is" : "are"} hidden` : TASK_CLEAR_NOTHING;
  if (!buttonBusy(button)) {
    if (none) button.setAttribute("aria-disabled", "true");
    else button.removeAttribute("aria-disabled");
  }
  if (why) button.setAttribute("title", why);
  else button.removeAttribute("title");
  taskClearSay($("#clear-tasks-why"), why);
  const allFailed = taskClearItems(tasks).filter((i) => i.status === "failed");
  const failed = shown ? allFailed.filter((i) => shown.has(i.key)).length : allFailed.length;
  const hiddenFailed = allFailed.length - failed;
  const count = $("#task-failed-count");
  count.hidden = !failed && !hiddenFailed;
  taskClearSay(count, [
    failed ? `${failed} failed, kept until you clear them` : "",
    hiddenFailed ? `${hiddenFailed} ${failed ? "more " : ""}failed hidden` : "",
  ].filter(Boolean).join("; "));
  const select = $("#select-failed-head-btn");
  if (!failed && select.contains(document.activeElement)) $("#tasks-h").focus();
  select.hidden = !failed;
}

/** Keeps in `picked` only what `tasks` can still clear: one cleared elsewhere, or that runs
 * again, goes. */
function taskClearPrune(picked, tasks) {
  const keys = new Set(taskClearItems(tasks).map((i) => i.key));
  for (const key of [...picked]) if (!keys.has(key)) picked.delete(key);
}

/** Adds to `picked` what Select failed (`which` "failed") or Select all finished
 * ("finished") picks of `tasks`, keeping what was picked; how many it added. With `shown`
 * (the keys of the cards shown, see renderTaskClearHead), only those. */
function taskClearSelect(picked, tasks, which, shown = null) {
  const before = picked.size;
  for (const i of taskClearItems(tasks)) {
    if ((which === "finished" || i.status === which) && (!shown || shown.has(i.key))) picked.add(i.key);
  }
  return picked.size - before;
}

/** How many of what Select failed or Select all finished (`which`) would pick of `tasks` the
 * filters hide (not in `shown`; none without it). */
function taskClearHidden(tasks, which, shown = null) {
  if (!shown) return 0;
  return taskClearItems(tasks).filter((i) => (which === "finished" || i.status === which) && !shown.has(i.key)).length;
}

/** The body of DELETE /api/tasks for `picked`: its plans and its tasks by ID. A plan picked
 * with the runs that resume it (as `tasks` say, see taskClearItems) takes them along. */
function taskClearBody(picked, tasks = []) {
  const families = new Map(taskClearItems(tasks).map((i) => [i.key, i.plans]));
  const ids = (kind) => [...picked].filter((k) => k.startsWith(`${kind}:`))
    .flatMap((k) => families.get(k)?.length ? families.get(k) : [Number(k.slice(kind.length + 1))])
    .sort((a, b) => a - b);
  return { plans: ids("plan"), tasks: ids("task") };
}

/** `picked` in words: "1 plan", "2 tasks", "1 plan and 2 tasks" (a plan with the runs that
 * resume it is one plan). */
function taskClearWords(picked) {
  const { plans, tasks } = taskClearBody(picked);
  const count = (n, word) => (n ? `${n} ${word}${n === 1 ? "" : "s"}` : "");
  return [count(plans.length, "plan"), count(tasks.length, "task")].filter(Boolean).join(" and ");
}

// ---------- the checkboxes, the bar and Clear selected ----------
/** What a finished item's checkbox says it picks, for screen readers. */
function taskClearName(item) {
  const what = item.kind === "task" ? `task #${item.id}`
    : item.lead ? `the team run for ${item.lead}'s team step` : `the plan started ${stamp(item.started_ms)}`;
  const resumes = item.plans.length - 1;
  const along = resumes > 0 ? ` with the ${resumes === 1 ? "run" : `${resumes} runs`} that resume it` : "";
  return `Select ${what}${along} (${statusEntry(item.status).word.toLowerCase()}) to clear`;
}

/** Card `card`'s checkbox, for finished `item` (taskClearItems', or none: no checkbox), on its
 * title line: put there, or the one it has kept as it is, ticked as picked. Its focus is kept as
 * the list is drawn again (drawTaskList, taskClearRefocus), once the card is on the page. */
function taskClearMarkCard(card, item) {
  const first = card.firstElementChild;
  const top = /(^|\s)(plan-head|task-top)(\s|$)/.test(first?.className ?? "") ? first : card.querySelector(".plan-head, .task-top");
  if (!top) return;
  const had = top.firstElementChild?.matches?.("label.task-pick") ? top.firstElementChild : null;
  if (!item) {
    had?.remove();
    return;
  }
  const key = item.key;
  // Its name says when the plan started, as stamp() does on the day it is drawn: made again only
  // once what it says changes (#3184).
  const said = JSON.stringify([item.kind, item.id, item.lead, item.started_ms, item.plans.length, item.status, new Date().toDateString()]);
  let box = had?.querySelector("input");
  if (box?.getAttribute("data-clear") !== key) {
    had?.remove();
    box = el("input", {
      type: "checkbox", "data-clear": key, "aria-label": taskClearName(item),
      onchange: () => {
        if (box.checked) taskClearPicked.add(key);
        else taskClearPicked.delete(key);
        $("#task-clear-error").textContent = "";
        renderTaskClearBar();
      },
    });
    top.prepend(el("label", { class: "task-pick", title: "Select to clear" }, box));
  } else if (box.taskClearSaid !== said) box.setAttribute("aria-label", taskClearName(item));
  box.taskClearSaid = said;
  const picked = taskClearPicked.has(key);
  if (box.checked !== picked) box.checked = picked;
}

/** The key of the checkbox in `list` that has focus, if one has. */
function taskClearFocused(list) {
  const active = document.activeElement;
  return active && list.contains(active) ? active.getAttribute?.("data-clear") ?? null : null;
}

/** Gives checkbox `key` in `list` (taskClearFocused's, before it was drawn again) the focus back,
 * where its card is now drawn, unless it has it. */
function taskClearRefocus(list, key) {
  if (key == null) return;
  const box = [...list.querySelectorAll("input[data-clear]")].find((n) => n.getAttribute("data-clear") === key);
  if (box && document.activeElement !== box) box.focus({ preventScroll: true });
}

/** Sets `node`'s text to `text` unless it says it already. */
function taskClearSay(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

/** What the polite status last said of the selection: it speaks again only once that changes,
 * not on every redraw of the list. */
let taskClearSaid = "";

/** The bar over the list: shown while something is picked, with Clear selected (N) and what
 * it can't select yet (taskClearKept). */
function renderTaskClearBar() {
  const bar = $("#task-clear-bar");
  const n = taskClearPicked.size;
  const hide = !n && !taskClearBusy;
  if (hide && !bar.hidden && bar.contains(document.activeElement)) $("#tasks-h").focus({ preventScroll: true });
  bar.hidden = hide;
  const button = $("#clear-selected-btn");
  // While it clears, it is busy and says so (busyButton).
  if (!buttonBusy(button)) taskClearSay(button, `Clear selected (${n})`);
  const kept = $("#task-clear-kept");
  const keptText = taskClearKept(state.tasks).join(" ");
  taskClearSay(kept, keptText);
  kept.hidden = !keptText;
  const said = n ? `${taskClearWords(taskClearPicked)} selected` : "";
  if (said !== taskClearSaid) {
    taskClearSaid = said;
    $("#task-clear-status").textContent = said;
  }
}

/** The keys of the cards Tasks shows while its filters or the find hide some, else null. */
function taskClearShown() {
  return typeof taskGroupsShown === "function" ? taskGroupsShown() : null;
}

/** Select failed or Select all finished (`which`): picks them, keeping what was picked; of
 * the cards shown, saying how many more the filters hide. */
function taskClearSelectAll(which) {
  const shown = taskClearShown();
  const added = taskClearSelect(taskClearPicked, state.tasks, which, shown);
  const hidden = taskClearHidden(state.tasks, which, shown);
  $("#task-clear-error").textContent = "";
  renderTasks();
  const more = hidden ? ` ${hidden} more ${which} ${hidden === 1 ? "is" : "are"} hidden, not selected.` : "";
  // Nothing more to tick: say so, rather than seem to do nothing.
  if (!added) {
    $("#task-clear-status").textContent = (which === "failed"
      ? `No other failed plans or tasks${shown ? " shown" : ""} to select.`
      : `Every finished plan and task${shown ? " shown" : ""} is selected.`) + more;
  } else if (hidden) {
    $("#task-clear-status").textContent = `${added} shown selected.${more}`;
  }
}

/** Offers Undo for a clear that ran (#2672), as DELETE /api/tasks answered (`res`): `what` it
 * cleared ("Cleared 2 tasks"), with Undo, under the Tasks head, which brings them back (POST
 * /api/tasks/restore) for as long as the agent keeps them. An answer with nothing to undo is
 * said in a toast. */
function taskClearUndo(res, what) {
  const undo = res.undo;
  if (!undo) {
    toast(what);
    return;
  }
  offerUndo({
    key: `tasks:${undo.cleared}`, host: $("#task-clear-undo"), what, ms: undo.undo_ms,
    restore: () => api("/api/tasks/restore", { method: "POST", body: JSON.stringify({ cleared: undo.cleared }) }),
    undone: (result) => {
      state.tasks = result.tasks;
      renderTasks();
    },
    focusAfter: () => $("#tasks-h"),
  });
}

/** Clears `body` (DELETE /api/tasks's; none for Clear finished) with `button` busy, saying
 * "Clearing…": the agent's answer, or null when it refused, in its words, in `refused(message)`,
 * or when the button was busy already. */
async function taskClearSend(button, body, refused) {
  try {
    const res = await busyButton(button, "Clearing…", () => api("/api/tasks", {
      method: "DELETE", ...(body ? { body: JSON.stringify(body) } : {}),
    }));
    return res ?? null;
  } catch (err) {
    refused(err.message);
    return null;
  }
}

/** Clear finished while filters or the find hide some cards: clears at once only the finished
 * ones shown (`shown`, their keys), with Undo, saying how many the filters hide (#2672); those
 * Clear finished always keeps (failed, timed out or lost contact) stay. */
async function taskClearShownFinished(shown) {
  const finished = taskClearFinished(state.tasks);
  const picked = new Set(finished.filter((i) => shown.has(i.key)).map((i) => i.key));
  if (!picked.size) return;
  const words = taskClearWords(picked);
  const hidden = finished.length - picked.size;
  const rest = hidden ? `; ${hidden} more finished ${hidden === 1 ? "is" : "are"} hidden and stay${hidden === 1 ? "s" : ""}` : "";
  const res = await taskClearSend($("#clear-tasks-btn"), taskClearBody(picked, state.tasks), (message) => toast(message, "error"));
  if (!res) return;
  for (const key of picked) taskClearPicked.delete(key);
  state.tasks = res.tasks;
  renderTasks();
  taskClearUndo(res, `Cleared the ${words} shown${rest}`);
}

/** Clear selected: clears at once only those picked, with Undo (#2672). */
async function clearPickedTasks() {
  if (!taskClearPicked.size || taskClearBusy) return;
  const words = taskClearWords(taskClearPicked);
  const body = taskClearBody(taskClearPicked, state.tasks);
  const sent = [...taskClearPicked];
  const button = $("#clear-selected-btn");
  taskClearBusy = true;
  $("#task-clear-error").textContent = "";
  // In the server's words, by the button; what was picked stays picked.
  const res = await taskClearSend(button, body, (message) => {
    $("#task-clear-error").textContent = message;
  });
  taskClearBusy = false;
  if (res) {
    for (const key of sent) taskClearPicked.delete(key);
    state.tasks = res.tasks;
    renderTasks();
    taskClearUndo(res, `Cleared ${words}`);
  }
  renderTaskClearBar();
  const bar = $("#task-clear-bar");
  // The bar is gone once nothing is picked: focus stays in the panel.
  if (bar.hidden) $("#tasks-h").focus();
  else if (!bar.contains(document.activeElement)) button.focus();
}

function initTaskClear() {
  $("#clear-selected-btn").addEventListener("click", clearPickedTasks);
  $("#select-failed-btn").addEventListener("click", () => taskClearSelectAll("failed"));
  $("#select-failed-head-btn").addEventListener("click", () => taskClearSelectAll("failed"));
  $("#select-finished-btn").addEventListener("click", () => taskClearSelectAll("finished"));
}
