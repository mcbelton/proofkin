// Proofkin web UI: a plan's priority and the order its owner sets by hand (#1839). Where work
// waits for room, the boss starts it by its plan's priority (urgent, high, normal or low), then
// the order its owner set by hand, then arrival.
// - A plan's card shows its priority while the plan runs or waits, urgent and high on a badge,
//   and has Priority, a menu (ui/menu.js) that changes it through POST /api/plans/{id}/priority.
// - A plan step that waits for room says where and its place: in the boss's line for its squad
//   or peer ("2nd in line for #devs", its card's `line`), or queued at a peer for a slot ("2nd in
//   line on belton-devbox", that peer's `queue`), and that it moved up a priority for waiting
//   past the limit.
// - The Plans view (ui/plans-view.js) moves a plan waiting to start, or such a step, up, down or
//   to the top within its priority, through POST /api/plans/{id}/order and
//   /api/plans/{id}/steps/{step}/order, with movePlanOrder.
// The pure helpers at the top are tested in node (tests/plan_priority.test.cjs) and read by the
// Plans view's graph (ui/plans-graph.js); the rest uses app.js helpers (el, api, toast, state,
// renderTasks, wholeWords, focusLost) and ui/menu.js's menuButton when it runs.
"use strict";

/** The priorities, the highest first: the agent's value, the word a card shows, the badge that
 * shows it (a .badge class; none for normal and low) and what choosing it does. */
const PLAN_PRIORITIES = [
  { value: "urgent", word: "Urgent", badge: "danger", hint: "Its work that waits for room starts before every other plan's" },
  { value: "high", word: "High", badge: "warn", hint: "Its work that waits for room starts before normal and low plans'" },
  { value: "normal", word: "Normal", badge: null, hint: "As a plan without a priority line: in turn with the other normal plans" },
  { value: "low", word: "Low", badge: null, hint: "Its work that waits for room starts after the other plans'" },
];

/** Priority `value` as PLAN_PRIORITIES has it: normal for none, or for one a newer agent says
 * that this page doesn't know. */
function planPriorityLevel(value) {
  return PLAN_PRIORITIES.find((p) => p.value === value) ?? PLAN_PRIORITIES[2];
}

/** How high priority `value` is: low 0, normal 1, high 2, urgent 3. */
function planPriorityRank(value) {
  return PLAN_PRIORITIES.length - 1 - PLAN_PRIORITIES.indexOf(planPriorityLevel(value));
}

/** A plan's priority from its steps' tasks (`plan_run.priority`, which the agent leaves out for
 * normal): "urgent", "high", "normal" or "low". */
function planPriorityOf(steps) {
  return planPriorityLevel(steps.find((t) => t.plan_run?.priority)?.plan_run.priority).value;
}

/** What a card says of priority `value`: "Urgent priority". */
function planPriorityWords(value) {
  return `${planPriorityLevel(value).word} priority`;
}

/** A place in line as the agent says it: "1st", "2nd", "3rd", "4th", "11th", "21st". */
function lineOrdinal(n) {
  const suffix = n % 100 >= 11 && n % 100 <= 13 ? "th" : { 1: "st", 2: "nd", 3: "rd" }[n % 10] ?? "th";
  return `${n}${suffix}`;
}

/** This agent's task of plan step `t` waiting in a peer's queue for a slot, as `peers` (GET
 * /api/state's, each with its `queue`) say: { peer, entry }, or null. */
function stepQueueEntry(t, peers) {
  for (const peer of peers ?? []) {
    const entry = (peer.queue?.tasks ?? []).find((q) => q.origin?.plan === t.plan && q.origin?.step === t.step);
    if (entry && Number.isFinite(entry.place)) return { peer, entry };
  }
  return null;
}

/** Where plan step `t` waits for room and its place there, while it waits (else null): in the
 * boss's line for its squad or peer, as its card's `line` says ({ where: "line", place, of: "#devs"
 * or the peer }), else queued at a peer for a slot, as that peer's `queue` in `peers` says ({ where:
 * "peer", place, of: its name, peer: its id, ranked: whether it starts its queue by rank, else
 * first in, first out, where `place` counts only this agent's tasks }); each with the priority it
 * waits at, whether that is above its plan's (`raised`: it waited past the limit), and whether the
 * peer ranks it as normal among other bosses' tasks though it is higher (`asNormal`: this agent
 * isn't the peer's owner's own). */
function stepInLine(t, peers) {
  if (t.plan == null || t.step == null) return null;
  if (t.status !== "waiting" && !(t.status === "running" && t.progress?.phase === "queued")) return null;
  const line = t.card?.line;
  if (line && Number.isFinite(line.place)) {
    return {
      where: "line", place: line.place, of: String(line.of ?? ""), peer: null, ranked: true,
      priority: planPriorityLevel(line.priority).value, raised: Boolean(line.raised), asNormal: false,
    };
  }
  const queued = stepQueueEntry(t, peers);
  if (!queued) return null;
  const priority = planPriorityLevel(queued.entry.rank?.priority).value;
  return {
    where: "peer", place: queued.entry.place, of: String(queued.peer.name ?? ""), peer: queued.peer.id ?? null,
    // The name the page shows that peer by, when it has one (#1890).
    ...(queued.peer.shown_as ? { shownOf: String(queued.peer.shown_as) } : {}),
    ranked: Boolean(queued.peer.queue.ranked), priority,
    raised: planPriorityRank(priority) > planPriorityRank(t.plan_run?.priority),
    asNormal: Boolean(queued.entry.as_normal),
  };
}

/** What a peer says of a task of this agent's whose priority it ranks as normal among other
 * bosses' tasks, this agent not being its owner's own (#1839). */
const PEER_AS_NORMAL = "normal among other bosses' tasks";

/** What a step's card says of its place (stepInLine's `spot`): "2nd in line for #devs", "2nd in
 * line on belton-devbox" (", which ranks it as normal among other bosses' tasks" when it does), or
 * on an older peer, which starts its queue first in, first out and says nothing of other bosses'
 * tasks, "2nd of your steps in line on old-peer". */
function stepInLineText(spot) {
  const place = lineOrdinal(spot.place);
  if (spot.where === "line") return `${place} in line for ${spot.of}`;
  const peer = spot.shownOf || spot.of;
  if (!spot.ranked) return `${place} of your steps in line on ${peer}`;
  return `${place} in line on ${peer}${spot.asNormal ? `, which ranks it as ${PEER_AS_NORMAL}` : ""}`;
}

/** What a step's card says once it moved up a priority for waiting past the limit (stepInLine's
 * `spot`): "moved up to high for waiting long"; null when it didn't. */
function stepRaisedText(spot) {
  return spot?.raised ? `moved up to ${spot.priority} for waiting long` : null;
}

// ---------- the cards and their requests ----------
/** Priority changes under way, by plan: its Priority menu says "Saving…", in Tasks and in the
 * Plans view, while the cards are drawn again. */
const planPriorityRequests = new Map();
/** Why changing a plan's priority from its card in Tasks failed, in the agent's words, by plan,
 * until it is tried again. */
const planPriorityErrors = new Map();
/** Moves under way in the Plans view, by what they move ("plan:7", "step:7:fix"): the way it
 * moves ("up", "down" or "top"), whose button says "Moving…". */
const planOrderRequests = new Map();

/** What a plan's card in Tasks shows of priority `value` beside its title: a badge for urgent
 * and high, else its words, muted; its tooltip says what it does. */
function planPriorityBadge(value) {
  const level = planPriorityLevel(value);
  return el("span", {
    class: level.badge ? `badge ${level.badge} plan-priority` : "plan-priority muted small",
    "data-priority": level.value, title: level.hint, text: planPriorityWords(level.value),
  });
}

/** The Priority menu's choices for plan `planId`, whose priority is `value`: each priority with
 * what it does, the plan's checked; another one changes it (setPlanPriority with `opts`). */
function planPriorityItems(planId, value, opts = {}) {
  return PLAN_PRIORITIES.map((level) => ({
    text: level.word, hint: level.hint, checked: level.value === value,
    onclick: () => (level.value === value ? undefined : setPlanPriority(planId, level.value, opts)),
  }));
}

/** Priority, the menu on plan `planId`'s card in Tasks: a setting, named so for the plan, that
 * says "Saving…" (disabled) while a change runs. */
function planPriorityMenu(planId, value) {
  const busy = planPriorityRequests.get(planId);
  return menuButton({
    id: `plan-priority-${planId}`,
    label: busy ?? "Priority",
    ariaLabel: `${busy ? "Saving priority" : "Priority"} for plan ${planId}`,
    title: "Change the plan's priority: its work that waits for room starts in that order, and its steps that run go on",
    disabled: Boolean(busy),
    items: planPriorityItems(planId, value),
  });
}

/** What plan `planId`'s card in Tasks shows of its priority while it runs or waits (`going`), its
 * steps `steps`: beside its title its priority (`badge`), among its buttons Priority (`menu`), and
 * under its head why the last change failed (`error`); nothing once it ended. */
function planPriorityParts(planId, steps, going) {
  if (!going) return { badge: null, menu: null, error: null };
  const value = planPriorityOf(steps);
  const error = planPriorityErrors.get(planId);
  return {
    badge: planPriorityBadge(value),
    menu: planPriorityMenu(planId, value),
    error: error ? el("p", { class: "form-error plan-priority-error", role: "alert", text: error }) : null,
  };
}

/** Changes plan `planId`'s priority to `value` (POST /api/plans/{id}/priority); its steps that
 * run go on. Its Priority says "Saving…" while it does, in Tasks and in the Plans view. From
 * Tasks, the agent's answer shows in a toast and a refusal on the plan's card, the focus back on
 * its Priority; from the Plans view, both go to `said(text, failed)`, and the focus stays where
 * that view keeps it. */
async function setPlanPriority(planId, value, { said = null } = {}) {
  if (planPriorityRequests.has(planId)) return;
  planPriorityRequests.set(planId, "Saving…");
  planPriorityErrors.delete(planId);
  renderTasks();
  try {
    const result = await api(`/api/plans/${planId}/priority`, { method: "POST", body: JSON.stringify({ priority: value }) });
    if (said) said(result.message ?? "", false);
    else if (result.message) toast(result.message);
  } catch (err) {
    if (said) said(err.message, true);
    else planPriorityErrors.set(planId, err.message);
  } finally {
    planPriorityRequests.delete(planId);
    renderTasks();
    // Back on its Priority, drawn again, unless the focus went elsewhere meanwhile.
    const active = document.activeElement;
    if (!said && (focusLost() || !active.isConnected)) document.getElementById(`plan-priority-${planId}`)?.focus();
  }
}

/** The line on plan step `t`'s card in Tasks that says where it waits for room and its place
 * (#1839), and that it moved up a priority for waiting past the limit; null while it doesn't wait
 * for room. */
function stepInLineNode(t) {
  const spot = stepInLine(t, state.peers);
  if (!spot) return null;
  const text = [stepInLineText(spot), stepRaisedText(spot)].filter(Boolean).join(" · ");
  return el("p", { class: "task-activity step-line", "data-where": spot.where }, ...wholeWords(text));
}

/** Moves plan `planId`, which waits to start, `to` ("up", "down" or "top") among the plans
 * waiting at its priority (POST /api/plans/{id}/order); with `step`, moves that step of it, which
 * waits for room, among the steps waiting where it does at its priority (POST
 * /api/plans/{id}/steps/{step}/order), in the boss's line or in its peer's queue. Its buttons say
 * so while it runs; the agent's answer, or its refusal, goes to `said(text, failed)`. */
async function movePlanOrder(planId, step, to, said) {
  const key = step == null ? `plan:${planId}` : `step:${planId}:${step}`;
  if (planOrderRequests.has(key)) return;
  planOrderRequests.set(key, to);
  renderTasks();
  try {
    const path = step == null ? `/api/plans/${planId}/order` : `/api/plans/${planId}/steps/${encodeURIComponent(step)}/order`;
    const result = await api(path, { method: "POST", body: JSON.stringify({ to }) });
    said(result.message ?? "", false);
  } catch (err) {
    said(err.message, true);
  } finally {
    planOrderRequests.delete(key);
    renderTasks();
  }
}
