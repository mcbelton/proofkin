// Cases for the live parts' pause and freshness (ui/app/70-live.js, #2619), run by tests/ui.rs
// one section at a time in node: app.js's live updates run on the small fake page of
// tests/fake-page.cjs, with ui/index.html's top bar, banners, feed bar, Tasks and Evidence runs,
// a fake stream and a fake agent. Each prints "ok: <section>".
// - `pause`: Pause live updates (aria-pressed) holds the feed's, the tasks' and the runs' changes
//   and says how many wait, on itself and on each part; the Ask conversation and the owner's own
//   message still show; Resume applies what was held in order, once, with no toasts; a task
//   changed twice waits as one update, a new state replaces the changes that wait, and a read of
//   the runs that answers once paused draws nothing;
// - `stale`: each part says how fresh it is ("Live · updated just now", then the time); a lost
//   stream keeps the cards, marks them "Last seen", and shows one banner with the Lost contact
//   chip (never Failed) and "Reconnecting…", which clears itself once the state loads again; a
//   hidden tab shown again says "updated just now";
// - `back`: a lost stream that opens again having missed nothing (its `opened`, #3182) reads
//   nothing again, and its banner, "Last seen" stamps and Reconnecting… pill clear all the same.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { app, loadApp, slice, statement } = require("./app-loader.cjs");
const { Node, document, $, fire, mount } = require("./fake-page.cjs");

const eol = String.fromCharCode(10);
const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
for (const [tag, attr] of [
  ["div", 'class="update-banner"'], ["header", 'class="topbar"'], ["div", 'class="live-banner"'],
  ["div", 'class="feed-bar"'], ["section", 'aria-labelledby="tasks-h"'],
  ["section", 'class="runs-panel" aria-labelledby="runs-h"'],
]) mount(index, tag, attr);
const feed = document.createElement("div");
feed.setAttribute("id", "feed");
document.body.append(feed);

const settle = () => new Promise((resolve) => setImmediate(resolve));
const bindPause = app.split(eol).find((line) => line.includes('$("#live-pause").addEventListener('));
assert.ok(bindPause, "init wires the Pause live updates button");

const seen = { feedRenders: 0, taskRenders: 0, runs: 0, runsDrawn: 0, toasts: [], askTurn: [], askTurns: [] };
// While set, a read of the runs answers once it resolves.
let runsGate = null;
const agent = {
  seq: 1,
  feed: [{ id: 1, kind: "chat", from: "builder-one", text: "Starting." }],
  tasks: [{ id: 7, status: "running" }],
};
let source = null;
const noop = () => {};
const sandbox = Object.assign(loadApp({ document, Node }), {
  $, structuredClone, authLost: false, token: "tab-session",
  state: { ignored: [] },
  chat: { thread: { turns: [] }, drafts: new Map(), active: "all" },
  EventSource: class {
    static CLOSED = 2;
    constructor() {
      source = this;
      this.readyState = 0;
    }
    addEventListener(type, listener) { ((this.listeners ??= {})[type] ??= []).push(listener); }
    close() { this.readyState = 2; }
  },
  // The stream's open and silence watches don't fire here (tests/stream_delay.test.cjs).
  setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
  fetch: async () => ({ status: 200 }),
  api: async (route) => {
    assert.equal(route, "/api/state");
    return {
      seq: agent.seq, me: { name: "boss" }, peers: [], trusted: [], squads: [], ignored: [],
      approvals: [], feed: structuredClone(agent.feed), tasks: structuredClone(agent.tasks),
    };
  },
  toast: (text) => seen.toasts.push(text),
  renderFeed: () => seen.feedRenders++,
  renderTasks: () => seen.taskRenders++,
  loadRuns: async ({ hold = null } = {}) => {
    seen.runs++;
    if (runsGate) await runsGate;
    if (!hold?.()) seen.runsDrawn++;
  },
  appendFeed: (item) => sandbox.state.feed.push(item),
  upsertTask: (task) => {
    const i = sandbox.state.tasks.findIndex((t) => t.id === task.id);
    if (i < 0) sandbox.state.tasks.push(task);
    else sandbox.state.tasks[i] = task;
    seen.taskRenders++;
    if (task.status !== "running") seen.toasts.push(`Task #${task.id} ${task.status}`);
  },
  syncAskTurn: (task) => seen.askTurn.push(task.id),
  syncAskTurns: (tasks) => seen.askTurns.push((tasks ?? sandbox.state.tasks).map((t) => `${t.id}:${t.status}`)),
  renderMe: noop, renderPlanDraftModels: noop, renderPeers: noop, renderApprovals: noop,
  catchUpPrivateChat: noop, loadSkills: async () => {}, loadChats: noop, loadChatSettings: noop,
  loadChatMemory: noop, loadAudit: noop, loadOps: noop, loadSchedules: noop, liveScheduleSettings: noop, loadAutoResume: noop,
  loadDelegateSetting: noop, loadMergeSetting: noop, loadMergeQueueSetting: noop,
  loadMergeFreezeSetting: noop, loadLessonsPulls: noop, loadDepsPulls: noop, loadCancelCiSetting: noop,
  loadChecksSetting: noop, loadUpgradeSettings: noop, loadKeepAwake: noop, loadAgentLimits: noop,
  loadPeerReviews: noop, loadTools: noop, loadWorkers: noop, loadConnect: noop, loadFactory: noop,
  loadInvites: noop,
});
const vm = require("node:vm");
vm.runInContext([
  'const PRIVATE_CHAT = "/api/private-chat";',
  slice("// ---------- live updates ----------", "// ---------- wiring ----------"),
  bindPause,
].join(eol), sandbox);
const run = (code) => vm.runInContext(code, sandbox);

/** Opens the stream as the page does: its open reads the state, as the agent's events moved on
 * while no stream was open (its `opened`, #3182). */
async function open() {
  run("connectEvents()");
  source.onopen();
  const opened = { data: JSON.stringify({ type: "opened", seq: ++agent.seq }) };
  for (const listener of source.listeners?.opened ?? []) listener(opened);
  await settle();
}
/** An event, then the frame that draws what it changed (#3184). */
const send = (msg) => {
  source.onmessage({ data: JSON.stringify({ seq: ++agent.seq, ...msg }) });
  run("flushRedraws()");
};
/** A value of the page's, as plain JSON: its arrays and objects are the page's own. */
const plain = (value) => JSON.parse(JSON.stringify(value));
const text = (sel) => $(sel).textContent;
const stamps = () => ["#feed-live", "#tasks-live", "#runs-live"].map((sel) => ($(sel).hidden ? null : text(sel)));
const button = () => $("#live-pause");

const sections = {
  async pause() {
    await open();
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));
    assert.equal(button().getAttribute("aria-pressed"), "false");
    assert.equal(text("#live-pause"), "Pause live updates");
    assert.equal($("#live-paused").hidden, true);
    const before = { ...seen, toasts: [...seen.toasts] };

    await fire(button(), "click");
    assert.equal(button().getAttribute("aria-pressed"), "true");
    assert.equal(text("#live-pause"), "Pause live updates", "a toggle's name stays; aria-pressed says it is on");
    assert.equal($("#live-paused").hidden, false);
    assert.equal(text("#live-paused"), "Paused · no updates waiting");
    assert.deepEqual(stamps(), Array(3).fill("Paused · no updates waiting"));

    // A peer's message, a task that finished and new runs: held, not drawn, no toast.
    send({ type: "feed", item: { id: 2, kind: "chat", from: "builder-one", text: "Done." } });
    send({ type: "task", task: { id: 7, status: "done" } });
    send({ type: "runs" });
    send({ type: "runs" });
    assert.deepEqual(sandbox.state.feed.map((i) => i.id), [1]);
    assert.deepEqual(plain(sandbox.state.tasks), [{ id: 7, status: "running" }]);
    assert.equal(seen.feedRenders, before.feedRenders);
    assert.equal(seen.taskRenders, before.taskRenders);
    assert.equal(seen.runs, before.runs);
    assert.deepEqual(seen.toasts, before.toasts);
    assert.equal(text("#live-paused"), "Paused · 3 updates waiting");
    assert.deepEqual(stamps(), Array(3).fill("Paused · 1 update waiting"));
    // The Ask conversation follows its task all the same.
    assert.deepEqual(seen.askTurn, [7]);

    // A reconnect while paused: the new state waits too, counted by what changed in it.
    agent.feed.push({ id: 2, kind: "chat", from: "builder-one", text: "Done." });
    agent.tasks = [{ id: 7, status: "done" }, { id: 8, status: "running" }];
    await open();
    assert.deepEqual(sandbox.state.feed.map((i) => i.id), [1]);
    assert.deepEqual(plain(sandbox.state.tasks), [{ id: 7, status: "running" }]);
    assert.equal(seen.runs, before.runs, "the runs are read on Resume");
    assert.deepEqual(stamps(), ["Paused · 1 update waiting", "Paused · 2 updates waiting", "Paused · 1 update waiting"]);
    assert.deepEqual(seen.askTurns.at(-1), ["7:done", "8:running"], "the Ask turns follow the agent's tasks");

    // The owner's own message shows at once, after the feed's held messages.
    send({ type: "feed", item: { id: 3, kind: "chat", self: true, text: "Thanks." } });
    assert.deepEqual(sandbox.state.feed.map((i) => i.id), [1, 2, 3]);
    assert.equal(seen.feedRenders, before.feedRenders + 1);
    assert.deepEqual(stamps(), ["Paused · no updates waiting", "Paused · 2 updates waiting", "Paused · 1 update waiting"]);
    assert.equal(text("#live-paused"), "Paused · 3 updates waiting");

    // Resume: what was held, in order, each part drawn once, the runs read once, no toasts.
    send({ type: "task", task: { id: 8, status: "failed" } });
    await fire(button(), "click");
    await settle();
    run("flushRedraws()");
    assert.equal(button().getAttribute("aria-pressed"), "false");
    assert.equal($("#live-paused").hidden, true);
    assert.deepEqual(plain(sandbox.state.tasks), [{ id: 7, status: "done" }, { id: 8, status: "failed" }]);
    assert.equal(seen.taskRenders, before.taskRenders + 1);
    assert.equal(seen.runs, before.runs + 1);
    assert.deepEqual(seen.toasts, before.toasts, "a change held while paused makes no toast");
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));

    // Live again: a change shows at once.
    send({ type: "task", task: { id: 9, status: "running" } });
    assert.equal(sandbox.state.tasks.length, 3);
    assert.equal(seen.taskRenders, before.taskRenders + 2);

    // A read of the runs that answers once paused draws nothing: the runs are read on Resume.
    let answerRuns;
    runsGate = new Promise((resolve) => { answerRuns = resolve; });
    send({ type: "runs" });
    await fire(button(), "click");
    const drawn = seen.runsDrawn;
    answerRuns();
    runsGate = null;
    await settle();
    assert.equal(seen.runsDrawn, drawn, "the runs read before the pause don't move while paused");
    // A task changed twice is one update waiting.
    send({ type: "task", task: { id: 9, status: "done" } });
    send({ type: "task", task: { id: 9, status: "failed" } });
    assert.equal(text("#tasks-live"), "Paused · 1 update waiting");
    // A new state is newer than the changes that wait, even one the same as what shows.
    agent.tasks = plain(sandbox.state.tasks);
    await open();
    assert.equal(text("#tasks-live"), "Paused · no updates waiting");
    const reads = seen.runs;
    await fire(button(), "click");
    await settle();
    assert.equal(sandbox.state.tasks.find((t) => t.id === 9).status, "running");
    assert.equal(seen.runs, reads + 1, "the runs are read on Resume");
    assert.equal(seen.runsDrawn, drawn + 1);
  },

  async stale() {
    await open();
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));
    assert.equal($("#live-banner").hidden, true);
    // Past a minute with nothing heard, a part says when it was updated, as stamp() says times.
    const heard = run("live().heard");
    run(`renderLive(${heard + 120000})`);
    const at = run(`stamp(${heard})`);
    assert.deepEqual(stamps(), Array(3).fill(`Live · updated ${at}`));

    // The stream is lost: the cards stay, marked last seen, under one banner.
    source.onerror();
    assert.equal(text("#net-status .label"), "Reconnecting…");
    const banner = $("#live-banner");
    assert.equal(banner.hidden, false);
    const chip = banner.querySelector(".status");
    assert.equal(chip.getAttribute("data-status"), "lost_contact");
    assert.equal(chip.textContent, "Lost contact");
    assert.ok(!banner.textContent.includes("Failed"), banner.textContent);
    assert.match(text("#live-banner-text"), new RegExp(`^Reconnecting… What the page shows is from ${at}`));
    assert.deepEqual(stamps(), Array(3).fill(`Last seen ${at}`));
    for (const sel of ["#feed", "#task-list", "#runs-list"]) assert.equal($(sel).dataset.live, "lost", sel);
    assert.equal(banner.getAttribute("role"), null, "the pill announces it; the banner isn't a second live region");
    source.onerror();
    assert.equal(banner.querySelectorAll(".status").length, 1, "one banner, one chip");

    // Back: the state loads again and the banner clears itself.
    await open();
    assert.equal(banner.hidden, true);
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));
    for (const sel of ["#feed", "#task-list", "#runs-list"]) assert.equal($(sel).dataset.live, undefined, sel);

    // A hidden tab closes its stream; shown again, its open reads the state: updated just now.
    run("pauseEvents()");
    run("live().heard -= 600000; renderLive()");
    assert.equal(stamps()[0], `Live · updated ${run("stamp(live().heard)")}`);
    await open();
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));
    assert.equal(banner.hidden, true);
  },

  async back() {
    await open();
    const label = $("#net-status .label");
    sandbox.renderMe = () => { label.textContent = "Online"; };
    run("live().heard -= 600000");
    source.onerror();
    assert.equal($("#live-banner").hidden, false);
    assert.equal(label.textContent, "Reconnecting…");

    // The agent back, its new stream's `opened` says the page missed nothing (#3182): the state
    // isn't read again, and the page is live all the same.
    const reads = { n: 0 };
    const api = sandbox.api;
    sandbox.api = (...args) => { reads.n++; return api(...args); };
    const known = await run("stateRead");
    run("connectEvents()");
    source.onopen();
    const opened = { data: JSON.stringify({ type: "opened", seq: known }) };
    for (const listener of source.listeners.opened) listener(opened);
    await settle();
    assert.equal(reads.n, 0, "nothing missed: the state isn't read again");
    assert.equal($("#live-banner").hidden, true, "the banner clears itself");
    assert.equal(label.textContent, "Online", "the pill no longer says Reconnecting…");
    assert.deepEqual(stamps(), Array(3).fill("Live · updated just now"));
    for (const sel of ["#feed", "#task-list", "#runs-list"]) assert.equal($(sel).dataset.live, undefined, sel);
  },
};

const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
sections[section]().then(
  () => console.log(`ok: ${section}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
