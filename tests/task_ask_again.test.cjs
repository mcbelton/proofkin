// Cases for Ask again on a chat question's card in Tasks (ui/task-ask-again.js, #1808), run by
// tests/ui.rs: what it offers on which card, then the Tasks card as the page draws it (app.js's
// own renderTasks, taskNode, planNode, $, el and api, on the small fake page of
// tests/fake-page.cjs), with the agent's answers to POST /api/chat/ask played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
let answer = () => assert.fail("no request was expected");
let gate = Promise.resolve();
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body };
    requests.push(request);
    await gate;
    const { status = 200, body } = answer(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { tasks: [], runs: [], peers: [] },
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  resumeOffer: () => ({}), resumeCardLine: () => null, icon: () => null, ICONS: {},
  resumeAnd: (words) => words.join(" and "), autoResumeEnabled: true,
  renderSquads: () => {}, loadBadge: () => null, setTimeout, clearTimeout, console,
  renderMergeCard() {},
  workiqWho: () => "Microsoft 365 Copilot",
  // A thumbnail's image isn't fetched here.
  imageShow() {},
  // The page scrolls to the card and focuses it.
  showStep: (id) => document.querySelector(`[data-task="${id}"]`)?.focus(),
  chat: { thread: { turns: [] } },
});
for (const file of ["markdown.js", "plan-family.js", "task-clear.js", "task-ask-again.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const inPage = vm.runInContext("taskAskAgainOffer", sandbox);
// What the page's own realm made, as plain objects of this one.
const offer = (t) => JSON.parse(JSON.stringify(inPage(t)));
mount(index, "section", 'aria-labelledby="tasks-h"');

// ---------- the tasks ----------
const PEER = "b".repeat(64);
const asked = { target: PEER, provider: "copilot", model: "echo-other", effort: "high" };
const task = (id, status, more = {}) => ({
  id, status, provider: "copilot", target: "bob", prompt: `question ${id}`, started_ms: 1000 + id,
  finished_ms: status === "running" ? undefined : 2000 + id, ...more,
});
const tasks = () => [
  task(1, "done", { chat: asked }),
  task(2, "running", { chat: asked }),
  task(3, "cancelled", { chat: asked, output: "The agent stopped before this finished." }),
  task(4, "failed", { chat: asked, images: [{ name: "shot.png", url: "/api/tasks/4/images/0" }] }),
  task(5, "failed", { output: "a task from Run task" }),
  task(6, "failed", { chat: { target: "workiq" }, workiq: true, target: "workiq" }),
  task(10, "failed", { plan: 10, step: "a", output: "the step failed" }),
  task(12, "failed", { chat: { ...asked, quote_labels: ["Confidential"] } }),
];

// ---------- what each card offers ----------
function offerCases() {
  const [done, running, cancelled, images, plain, workiq, step] = tasks();
  // A cancelled chat question asks the same responder the same question, with the same
  // provider, model and effort, naming the task it repeats.
  assert.deepEqual(offer(cancelled), {
    body: {
      target: PEER, prompt: "question 3", provider: "copilot", model: "echo-other", effort: "high",
      lookup_context: false, repeats: 3,
    },
  });
  // Its defaults stay defaults.
  assert.deepEqual(offer({ ...cancelled, chat: { target: "local", provider: "codex" } }).body,
    { target: "local", prompt: "question 3", provider: "codex", model: null, effort: null, lookup_context: false, repeats: 3 });
  // Microsoft 365 answers without a model.
  assert.deepEqual(offer(workiq), { body: { target: "workiq", prompt: "question 6", repeats: 6 } });
  // A question with images is asked again from Chat.
  assert.deepEqual(offer(images), { images: true });
  // Nothing on a done or running one, a plan step, a task not sent through Chat, or one asked
  // again already.
  for (const t of [done, running, step, { ...step, chat: asked }, plain, { ...cancelled, asked_again: 9 }]) {
    assert.equal(offer(t), null, `task ${t.id}`);
  }
}

// ---------- the cards ----------
const list = $("#task-list");
const card = (id) => list.querySelector(`[data-task="${id}"]`);
const button = (id) => list.querySelector(`[data-ask-again="${id}"]`);
const text = (node) => node.textContent;

async function cardCases() {
  sandbox.state.tasks = tasks();
  sandbox.renderTasks();
  // Ask again only on the cancelled and failed chat questions without images.
  assert.deepEqual(list.querySelectorAll("[data-ask-again]").map((b) => b.getAttribute("data-ask-again")), ["6", "3"]);
  for (const id of [1, 2, 4, 5]) assert.ok(card(id), `card ${id}`);
  assert.equal(list.querySelector('[data-plan="10"] [data-ask-again]'), null, "a plan step keeps its own resume");
  assert.equal(text(button(3)), "Ask again");
  assert.equal(button(3).getAttribute("type"), "button");
  assert.equal(button(3).getAttribute("aria-label"), "Ask again: task #3's question");
  assert.match(button(3).getAttribute("title"), /same responder .* same provider, model and effort/);
  // The question with images says to ask it again from Chat.
  assert.ok(text(card(4)).includes("ask it again from Chat"), text(card(4)));
  assert.match(text(card(12)), /quote the answer again in Chat/);

  // Ask again asks once through /api/chat/ask; while it runs, its button says so.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  answer = (r) => {
    assert.equal(r.method, "POST");
    assert.equal(r.path, "/api/chat/ask");
    assert.deepEqual(JSON.parse(r.body), offer(tasks()[2]).body);
    return { body: { ...task(11, "running", { chat: { ...asked, repeats: 3 } }), context: { status: "skipped", excerpts: [] } } };
  };
  button(3).focus();
  const clicked = fire(button(3), "click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(text(button(3)), "Asking…");
  // Busy, it is aria-disabled, never disabled, and keeps the focus (#2670).
  assert.equal(button(3).getAttribute("aria-disabled"), "true");
  assert.ok(!button(3).disabled);
  assert.equal(document.activeElement, button(3), "the busy button keeps the focus");
  button(3).click();
  open();
  await clicked;
  gate = Promise.resolve();
  assert.equal(requests.length, 1, "a second click while it asks sends nothing");
  // The new card links back to the question it repeats, the old one says it was asked again,
  // and focus goes to the new card.
  const added = sandbox.state.tasks.find((t) => t.id === 11);
  assert.ok(added && !("context" in added), "the new task is in the list");
  assert.equal(button(3), null, "asked again once");
  assert.ok(text(card(3)).includes("Asked again (#11)"), text(card(3)));
  assert.equal(card(3).querySelector('a[href="#task-11"]').textContent, "#11");
  assert.ok(text(card(11)).includes("Asks the question of task #3 again"), text(card(11)));
  assert.ok(card(11).querySelector('a[href="#task-3"]'));
  assert.equal(button(11), null, "a running question has no Ask again");
  assert.equal(document.activeElement, card(11));
  assert.equal(toasts.at(-1), "Asked again as task #11");

  // A refusal shows on its card in the agent's words, with focus back on Ask again.
  const refusal = "That responder is unavailable. Context is unavailable.";
  answer = () => ({ status: 400, body: { error: refusal } });
  await fire(button(6), "click");
  const error = card(6).querySelector(".form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(text(error), refusal);
  assert.equal(text(button(6)), "Ask again");
  assert.ok(!button(6).disabled);
  assert.equal(document.activeElement, button(6));
  assert.equal(sandbox.state.tasks.find((t) => t.id === 6).asked_again, undefined);

  // The agent turns it away because it restarts in a moment to finish its upgrade (#1800): its
  // words show on the card as a notice to ask again once it's back, not as a failure, and Ask
  // again stays.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
  answer = () => ({ status: 503, body: { error: restarting, restarting: true } });
  await fire(button(6), "click");
  const notice = card(6).querySelector(".form-error .restarting-notice");
  assert.ok(notice, "a notice, not an error");
  assert.equal(text(notice), restarting);
  assert.equal(text(button(6)), "Ask again");
  assert.ok(!button(6).disabled);
  assert.equal(document.activeElement, button(6));
  // A refusal for another reason is an error again.
  answer = () => ({ status: 503, body: { error: refusal } });
  await fire(button(6), "click");
  assert.equal(card(6).querySelector(".restarting-notice"), null);
  assert.equal(text(card(6).querySelector(".form-error")), refusal);
}

async function summaryCases() {
  const cancelled = tasks()[2];
  const { prompt, output, ...fields } = cancelled;
  const summary = { ...fields, title: "Short title", has_output: true };
  const draw = (t) => {
    sandbox.state.tasks = [t];
    sandbox.renderTasks();
  };
  const toggle = (open) => {
    const details = card(3).querySelector(".task-details");
    details.open = open;
    return fire(details, "toggle");
  };
  const sent = requests.length;
  draw(summary);
  assert.equal(button(3), null, "a title isn't a prompt to ask again");
  let release;
  gate = new Promise((resolve) => { release = resolve; });
  answer = () => ({ body: cancelled });
  const loading = toggle(true);
  draw({ ...summary });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(requests.slice(sent).map((r) => r.path), ["/api/tasks/3"], "redrawing shares the pending read");
  assert.match(text(card(3)), /Loading task/);
  release();
  await loading;
  assert.ok(text(card(3)).includes(output), "the read fills the redrawn card");
  assert.ok(button(3));
  answer = (r) => {
    assert.equal(JSON.parse(r.body).prompt, prompt, "Ask again sends the full prompt");
    return { status: 400, body: { error: "Not available" } };
  };
  await fire(button(3), "click");
  assert.equal(text(card(3).querySelector(".form-error")), "Not available");
  assert.equal(requests.length, sent + 2, "button redraws don't fetch the task again");

  // A changed summary replaces a pending read. A late result must not replace the new error.
  await toggle(false);
  gate = new Promise((resolve) => { release = resolve; });
  const stale = toggle(true);
  await new Promise((resolve) => setImmediate(resolve));
  gate = Promise.resolve();
  answer = () => ({ status: 404, body: { error: "No such task." } });
  draw({ ...summary, finished_ms: summary.finished_ms + 1 });
  await new Promise((resolve) => setImmediate(resolve));
  answer = () => ({ body: cancelled });
  release();
  await stale;
  assert.equal(text(card(3).querySelector(".task-details .form-error")), "No such task.");
  assert.equal(button(3), null);
  assert.equal(requests.length, sent + 4, "one new read per opening or changed summary");
}

(async () => {
  offerCases();
  await cardCases();
  await summaryCases();
  console.log("ok: Ask again asks a cancelled or failed chat question again with its choices and links the two cards");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
