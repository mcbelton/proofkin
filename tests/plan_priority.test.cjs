// Cases for a plan's priority and its steps' places in line in Tasks (ui/plan-priority.js,
// #1839), run by tests/ui.rs, a section each:
// - `helpers`: the pure helpers, which the Plans view's graph reads too: a plan's priority from
//   its steps' tasks, places in words, and where a step waits for room;
// - `card`: a plan's card in Tasks as the page draws it (app.js's own renderTasks and planNode,
//   ui/menu.js's menuButton, on the small fake page of tests/fake-page.cjs, in the Tasks section of
//   ui/index.html): its priority beside its title, urgent and high on a badge, and its Priority
//   menu, the agent's answers to POST /api/plans/{id}/priority played by a fake fetch; the list
//   isn't drawn again under the open menu;
// - `line`: a step's card saying where it waits for room and its place, and that it moved up a
//   priority for waiting long.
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
  renderMergeCard() {}, stepMovable: () => false, showStep() {},
  // A menu (ui/menu.js) is placed in the window, measured again in the next frame.
  innerWidth: 1600, innerHeight: 1000, requestAnimationFrame: () => 0,
});
for (const file of ["plan-family.js", "task-clear.js", "menu.js", "plan-priority.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
mount(index, "section", 'aria-labelledby="tasks-h"');
/// What the page's own realm made, as plain values of this one.
const call = (name, ...args) => JSON.parse(JSON.stringify(vm.runInContext(name, sandbox)(...args)) ?? "null");

// ---------- the tasks ----------
/// Plan `plan`'s step `step` as GET /api/state gives it: `status`, at its plan's `priority` (left
/// out for normal, as the agent does), with `more`. While it goes on, its plan can be paused and
/// its priority changed (#5226).
const step = (id, plan, name, status, priority = null, more = {}) => ({
  id, plan, step: name, status, provider: "copilot", target: "belton-devbox:app", prompt: `Do ${name}.`, started_ms: 1000 + id,
  ...(["running", "waiting"].includes(status) ? {} : { finished_ms: 2000 + id }),
  plan_run: {
    started_ms: 1000, ...(priority ? { priority } : {}),
    ...(["running", "waiting"].includes(status) ? { actions: ["pause", "priority", "cancel"] } : {}),
  }, ...more,
});
/// Queued at `peer` for a slot, as its card says while its peer says so.
const atPeer = (peer) => ({ target: `${peer}:app`, progress: { phase: "queued", text: `waiting for a free slot on ${peer}` } });
/// In the boss's line for #devs, at `place`, waiting at `priority`.
const inLine = (place, priority, raised = false) => ({
  target: "#devs:app", squad: "devs", progress: { phase: "queued", waiting: "other", text: "waiting for its turn" },
  card: { line: { place, of: "#devs", priority, ...(raised ? { raised: true } : {}) } },
});
/// Peer `name`'s queue: whether it starts it by rank, and this agent's tasks there (`entries`:
/// [place, plan, step, priority, whether it ranks it as normal among other bosses' tasks]).
const peer = (id, name, ranked, entries) => ({
  id, name, capabilities: ["copilot"], queue: {
    peer: name, ranked, queued: entries.length,
    tasks: entries.map(([place, plan, s, priority, asNormal], i) => ({
      task_id: 100 + i, place, origin: { run: `r${plan}`, plan, step: s }, rank: priority ? { priority, place } : { place },
      ...(asNormal ? { as_normal: true } : {}),
    })),
  },
});
const peers = () => [
  peer("p1", "belton-devbox", true, [[1, 30, "fix", "urgent"], [2, 31, "perf", "urgent"], [3, 32, "docs"]]),
  peer("p2", "carols-box", true, [[2, 36, "lent", "urgent", true]]),
  peer("p5", "old-peer", false, [[1, 33, "old"]]),
];

function helperCases() {
  // A plan's priority from its steps' tasks: normal when they say none, or one this page doesn't
  // know (a newer agent's).
  const of = (...priorities) => call("planPriorityOf", priorities.map((p) => ({ plan_run: p ? { priority: p } : {} })));
  assert.deepEqual([of("urgent"), of(null, "high"), of(null), of("low"), of("critical")], ["urgent", "high", "normal", "low", "normal"]);
  assert.deepEqual(["urgent", "high", "normal", "low", undefined].map((p) => call("planPriorityWords", p)),
    ["Urgent priority", "High priority", "Normal priority", "Low priority", "Normal priority"]);
  assert.deepEqual(["low", "normal", "high", "urgent"].map((p) => call("planPriorityRank", p)), [0, 1, 2, 3]);
  // Places as the agent says them.
  assert.deepEqual([1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 101, 111, 112].map((n) => call("lineOrdinal", n)),
    ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd", "101st", "111th", "112th"]);

  // Where a step waits for room: in the boss's line, as its card's `line` says it ...
  const spot = (t) => call("stepInLine", t, peers());
  assert.deepEqual(spot(step(1, 20, "check", "waiting", null, inLine(1, "high", true))),
    { where: "line", place: 1, of: "#devs", peer: null, ranked: true, priority: "high", raised: true, asNormal: false });
  // ... or queued at a peer, as that peer's queue says, at the priority it was told: above its
  // plan's once it waited past the limit.
  assert.deepEqual(spot(step(2, 32, "docs", "running", null, atPeer("belton-devbox"))),
    { where: "peer", place: 3, of: "belton-devbox", peer: "p1", ranked: true, priority: "normal", raised: false, asNormal: false });
  assert.equal(spot(step(3, 31, "perf", "running", "high", atPeer("belton-devbox"))).raised, true, "urgent over its plan's high");
  assert.equal(spot(step(4, 30, "fix", "running", "urgent", atPeer("belton-devbox"))).raised, false);
  // A peer whose owner doesn't count this agent's priority against other bosses' tasks ranks it as
  // normal among them, and says so.
  assert.deepEqual(spot(step(10, 36, "lent", "running", "urgent", atPeer("carols-box"))),
    { where: "peer", place: 2, of: "carols-box", peer: "p2", ranked: true, priority: "urgent", raised: false, asNormal: true });
  // On an older peer, which starts its queue first in, first out.
  assert.deepEqual(spot(step(5, 33, "old", "running", null, atPeer("old-peer"))),
    { where: "peer", place: 1, of: "old-peer", peer: "p5", ranked: false, priority: "normal", raised: false, asNormal: false });
  // None for a step that runs, ended, or isn't a plan's, nor one no line or queue has.
  const running = step(6, 32, "docs", "running", null, { progress: { phase: "running", text: "the model is working" } });
  assert.deepEqual([running, step(7, 32, "docs", "done"), { ...step(8, 32, "docs", "waiting"), plan: null }, step(9, 40, "x", "waiting")].map(spot),
    [null, null, null, null]);
  // What its card says.
  const text = (s) => [call("stepInLineText", s), call("stepRaisedText", s)];
  assert.deepEqual(text(spot(step(1, 20, "check", "waiting", null, inLine(2, "high", true)))),
    ["2nd in line for #devs", "moved up to high for waiting long"]);
  assert.deepEqual(text(spot(step(2, 32, "docs", "running", null, atPeer("belton-devbox")))), ["3rd in line on belton-devbox", null]);
  assert.deepEqual(text(spot(step(10, 36, "lent", "running", "urgent", atPeer("carols-box")))),
    ["2nd in line on carols-box, which ranks it as normal among other bosses' tasks", null]);
  assert.deepEqual(text(spot(step(5, 33, "old", "running", null, atPeer("old-peer")))), ["1st of your steps in line on old-peer", null]);
}

// ---------- the cards ----------
const list = $("#task-list");
const card = (plan) => list.querySelector(`[data-plan="${plan}"]`);
const head = (plan) => card(plan).children.find((c) => c.className === "plan-head");
const menuButtonOf = (plan) => card(plan).querySelector(`#plan-priority-${plan}`);
const menuOf = (plan) => $(`#plan-priority-${plan}-menu`);
const choices = (plan) => menuOf(plan).querySelectorAll("[role=menuitemradio]")
  .map((item) => `${item.getAttribute("aria-checked") === "true" ? "*" : ""}${item.querySelector(".menu-text").children[0].textContent}`);
const item = (plan, word) => menuOf(plan).querySelectorAll("[role=menuitemradio]")
  .find((i) => i.querySelector(".menu-text").children[0].textContent === word);
/// Lets what the page started (a request, and what follows it) end.
const settle = async () => {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
const show = (tasks) => {
  sandbox.state.tasks = tasks;
  sandbox.renderTasks();
};
const plans = () => [
  step(70, 7, "a", "running", "urgent"),
  step(80, 8, "a", "waiting", "high"),
  step(90, 9, "a", "running"),
  step(100, 10, "a", "waiting", "low"),
  step(110, 11, "a", "done", "urgent"),
  { ...step(120, 12, "lead", "running", "urgent"), for_peer: "carol" },
];

async function cardCases() {
  show(plans());
  // Beside its title, while it runs or waits: urgent and high on a badge, normal and low in muted
  // words; each saying what it does in its tooltip. None once it ended, nor on a team run this
  // agent leads for a peer.
  const priority = (plan) => {
    const shown = head(plan).querySelector(".plan-priority");
    return shown ? [shown.textContent, shown.className, shown.getAttribute("data-priority")] : null;
  };
  assert.deepEqual([7, 8, 9, 10, 11, 12].map(priority), [
    ["Urgent priority", "badge danger plan-priority", "urgent"],
    ["High priority", "badge warn plan-priority", "high"],
    ["Normal priority", "plan-priority muted small", "normal"],
    ["Low priority", "plan-priority muted small", "low"],
    null, null,
  ]);
  assert.equal(head(7).querySelector(".plan-priority").getAttribute("title"), "Its work that waits for room starts before every other plan's");
  assert.equal(head(7).querySelector(".plan-priority").previousElementSibling.className, "task-title", "beside its title");
  assert.equal(head(7).querySelector(".task-title").textContent, "Plan 7 · started T1000", "its title as it was, with its plan's own start");

  // Priority, among its buttons after Pause plan: a menu of the four priorities, the plan's
  // checked, each with what it does, named for its plan; none once it ended or for a lead's run.
  const button = menuButtonOf(9);
  assert.deepEqual([button.textContent, button.getAttribute("aria-label"), button.getAttribute("aria-haspopup"), button.disabled],
    ["Priority", "Priority for plan 9", "menu", false]);
  assert.equal(button.getAttribute("title"), "Change the plan's priority: its work that waits for room starts in that order, and its steps that run go on");
  assert.equal(button.parentNode.previousElementSibling.getAttribute("data-pause"), "9:", "after Pause plan");
  assert.deepEqual(choices(9), ["Urgent", "High", "*Normal", "Low"]);
  assert.deepEqual(menuOf(9).querySelectorAll(".menu-hint").map((h) => h.textContent), [
    "Its work that waits for room starts before every other plan's",
    "Its work that waits for room starts before normal and low plans'",
    "As a plan without a priority line: in turn with the other normal plans",
    "Its work that waits for room starts after the other plans'",
  ]);
  assert.deepEqual([7, 8, 10].map((plan) => choices(plan).find((c) => c.startsWith("*"))), ["*Urgent", "*High", "*Low"]);
  assert.deepEqual([11, 12].map(menuButtonOf), [null, null]);

  // Open (its button pressed), its plan's priority has the focus; the list isn't drawn again under
  // it (a step of its plan and another plan's task come), only once it closes, the focus back on
  // its Priority.
  const openMenu = (plan) => {
    menuButtonOf(plan).focus();
    menuOf(plan).showPopover();
  };
  openMenu(9);
  assert.equal(menuButtonOf(9).getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, item(9, "Normal"));
  const drawn = card(9);
  show([...plans(), step(91, 9, "b", "waiting"), step(130, 13, "b", "running")]);
  assert.equal(card(9), drawn, "not drawn under the open menu");
  assert.equal(card(13), null);
  menuOf(9).hidePopover();
  assert.notEqual(card(9), drawn, "drawn again once it closed");
  assert.ok(card(13));
  assert.equal(document.activeElement, menuButtonOf(9));

  // Its plan's own priority sends nothing.
  openMenu(9);
  await fire(item(9, "Normal"), "click");
  await settle();
  assert.deepEqual(requests, []);
  // Another sends POST /api/plans/9/priority, the menu saying so while it does, and the agent's
  // answer in a toast; the focus back on Priority.
  const message = "Plan 9's priority is now high (was normal): its work that waits for room starts in that order; its steps that run go on.";
  let open;
  gate = new Promise((resolve) => {
    open = resolve;
  });
  answer = (r) => {
    assert.deepEqual([r.method, r.path, JSON.parse(r.body)], ["POST", "/api/plans/9/priority", { priority: "high" }]);
    return { body: { message, priority: "high" } };
  };
  openMenu(9);
  const chosen = fire(item(9, "High"), "click");
  await settle();
  assert.deepEqual([menuButtonOf(9).textContent, menuButtonOf(9).disabled, menuButtonOf(9).getAttribute("aria-label")],
    ["Saving…", true, "Saving priority for plan 9"]);
  open();
  await chosen;
  await settle();
  gate = Promise.resolve();
  assert.equal(requests.length, 1);
  assert.deepEqual(toasts.splice(0), [message]);
  assert.deepEqual([menuButtonOf(9).textContent, menuButtonOf(9).disabled], ["Priority", false]);
  assert.equal(document.activeElement, menuButtonOf(9));
  // The agent sends the plan at high: its card shows it on a badge, and the menu checks it.
  show(plans().map((t) => (t.plan === 9 ? { ...t, plan_run: { ...t.plan_run, priority: "high" } } : t)));
  assert.deepEqual(priority(9), ["High priority", "badge warn plan-priority", "high"]);
  assert.deepEqual(choices(9), ["Urgent", "*High", "Normal", "Low"]);

  // A refusal shows under the card's head, in the agent's words, until it is tried again.
  answer = () => ({ status: 409, body: { error: "plan 9's priority is urgent already" } });
  openMenu(9);
  await fire(item(9, "Urgent"), "click");
  await settle();
  const error = card(9).querySelector(".form-error");
  assert.deepEqual([error.textContent, error.getAttribute("role"), error.previousElementSibling, error.className],
    ["plan 9's priority is urgent already", "alert", head(9), "form-error plan-priority-error"]);
  assert.deepEqual(toasts, []);
  assert.equal(document.activeElement, menuButtonOf(9));
  answer = () => ({ body: { message: "Plan 9's priority is now low (was high).", priority: "low" } });
  openMenu(9);
  await fire(item(9, "Low"), "click");
  await settle();
  assert.equal(card(9).querySelector(".form-error"), null, "gone once it was tried again");
  assert.equal(requests.length, 3);

  // #5226: Priority shows while the boss says it changes something: also for a plan whose only
  // step runs but may wait for room again. Then it goes, and the plan's priority still shows.
  const can = (...actions) => [step(90, 9, "a", "running", "high", { plan_run: { started_ms: 1000, priority: "high", actions } })];
  show(can("priority", "cancel"));
  assert.deepEqual(choices(9), ["Urgent", "*High", "Normal", "Low"]);
  show(can("cancel"));
  assert.equal(menuButtonOf(9), null);
  assert.deepEqual(priority(9), ["High priority", "badge warn plan-priority", "high"]);

  // It goes under its open menu: once that closes, the card's heading has the focus.
  const title = () => head(9).querySelector(".task-title");
  show(can("priority", "cancel"));
  openMenu(9);
  show(can("cancel"));
  menuOf(9).hidePopover();
  assert.equal(menuButtonOf(9), null);
  assert.equal(document.activeElement, title());

  // It goes while the choice is being saved: it isn't left saying so, and the refusal shows.
  show(can("priority", "cancel"));
  gate = new Promise((resolve) => {
    open = resolve;
  });
  answer = () => ({ status: 409, body: { error: "no step of plan 9 can wait for room again" } });
  openMenu(9);
  const late = fire(item(9, "Low"), "click");
  await settle();
  assert.equal(menuButtonOf(9).textContent, "Saving…");
  show(can("cancel"));
  assert.equal(menuButtonOf(9), null);
  open();
  await late;
  await settle();
  gate = Promise.resolve();
  assert.equal(card(9).querySelector(".form-error").textContent, "no step of plan 9 can wait for room again");
  assert.equal(document.activeElement, title());
  toasts.length = 0;
  requests.length = 0;
}

function lineCases() {
  sandbox.state.peers = peers();
  show([
    step(200, 20, "check", "waiting", null, inLine(1, "high", true)),
    step(201, 20, "test", "waiting", null, inLine(3, "normal")),
    step(320, 32, "docs", "running", null, atPeer("belton-devbox")),
    step(310, 31, "perf", "running", "high", atPeer("belton-devbox")),
    step(330, 33, "old", "running", null, atPeer("old-peer")),
    step(340, 34, "go", "running", null, { progress: { phase: "running", text: "the model is working" } }),
  ]);
  // A step that waits for room says where and its place, under its status, and that it moved up
  // a priority for waiting past the limit; none for a step that runs.
  const line = (id) => list.querySelector(`[data-task="${id}"] .step-line`);
  const said = (id) => line(id)?.textContent ?? null;
  assert.deepEqual([200, 201, 320, 310, 330, 340].map(said), [
    "1st in line for #devs · moved up to high for waiting long",
    "3rd in line for #devs",
    "3rd in line on belton-devbox",
    "2nd in line on belton-devbox · moved up to urgent for waiting long",
    "1st of your steps in line on old-peer",
    null,
  ]);
  assert.deepEqual([line(200).className, line(200).getAttribute("data-where"), line(320).getAttribute("data-where")],
    ["task-activity step-line", "line", "peer"]);
  // A peer's name never wraps at its hyphen.
  assert.deepEqual(line(320).querySelectorAll(".whole-word").map((w) => w.textContent), ["belton-devbox"]);
  // Its place goes once it starts.
  show([step(320, 32, "docs", "running", null, { target: "belton-devbox:app", progress: { phase: "running", text: "the model is working" } })]);
  assert.equal(said(320), null);
  sandbox.state.peers = [];
}

const sections = { helpers: helperCases, card: cardCases, line: lineCases };
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
