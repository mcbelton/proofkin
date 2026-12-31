// A running plan step's card offers Move to… (#1309): the Move dialog says its peer stops it,
// and for a pull request step that its open pull request is taken over where it goes, a review
// or CI-fix round going on there with what it changed (#1600); Move now sends the reason given
// with the move. Pause step on a pull request step whose round runs asks first, saying the round
// stops and what it hasn't committed is dropped. A running step silent for 10 minutes offers
// Restart attempt, which moves it to the peer it runs on (#4360). tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.listeners = {};
    this.value = "";
    this.open = false;
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) {
    this.children = children;
    this.value = children[0]?.attrs.value ?? "";
  }
  setAttribute(name, value) { this.attrs[name] = value; }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(name, f) { this.listeners[name] = f; }
  focus() {}
  showModal() { this.open = true; }
  close() { this.open = false; }
}

/** The dialog's elements, by selector. */
const parts = new Map();
const part = (selector) => {
  if (!parts.has(selector)) parts.set(selector, new Node("part"));
  return parts.get(selector);
};

const calls = [];
const shared = Object.assign(loadApp({}), {
  Node,
  state: {
    tasks: [], runs: [], mergeFreeze: null, squads: [{ name: "devboxes" }],
    peers: [
      { name: "worker", capabilities: ["copilot"], shares: [{ name: "app" }] },
      { name: "worker2", capabilities: ["copilot"], shares: [{ name: "app" }] },
    ],
  },
  openPlans: new Map(),
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: (selector) => part(selector),
  },
  CSS: { escape: (text) => text },
  stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "",
  resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
  planResumeParts: () => ({ actions: [], line: null }),
  externalLink: (href, text) => new Node("a", text),
  renderMarkdown: (text) => new Node("markdown", text),
  confirmDialog: async (ask) => {
    shared.asked.push(ask);
    return shared.confirms;
  },
  asked: [], confirms: true,
  toasts: [],
  renderTasks: () => {},
  // How far a running step got, as the boss says (#1600), and the move.
  soFar: {
    running: true, peer: "worker", attempt: 1, attempts: 3, progress: "attempt 1 of 3",
    when: ["now", "attempt_end"], moving_to: null,
  },
  api: async (url, options) => {
    calls.push({ url, options });
    return options?.method === "POST" ? { message: "Moving step" } : shared.soFar;
  },
});
shared.toast = (text, kind) => shared.toasts.push({ text, kind });

const card = vm.runInContext(
  [statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds ="),
    statement("const pauseRequests ="), statement("const mergeReleases ="), statement("const MOVE_WAITING_PHASES ="),
    statement("const moveDialog ="), statement("const RESTART_ATTEMPT_SILENT_SECS ="),
    "({ taskNode, submitMove })"].join(eol), shared);

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const button = (node, label) => find(node, (n) => n.tag === "button" && n.textContent === label);
const url = "https://github.com/acme/app/pull/7";
const model = (more = {}) => ({
  id: 5, step: "build", plan: 3, provider: "copilot", target: "worker:app", started_ms: 1,
  status: "running", progress: { phase: "running", text: "attempt 1 of 3: the model is working" },
  ...more,
});
const ship = (progress, more = {}) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "worker:app", started_ms: 1,
  pull_request: true, status: "running", pull: { number: 7, url },
  progress: { pull: { number: 7, url }, ...progress }, ...more,
});
const moveNow = () => card.submitMove({ preventDefault() {} }, true);
const settled = () => new Promise((resolve) => setImmediate(resolve));

(async () => {
  // A running model step offers Move to…, named with what it says first: its dialog says
  // worker stops it.
  const moving = button(card.taskNode(model(), true), "Move to…");
  assert.ok(moving, "a running step offers Move to…");
  assert.equal(moving.attrs["aria-label"], "Move to another peer or squad: step build");
  assert.equal(moving.attrs.title, "Stop this step on worker and run it on another peer or squad");
  moving.listeners.click({ currentTarget: moving });
  await settled();
  assert.equal(part("#move-dialog").open, true);
  assert.equal(part("#move-h").textContent, "Move step build of plan 3");
  assert.equal(part("#move-intro").textContent,
    "Send this step, which runs on worker, to another peer or squad. worker stops it, and it starts over there, "
    + "in the same folder.");
  assert.deepEqual(part("#move-to").children.map((o) => o.attrs.value), ["@worker2", "#devboxes"],
    "not the peer it runs on");
  assert.equal(part("#move-now").textContent, "Move now");
  // Move now sends the reason, and closes once moved.
  part("#move-why").value = "  worker is overloaded  ";
  await moveNow();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/build/move");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { to: "@worker2", why: "worker is overloaded" });
  assert.equal(part("#move-dialog").open, false);
  assert.equal(shared.toasts.at(-1).text, "Moving step");

  // Without a reason, only where it goes.
  button(card.taskNode(model(), true), "Move to…").listeners.click({ currentTarget: null });
  await settled();
  assert.equal(part("#move-why").value, "", "the reason starts empty");
  await moveNow();
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { to: "@worker2" });

  // A step that hasn't started moves as before.
  const queued = model({ progress: { phase: "queued", text: "waiting for a free slot" } });
  const unstarted = button(card.taskNode(queued, true), "Move to…");
  assert.equal(unstarted.attrs.title, "Send this step, which hasn't started, to another peer or squad");
  unstarted.listeners.click({ currentTarget: unstarted });
  assert.equal(part("#move-submit").textContent, "Move step");
  assert.match(part("#move-intro").textContent, /^Send a step that hasn't started/);

  // A pinned step waiting to upgrade moves without stopping anything on the draining peer.
  const reason = "waits for worker to upgrade to v0.40.0 (2 steps still run there)";
  const pinned = card.taskNode(model({
    status: "waiting", progress: { phase: "peer_paused", waiting: "upgrade", text: reason },
  }), true);
  assert.ok(pinned.textContent.includes(reason), pinned.textContent);
  const movePinned = button(pinned, "Move to…");
  assert.equal(movePinned.attrs.title, unstarted.attrs.title);
  movePinned.listeners.click({ currentTarget: movePinned });
  assert.deepEqual(part("#move-to").children.map((o) => o.attrs.value), ["@worker2", "#devboxes"]);

  // A pull request step moves once its pull request is open: it is taken over there, and a review
  // or CI-fix round in progress goes on there (#1600).
  const round = { phase: "running", text: "conflict update with main at `abc1234` · attempt 1 of 2: the model is resolving conflicts" };
  const open = card.taskNode(ship(round), true);
  button(open, "Move to…").listeners.click({ currentTarget: null });
  assert.equal(part("#move-intro").textContent,
    "Send this step, which follows pull request #7 on worker, to another peer or squad, which takes the pull "
    + "request over. A review or CI-fix round in progress goes on there from what it changed and hasn't "
    + "committed; a conflict round's changes are dropped.");
  const unopened = ship({ phase: "pull_request", text: "opening the pull request" }, { pull: undefined });
  assert.equal(button(card.taskNode(unopened, true), "Move to…"), undefined, "not before it is open");
  assert.equal(button(card.taskNode(model(), false), "Move to…"), undefined, "not in a plan that ended");

  // Pause step during a round asks first and says the round stops; Cancel pauses nothing.
  const before = calls.length;
  shared.confirms = false;
  await button(open, "Pause step").listeners.click();
  assert.equal(calls.length, before, "a cancelled pause asks nothing of the agent");
  const [asked] = shared.asked;
  assert.equal(asked.title, "Pause step ship and stop its round?");
  assert.equal(asked.body, `Its peer stops the round in progress now (${round.text}): its model and checks stop, `
    + "and what it changed and hasn't committed is dropped. It makes no other round and doesn't merge until you "
    + "resume it; Resume step goes on with a new round.");
  assert.equal(asked.confirm, "Pause and stop round");
  shared.confirms = true;
  await button(open, "Pause step").listeners.click();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/pause");
  // Waiting for GitHub, no round runs: it pauses without asking.
  const waiting = card.taskNode(ship({ phase: "pull_request", waiting: "github", text: "waiting for checks" }), true);
  await button(waiting, "Pause step").listeners.click();
  assert.equal(shared.asked.length, 2, "no question while no round runs");
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/pause");
  // Paused, Resume step goes on with a new round.
  const paused = card.taskNode(ship(round, { paused: { step: { by: "you", at_ms: 1000 } } }), true);
  await button(paused, "Resume step").listeners.click();
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/ship/resume");

  // Restart attempt (#4360) shows on a running step once its peer says it was silent for 10
  // minutes, after Move to…: never by idle_secs alone, which a long tool call raises too.
  const silent = (silent_secs, more = {}) => model({
    progress: { phase: "running", text: "attempt 1 of 3", activity: { tool_calls: 1, idle_secs: silent_secs, silent_secs } },
    ...more,
  });
  const restart = (t, going = true) => button(card.taskNode(t, going), "Restart attempt");
  assert.equal(restart(silent(599)), undefined, "not before 10 minutes");
  assert.equal(restart(silent(0)), undefined, "active");
  assert.equal(restart(silent(undefined, {
    progress: { phase: "running", text: "attempt 1 of 3", activity: { tool_calls: 1, idle_secs: 7200 } },
  })), undefined, "a long idle_secs isn't enough");
  for (const status of ["waiting", "done", "failed", "skipped"]) {
    assert.equal(restart(silent(3600, { status })), undefined, `not on a ${status} step`);
  }
  for (const progress of [{ phase: "queued" }, { phase: "running", waiting: "github" }]) {
    const t = silent(3600);
    assert.equal(restart({ ...t, progress: { ...t.progress, ...progress } }), undefined, "it waits: no attempt runs");
  }
  assert.equal(restart(silent(3600), false), undefined, "not in a plan that ended");
  const stuck = silent(600);
  const offered = restart(stuck);
  assert.ok(offered, "from 10 minutes");
  assert.equal(offered.attrs["aria-label"], "Restart attempt: step build");
  const actions = find(card.taskNode(stuck, true), (n) => n.children.some((c) => c.textContent === "Restart attempt"));
  assert.deepEqual(actions.children.slice(-2).map((c) => c.textContent), ["Move to…", "Restart attempt"]);

  // It asks first, naming what is lost; Cancel sends nothing.
  const sent = calls.length;
  shared.state.tasks = [stuck];
  shared.confirms = false;
  await offered.listeners.click();
  assert.equal(calls.length, sent);
  const question = shared.asked.at(-1);
  assert.equal(question.title, "Restart the attempt of step build?");
  assert.match(question.body, /^worker stops the attempt now, dropping what it hasn't committed\./);
  assert.equal(question.confirm, "Restart attempt");
  assert.ok(question.danger && question.irreversible);

  // Active again or ended by the time it is confirmed: nothing is sent, and it says so.
  shared.confirms = true;
  for (const tasks of [[silent(5)], [silent(3600, { status: "done" })], []]) {
    shared.state.tasks = tasks;
    await offered.listeners.click();
    assert.equal(calls.length, sent);
    assert.match(shared.toasts.at(-1).text, /^Step build ended, moved or is active again/);
  }

  // Refused, the boss's words show beside it while the step stays silent, and it can be asked again.
  shared.state.tasks = [stuck];
  const works = shared.api;
  shared.api = async () => { throw new Error("step build already runs on worker"); };
  await offered.listeners.click();
  const alert = (t) => find(card.taskNode(t, true), (n) => n.attrs.role === "alert");
  assert.equal(alert(stuck).textContent, "step build already runs on worker");
  assert.equal(alert(silent(5)), undefined, "it goes once the step is active");
  shared.api = works;

  // Confirmed, it moves the step to the peer it runs on, now.
  await restart(stuck).listeners.click();
  assert.equal(calls.length, sent + 1);
  assert.equal(calls.at(-1).url, "/api/plans/3/steps/build/move");
  assert.equal(calls.at(-1).options.method, "POST");
  assert.deepEqual(JSON.parse(calls.at(-1).options.body), { to: "@worker", when: "now" });
  assert.equal(shared.toasts.at(-1).text, "Moving step");
  // Until the new attempt is itself silent for long, that silence doesn't offer it again.
  assert.equal(restart(stuck), undefined);
  assert.equal(alert(stuck), undefined);
  // Last, as it moves the page's clock on.
  const now = Date.now;
  shared.Date = class extends Date { static now() { return now() + 700_000; } };
  assert.equal(restart(JSON.parse(JSON.stringify(stuck))), undefined, "the stopped attempt's last report, read and drawn again later");
  assert.ok(restart(silent(650)), "the new attempt went silent too");

  console.log("ok: a running step's card moves it, restarts its silent attempt, and pausing a pull request step's round asks first");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
