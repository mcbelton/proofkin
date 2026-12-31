// Proofkin web UI: Ask again on a chat question's card in Tasks (#1808). A question sent
// through Chat (a task with no plan that keeps what it asked, `chat`) that failed or was
// cancelled has Ask again: it asks the same responder the same question, with the same
// provider, model and effort, through POST /api/chat/ask with `repeats`, its task ID. One with
// images says to ask it again from Chat: they aren't sent again from here. The new task's card
// links back to the one it repeats, and that one says it was asked again (#N). Plan steps keep
// Run it again, in Resume… (ui/resume.js). The pure helpers at the top are tested in node
// (tests/task_ask_again.test.cjs); the rest uses app.js helpers (el, api, toast, state,
// upsertTask, renderTasks, showStep) when it runs.
"use strict";

/** The tasks whose Ask again request runs, by ID. */
const taskAskAgainBusy = new Set();
/** Why Ask again failed, by task ID, until it is tried again: the agent's words, and whether it
 * is restarting in a moment (a notice to ask again then, not a failure, #1800). */
const taskAskAgainErrors = new Map();

/** What the card of a question with images says, in place of Ask again. */
const TASK_ASK_AGAIN_IMAGES = "This question had images, which aren't kept to ask it again: ask it again from Chat.";

/** What card `t` offers to ask its question again: null for nothing (a plan step, a task not
 * sent through Chat, a running or done one, or one asked again already), { quote: true } or
 * { images: true } when it must be asked from Chat, else { body }, what Ask again sends. A model's
 * question is asked again without looking up context in peers' notes, so no peer is sent its
 * words again without a new preview. */
function taskAskAgainOffer(t) {
  if (t.plan != null || !t.chat || !["failed", "cancelled"].includes(t.status) || t.asked_again != null) return null;
  if (t.chat.quote_labels?.length) return { quote: true };
  if (t.images?.length) return { images: true };
  const { target, provider, model, effort } = t.chat;
  // Microsoft 365 answers without a model.
  const choices = provider ? { provider, model: model ?? null, effort: effort ?? null, lookup_context: false } : {};
  return { body: { target, prompt: t.prompt, ...choices, repeats: t.id } };
}

// ---------- the card ----------
/** A link to task `id`'s card in Tasks. */
function taskAskAgainLink(id) {
  return el("a", {
    href: `#task-${id}`,
    onclick: (e) => { e.preventDefault(); showStep(id); },
  }, `#${id}`);
}

/** What card `t` shows of Ask again: the question it asks again, that it was asked again, and
 * Ask again (with why it failed, if it did) or why it is asked again from Chat. */
function taskAskAgainNodes(t) {
  const nodes = [];
  if (t.chat?.repeats != null) {
    nodes.push(el("p", { class: "task-meta" }, "Asks the question of task ", taskAskAgainLink(t.chat.repeats), " again"));
  }
  if (t.asked_again != null) {
    nodes.push(el("p", { class: "task-meta" }, "Asked again (", taskAskAgainLink(t.asked_again), ")"));
  }
  const offer = taskAskAgainOffer(t);
  if (offer?.quote) nodes.push(el("p", { class: "muted small", text: "This question quoted Microsoft 365 content: quote the answer again in Chat." }));
  else if (offer?.images) nodes.push(el("p", { class: "muted small", text: TASK_ASK_AGAIN_IMAGES }));
  else if (offer) {
    const busy = taskAskAgainBusy.has(t.id);
    nodes.push(el("div", { class: "task-actions" }, el("button", {
      type: "button", class: "btn small", "data-ask-again": t.id, "data-icon": "refresh", ...drawnBusy(busy),
      title: "Ask the same responder this question again, with the same provider, model and effort",
      "aria-label": busy ? null : `Ask again: task #${t.id}'s question`,
      onclick: () => askTaskAgain(t),
    }, busy ? "Asking…" : "Ask again")));
    const error = taskAskAgainErrors.get(t.id);
    if (error?.restarting) {
      nodes.push(el("p", { class: "form-error", role: "alert" }, el("span", { class: "restarting-notice", text: error.message })));
    } else if (error) nodes.push(el("p", { class: "form-error", role: "alert", text: error.message }));
  }
  return nodes;
}

/** Ask again on card `t`: asks its question again, then focus goes to the new task's card; a
 * refusal shows on the card, in the agent's words, with focus back on Ask again. */
async function askTaskAgain(t) {
  const offer = taskAskAgainOffer(t);
  if (!offer?.body || taskAskAgainBusy.has(t.id)) return;
  const button = () => document.querySelector(`[data-ask-again="${t.id}"]`);
  // Drawn again, busy (#2670): the button keeps the focus it had.
  const focused = document.activeElement === button();
  taskAskAgainBusy.add(t.id);
  taskAskAgainErrors.delete(t.id);
  renderTasks();
  if (focused) button()?.focus();
  let asked = null;
  try {
    const { context, ...task } = await api("/api/chat/ask", { method: "POST", body: JSON.stringify(offer.body) });
    asked = task;
    // The live stream may have brought both already.
    const old = state.tasks.find((x) => x.id === t.id);
    if (old && old.asked_again == null) old.asked_again = task.id;
    if (!state.tasks.some((x) => x.id === task.id)) upsertTask(task);
    toast(`Asked again as task #${task.id}`);
  } catch (err) {
    taskAskAgainErrors.set(t.id, { message: err.message, restarting: isRestarting(err) });
  } finally {
    taskAskAgainBusy.delete(t.id);
    renderTasks();
    if (asked) showStep(asked.id);
    else button()?.focus();
  }
}
