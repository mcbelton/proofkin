// Cases for the collections the page keeps live (#3181), run by tests/ui.rs: the stand-in's
// queue, digest and log (ui/standin.js) through app.js's own api() and readKept (ui/app/10-core.js)
// and its event handling (ui/app/70-live.js), on the small fake page of tests/fake-page.cjs, with
// a fake agent that versions the queue and the log as src/ui/versioned.rs does: a full answer, or
// with ?since= what changed since that version, its ETag W/"<name>-<version>", and a 304 for an
// If-None-Match of the version it is at. The digest is not versioned: its ETag is its body's, as
// every GET's (#3183). It prints "ok: ..." once every case passes.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");
const { Collection } = require("./collections-fake.cjs");
const { Element, Node, document, body, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
mount(index, "section", 'class="card" aria-labelledby="standin-h"');
for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"]) {
  mount(index, "dialog", `id="${id}"`);
}
for (const id of ["health", "machine-invites"]) {
  const node = document.createElement("section");
  node.setAttribute("id", id);
  body.append(node);
}

// ---------- the agent ----------
const entry = (id, atMs, question) => ({ id, at_ms: atMs, asker: { name: "Megan Bowen", id: "megan@contoso.com" }, where: "chat", question });
const log = new Collection("standin-log", "log", [entry("b", 2000, "Second?"), entry("a", 1000, "First?")], {
  retention: { days: 30, shown: "30 days" }, queue_days: 7,
});
const queue = new Collection("standin-queue", "queue", [entry("q1", 1500, "Waiting?")], { reactions: [] }, ["reactions"]);
let digest = { gaps: [], summary: "Nothing new" };

const requests = [];
// While set, a read of the log waits for it before it answers; a read of the queue likewise.
let logGate = null;
let queueGate = null;
// While set, a read of the log answers this status once.
let logFails = null;
// A collection read with readKept alone: each read waits for the next gate given, if any.
const kept = new Collection("kept", "items", [{ id: "k1", name: "One" }]);
const keptGates = [];
// The page's state (#5173), its tasks the collection's items.
const states = new Collection("state", "tasks", [], {}, [], (items) => ({ tasks: items }));
async function fetch(url, options = {}) {
  const asked = String(url);
  const headers = options.headers ?? {};
  requests.push({ path: asked, match: headers["If-None-Match"] ?? null });
  const route = asked.split("?")[0];
  let answer;
  if (route === "/api/standin/log") {
    if (logFails) {
      answer = { status: logFails, etag: null, body: { error: "the log couldn't be read" } };
      logFails = null;
    } else {
      answer = log.answer(asked, headers);
    }
    if (logGate) await logGate;
  } else if (route === "/api/standin/queue") {
    answer = queue.answer(asked, headers);
    if (queueGate) await queueGate;
  } else if (route === "/api/state") {
    answer = states.answer(asked, headers);
  } else if (route === "/api/kept") {
    answer = kept.answer(asked, headers);
    const gate = keptGates.shift();
    if (gate) await gate;
  } else if (route === "/api/standin/digest") {
    assert.ok(!asked.includes("since="), "the digest is read with no since: it is no list");
    const etag = `W/"${Buffer.from(JSON.stringify(digest)).toString("base64").slice(0, 16)}"`;
    answer = headers["If-None-Match"] === etag ? { status: 304, etag } : { status: 200, etag, body: digest };
  } else {
    assert.fail(`no route ${asked}`);
  }
  const text = answer.status === 304 ? "" : JSON.stringify(answer.body);
  return {
    ok: answer.status === 200, status: answer.status, statusText: answer.status === 200 ? "OK" : answer.status === 304 ? "Not Modified" : "Error",
    headers: { get: (k) => (k.toLowerCase() === "etag" ? answer.etag : null) },
    json: async () => JSON.parse(text),
  };
}

// ---------- the page ----------
const drawn = { queue: 0, messages: 0, digest: 0, ops: 0, invites: 0, github: 0, tracker: 0, tunnel: 0 };
// The sections that show, by ID: the stand-in's card always, so its lists are read (#3182).
const shown = new Set();
const standinCard = document.querySelector('[aria-labelledby="standin-h"]');
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console,
  CSS: { escape: (s) => String(s) },
  signIn: Promise.resolve(), authLost: false, token: "token",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch,
  toast: () => {},
  stamp: (ms) => new Date(ms).toISOString(),
  getComputedStyle: () => ({ display: "block" }),
});
vm.runInContext(fs.readFileSync(path.join(ui, "standin.js"), "utf8"), sandbox, { filename: "standin.js" });
Object.assign(sandbox, {
  renderStandinQueue: () => drawn.queue++,
  renderStandinMessages: () => drawn.messages++,
  renderStandinDigest: () => drawn.digest++,
  renderStandinReactions: () => {},
  renderStandinRead: () => {},
  sectionShows: (node) => node === standinCard || shown.has(node?.getAttribute("id")),
  loadOps: async () => drawn.ops++,
  loadInvites: () => drawn.invites++,
  onGithubEvent: () => drawn.github++,
  onTrackerEvent: () => drawn.tracker++,
  loadTunnel: () => drawn.tunnel++,
});
const run = (code) => vm.runInContext(code, sandbox);
const S = run("({ standinState, loadStandinLog, applyEvent, refreshSlowPanels })");
const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
const plain = (value) => JSON.parse(JSON.stringify(value));
const ids = (list) => plain(list.map((item) => item.id));
const sent = (from) => requests.slice(from).map((r) => `${r.path}${r.match ? ` If-None-Match: ${r.match}` : ""}`);

/// The page's state (#5173): a notice, with the parts it names or an older boss's without, reads
/// the state, and only what changed in it is drawn: Tasks by the ids that changed.
async function stateCases() {
  vm.runInContext(slice("// ---------- live updates ----------", "// ---------- wiring ----------"), sandbox);
  const drawn = [];
  const asked = [];
  const draws = (name) => () => { drawn.push(name); };
  for (const name of ["renderMe", "renderFeed", "renderApprovals", "renderSquads", "renderProjects", "renderPlansDialog",
    "renderMeAvatar", "renderWorkers", "renderTaskOptions", "redrawChats", "onFactoryApprovals", "onIdeasEvent"]) sandbox[name] = draws(name);
  for (const name of ["liveAudit", "liveRuns", "liveOps", "loadSchedules", "readSettings", "loadWorkers", "loadChats", "loadChatMemory", "liveScheduleSettings"]) {
    sandbox[name] = async () => { asked.push(name); };
  }
  Object.assign(sandbox, {
    state: { ignored: [], tasks: [], peers: [], feed: [] }, checkUiUpdate: () => false, renderPlanDraftModels: () => {},
    syncAskTurns: () => {}, renderLive: () => {}, flushRedraws: () => [],
    requestRedraw: (pane, { rows = false, ids = null } = {}) => {
      drawn.push(pane === "tasks" ? `tasks ${rows ? [...ids ?? ["?"]].join(",") : "whole"}` : pane);
    },
  });
  const t = (id, text) => ({ id, status: "running", progress: { text } });
  Object.assign(states.own, {
    seq: 1, me: { name: "boss" }, peers: [{ id: "p1", name: "w1" }], trusted: [], squads: [], ignored: [], approvals: [],
    feed: [{ id: 1, text: "Hello" }], feed_page: { next: null }, releases: [], counts: { needs_you: 0, inbox: {} },
  });
  states.set([t(1, "a"), t(2, "a")]);
  await sandbox.loadState();
  assert.ok(drawn.includes("tasks whole") && drawn.includes("renderFeed"), "the first state draws everything");
  const event = async (parts, own, items = states.items) => {
    drawn.length = 0;
    asked.length = 0;
    Object.assign(states.own, own);
    const { changes, ...msg } = states.set(items);
    sandbox.applyEvent({ ...msg, changes, ...(parts ? { parts } : {}) });
    await settle();
    return [...new Set(drawn)].sort();
  };
  // All that shows the peers, as their own event draws it.
  const peersDraw = ["peers", "redrawChats", "renderMeAvatar", "renderPlansDialog", "renderProjects", "renderSquads", "renderWorkers"];
  // The peers' cards say this agent's name and machine; drawn, they draw the composer's choices.
  const meDraws = ["peers", "redrawChats", "renderMe"];
  const problems = [];
  const check = (got, want, what) => {
    if (JSON.stringify(got) !== JSON.stringify(want)) problems.push(`${what}: ${JSON.stringify(got)}, not ${JSON.stringify(want)}`);
  };
  check(await event(null, {}), [], "an older boss's notice that changed nothing draws");
  check(asked.length > 0, true, "and it reads all the page shows, as before");
  check(await event(null, { approvals: [{ id: 9 }], counts: { needs_you: 1, inbox: {} } }), ["renderApprovals"], "an older boss's notice of a new approval draws");
  check(plain(sandbox.state.approvals), [{ id: 9 }], "and the page has it");
  check(await event(["peers"], { peers: [{ id: "p1", name: "w1", load: 1 }] }),
    [...peersDraw].sort(), "a notice that names the peers draws");
  check(asked, [], "and reads nothing else");
  check(await event(["peers"], { peers: [{ id: "p1", name: "w1", load: 1, queue: { ranked: true, tasks: [{ place: 2 }] } }] }),
    [...peersDraw, "tasks ?"].sort(), "a peer's queue, which some steps' cards say, draws");
  check(await event(["me"], { me: { name: "boss", paused: true } }), meDraws, "a notice that names this agent draws");
  check(await event(["approvals"], { approvals: [{ id: 9 }, { id: 10 }], counts: { needs_you: 2, inbox: {} } }), ["onFactoryApprovals", "onIdeasEvent", "renderApprovals"],
    "a notice that names the approvals draws");
  check(await event(["releases"], { releases: [{ folder: "app" }] }), ["needs-you"], "a notice that names the releases draws");
  const first = sandbox.state.tasks[0];
  check(await event([], {}, [t(1, "a"), t(2, "b"), t(3, "a")]), ["peers", "tasks 2,3"], "a notice of tasks, which the peers' cards say too, draws");
  check(sandbox.state.tasks[0] === first, true, "a task that says the same stays the same object");
  check(await event(["me"], { me: { name: "boss" } }, [t(1, "a"), t(3, "a")]), [...meDraws, "tasks 2"], "a part and a task that went, together, draw");
  check(await event(["run_links"], { run_links: [{ id: "r1" }] }), ["tasks whole"], "what every card may show changed: draws");
  check(asked, ["liveRuns"], "and reads the runs it is of");
  check(await event(["run_links"], {}), [], "a notice of a part that says the same draws");
  check(await event(["peers"], { peer_names: { w1: "Ann" } }),
    [...peersDraw, "renderFeed", "tasks whole"].sort(), "a peer renamed draws");
  // The feed's cursor alone: none earlier any more, then again. What the page read earlier stays.
  const item = (id, more = {}) => ({ id, text: `Item ${id}`, ...more });
  const page = (next, items, own = {}) => event(["feed", "feed_page"], { feed: items, feed_page: { next }, ...own });
  const has = (feedNext, items) => Object.assign(sandbox.state, { feed: items, feedNext });
  const feed = () => [ids(sandbox.state.feed), sandbox.state.feedNext];
  check(await page(null, [item(4), item(5)]), ["renderFeed"], "new items draw");
  check(await page("c4", [item(4), item(5)]), ["renderFeed"], "a cursor to earlier items draws");
  check(feed(), [[4, 5], "c4"], "and the feed has it");
  check(await page(null, [item(4), item(5)]), ["renderFeed"], "a cursor that went draws");
  check(feed(), [[4, 5], null], "and the feed has none");
  check(await page("c4", [item(4), item(5)]), ["renderFeed"], "a cursor that is back draws");
  check(feed(), [[4, 5], "c4"], "and the feed has it again");
  has("c3", [item(3), item(4), item(5)]);
  check(await page("c4b", [item(4), item(5)]), [], "the newest page's cursor moving on, with more than it read, draws");
  check(feed(), [[3, 4, 5], "c3"], "and the page keeps the earlier item and its own cursor");
  check(await page(null, [item(3), item(4), item(5)]), ["renderFeed"], "with earlier items read, a cursor that went draws");
  check(feed(), [[3, 4, 5], null], "and the earlier item the agent still has stays");
  check(await page("c4", [item(4), item(5)]), [], "with the whole feed read, a cursor that is back draws");
  check(feed(), [[3, 4, 5], null], "and nothing is before what the page has");
  // Items the agent dropped go, and those before its newest page stay.
  const refused = item(2, { peer: "p9" });
  has("c1", [item(1), refused, item(3), item(4), item(5), item(6)]);
  check(await page("c3", [item(3), item(5), item(6)]), ["renderFeed"], "an item gone from the newest page draws");
  check(feed(), [[1, 2, 3, 5, 6], "c1"], "and only it goes");
  await page("c3", [item(3), item(5), item(6)], { ignored: ["p9"] });
  check(feed(), [[1, 3, 5, 6], "c1"], "a refusal of a peer now ignored goes from the earlier items");
  check(await page(null, [item(3), item(5)], { ignored: [] }).then((d) => d.includes("renderFeed")), true, "items gone from the whole feed draw");
  check(feed(), [[3, 5], null], "and all that it hasn't go");
  // Paused, a deletion and the cursor wait for Resume, the deletion counted.
  sandbox.live().paused = true;
  check(await page("c5", [item(5)]), [], "paused, a cursor that is back, with the whole feed read, draws");
  check(sandbox.liveWaiting("feed"), 0, "and there is nothing to wait for");
  check(await page(null, [item(5)]), [], "paused, an item gone draws");
  check([feed(), sandbox.liveWaiting("feed")], [[[3, 5], null], 1], "and it waits");
  sandbox.live().paused = false;
  sandbox.liveRelease();
  check([drawn, feed()], [["renderFeed"], [[5], null]], "on Resume it draws, and the item goes");
  sandbox.live().paused = true;
  check(await page("c5", [item(5)]), [], "paused, a cursor draws");
  check(feed(), [[5], null], "and it waits");
  sandbox.live().paused = false;
  sandbox.liveRelease();
  check([drawn, feed()], [["renderFeed"], [[5], "c5"]], "on Resume the feed has it");
  // Paused, items that came and went in one state all count, but for the earlier ones before its page.
  const waiting = async (had, next, items) => {
    has(null, had.map((id) => item(id)));
    sandbox.live().paused = true;
    await page(next, items.map((id) => item(id)));
    const count = sandbox.liveWaiting("feed");
    sandbox.live().paused = false;
    sandbox.liveRelease();
    return [count, ids(sandbox.state.feed)];
  };
  check(await waiting([4, 5], null, [5, 6]), [2, [5, 6]], "an item gone from the whole feed and a new one wait as");
  check(await waiting([3, 4, 5, 6], "c4", [4, 6, 7]), [2, [4, 6, 7]], "with an earlier item read, one gone from the newest page and a new one wait as");
  check(await waiting([3, 4], "c7", [7, 8]), [2, [7, 8]], "a newest page past all the page has waits as");
  check(await waiting([4, 5, 6], "c3", [3, 6, 7]), [4, [3, 6, 7]], "two items gone, a new one and an earlier one in their place wait as");
  check(await waiting([3, 5, 4], "c4", [4, 6]), [1, [4, 6]], "with an earlier item read whose id is higher than the newest page's first, a new one waits as");
  // Two notices at once, each with its own part: one draw of the tasks that changed, the latest of both.
  drawn.length = 0;
  Object.assign(states.own, { releases: [{ folder: "web" }] });
  const one = { ...states.set([t(1, "b"), t(3, "a")]), parts: ["releases"] };
  Object.assign(states.own, { me: { name: "boss", standby: true } });
  const two = { ...states.set([t(1, "b"), t(3, "c")]), parts: ["me"] };
  sandbox.applyEvent(one);
  sandbox.applyEvent(two);
  await settle();
  check([...drawn].sort(), ["needs-you", ...meDraws, "tasks 1,3"].sort(), "two notices at once draw");
  check(plain(sandbox.state.tasks.map((x) => x.progress.text)), ["b", "c"], "and the page has the latest of both");
  // Paused, the run lists wait for Resume, which reads them.
  sandbox.live().paused = true;
  check(await event(["saved_runs"], { saved_runs: ["r2"] }), [], "paused, a notice that names the runs draws");
  check([asked, sandbox.live().held.map((h) => h.part)], [[], ["runs"]], "and it waits");
  sandbox.live().paused = false;
  sandbox.liveRelease();
  check(asked, ["liveRuns"], "on Resume the runs are read");
  // Paused, the peers' cards keep the steps they say until Resume brings the tasks.
  sandbox.live().paused = true;
  check(await event([], {}, [t(1, "b")]), [], "paused, a task that went draws");
  drawn.length = 0;
  sandbox.live().paused = false;
  sandbox.liveRelease();
  check([...drawn].sort(), ["peers", "tasks ?"], "on Resume the tasks and the peers' cards draw");
  // Get started, while it shows, says whether a linked repository has CI and whether there is a project.
  const feedList = document.createElement("div");
  feedList.setAttribute("id", "feed");
  const start = document.createElement("section");
  start.setAttribute("class", "get-started");
  feedList.append(start);
  body.append(feedList);
  const noCi = (more = {}) => ({ me: { name: "boss", shares: [{ name: "app", no_ci: true, pull_requests: true, ...more }] } });
  const drawsStart = async (...args) => (await event(...args)).includes("renderFeed");
  check(await drawsStart(["me"], noCi()), true, "a linked repository without CI draws Get started");
  check(await drawsStart(["me"], { me: { ...states.own.me, paused: true } }), false, "what it doesn't say of this agent draws it");
  check(await drawsStart(["projects"], { projects: [{ name: "shop", repos: [] }] }), true, "the first project draws it");
  sandbox.live().paused = true;
  check(await drawsStart(["me"], noCi({ merge_without_ci: true })), true, "paused, merging on checks draws it");
  sandbox.live().paused = false;
  sandbox.liveRelease();
  drawn.length = 0;
  sandbox.applyEvent({ type: "me", me: noCi().me });
  check([...drawn].sort(), [...meDraws, "renderFeed"].sort(), "this agent's own event, the composer's choices only with the peers, draws");
  await event(["me"], noCi());
  feedList.remove();
  check(await drawsStart(["me"], { me: { name: "boss" } }), false, "once it doesn't show, it draws the feed");
  // A read of everything still under way when a notice names its parts: the rest is read all the same.
  const whole = sandbox.loadState();
  await event(["me"],   { me: { name: "boss" } });
  await whole;
  check(asked.includes("liveRuns"), true, "a named read in place of a whole one reads the rest");
  assert.equal(problems.join("\n"), "", "what a state notice draws");
}

(async () => {
  // The first read is whole: no since, no If-None-Match. The page keeps the endpoint's own
  // fields, not the versioned answer's. An event that comes while the log's first read runs,
  // which answers from before it, before the page knows which collection that read is of, reads
  // the log's changes since once the read ends.
  let release;
  logGate = new Promise((resolve) => { release = resolve; });
  const first = S.loadStandinLog();
  await settle();
  const early = log.version;
  S.applyEvent(log.set([entry("b0", 2500, "Between?"), ...log.items]));
  logGate = null;
  release();
  await first;
  await settle();
  assert.deepEqual(sent(0), [
    "/api/standin/queue?limit=20", "/api/standin/digest?summary=1", "/api/standin/log?limit=20",
    `/api/standin/log?limit=20&since=${early} If-None-Match: W/"standin-log-${early}"`,
  ]);
  assert.deepEqual(ids(S.standinState.log.log), ["b0", "b", "a"], "the change the event told of shows");
  assert.deepEqual(ids(S.standinState.queue), ["q1"]);
  assert.deepEqual(plain(S.standinState.log.retention), { days: 30, shown: "30 days" });
  for (const field of ["collection", "version", "full", "items"]) assert.ok(!(field in S.standinState.log), field);
  const once = { ...drawn };

  // A collection event: one read of that collection's changes since, merged into the log newest
  // first: the added entry, the changed one in place, the removed one gone. The queue and the
  // digest, which the event doesn't name, aren't read or drawn again.
  let from = requests.length;
  const had = { log: log.version, queue: queue.version };
  S.applyEvent(log.set([entry("c", 3000, "Third?"), entry("b", 2000, "Second, changed?")]));
  await settle();
  assert.deepEqual(sent(from), [`/api/standin/log?limit=20&since=${had.log} If-None-Match: W/"standin-log-${had.log}"`]);
  assert.deepEqual(plain(S.standinState.log.log), [entry("c", 3000, "Third?"), entry("b", 2000, "Second, changed?")]);
  assert.deepEqual(plain(S.standinState.log.retention), { days: 30, shown: "30 days" }, "the delta keeps the log's own fields");
  assert.equal(drawn.messages, once.messages + 1, "the log is drawn again once");
  assert.equal(drawn.queue, once.queue, "the queue isn't drawn again");
  assert.equal(drawn.digest, once.digest, "the digest isn't drawn again");

  // The queue lists the oldest first: a question added between two is merged in its place. Its
  // event reads the queue alone, and the reactions that wait come with it as their own delta.
  from = requests.length;
  S.applyEvent(queue.set([...queue.items, entry("q0", 500, "Earlier?")], { reactions: [entry("r1", 700, "React?")] }));
  await settle();
  assert.deepEqual(sent(from), [`/api/standin/queue?limit=20&since=${had.queue} If-None-Match: W/"standin-queue-${had.queue}"`]);
  assert.deepEqual(ids(S.standinState.queue), ["q0", "q1"]);
  assert.deepEqual(ids(S.standinState.reactions), ["r1"], "the reaction the delta added is merged in");
  assert.equal(drawn.queue, once.queue + 1);

  // An event for a version the page already has reads nothing.
  from = requests.length;
  S.applyEvent({ type: "collection", collection: "standin-log", version: log.version, changes: [] });
  S.applyEvent({ type: "collection", collection: "elsewhere", version: log.version + 10, changes: [] });
  await settle();
  assert.deepEqual(sent(from), [], "an event the page is up to date with, or of a collection it doesn't keep, reads nothing");

  // Events while a read runs: one more read once it ends, not one each.
  logGate = new Promise((resolve) => { release = resolve; });
  from = requests.length;
  S.applyEvent(log.set([entry("d", 4000, "Fourth?"), ...log.items]));
  await settle();
  S.applyEvent(log.set([entry("e", 5000, "Fifth?"), ...log.items]));
  S.applyEvent(log.set(log.items.filter((item) => item.id !== "c")));
  await settle();
  logGate = null;
  release();
  await settle();
  const logReads = requests.slice(from).filter((r) => r.path.startsWith("/api/standin/log"));
  assert.equal(logReads.length, 2, "the events during a read make one more read");
  assert.deepEqual(ids(S.standinState.log.log), ["e", "d", "b"]);

  // Every 5 minutes: the slow panels only while their card shows, GitHub, Tracker and Remote
  // access, and what no collection event follows (the digest, with the parts read with it);
  // nothing while the tab is hidden.
  const before = { ...drawn };
  from = requests.length;
  S.refreshSlowPanels();
  await settle();
  assert.equal(drawn.ops, before.ops, "the health panel, not shown, isn't read");
  assert.equal(drawn.invites, before.invites, "the invites, not shown, aren't read");
  assert.deepEqual([drawn.github, drawn.tracker, drawn.tunnel], [before.github + 1, before.tracker + 1, before.tunnel + 1]);
  assert.equal(requests.slice(from).filter((r) => r.path === "/api/standin/digest?summary=1").length, 1, "the digest, which no event follows, is read");
  assert.ok(requests.slice(from).every((r) => r.match), "each with If-None-Match");
  shown.add("health");
  shown.add("machine-invites");
  S.refreshSlowPanels();
  await settle();
  assert.equal(drawn.ops, before.ops + 1, "the health panel, shown, is read");
  assert.equal(drawn.invites, before.invites + 1, "the invites, shown, are read");
  document.hidden = true;
  from = requests.length;
  const hidden = { ...drawn };
  S.refreshSlowPanels();
  await settle();
  document.hidden = false;
  assert.deepEqual(drawn, hidden, "a hidden tab reads nothing");
  assert.deepEqual(sent(from), []);

  // A read an event makes that fails, which the loader shows and doesn't throw, is tried again
  // while the copy is older than the event said, after a while; once it reads, not again.
  const waits = [];
  const timeout = sandbox.setTimeout;
  sandbox.setTimeout = (fn, ms) => {
    waits.push(ms);
    setImmediate(fn);
    return 0;
  };
  from = requests.length;
  logFails = 500;
  S.applyEvent(log.set([entry("f", 6000, "Sixth?"), ...log.items]));
  await settle();
  await settle();
  sandbox.setTimeout = timeout;
  assert.deepEqual(waits, [1000], "one try again, after a second");
  assert.equal(requests.slice(from).filter((r) => r.path.startsWith("/api/standin/log")).length, 2);
  assert.deepEqual(ids(S.standinState.log.log), ["f", "e", "d", "b"], "the change shows once read");

  // A read of every part that read the log, then waited for the queue while an event read the
  // log alone, shows the newer log that read kept, not the one it read.
  let releaseQueue;
  queueGate = new Promise((resolve) => { releaseQueue = resolve; });
  const every = S.loadStandinLog();
  await settle();
  S.applyEvent(log.set([entry("g", 7000, "Seventh?"), ...log.items]));
  await settle();
  assert.deepEqual(ids(S.standinState.log.log), ["g", "f", "e", "d", "b"], "the event's read shows the change");
  queueGate = null;
  releaseQueue();
  await every;
  assert.deepEqual(ids(S.standinState.log.log), ["g", "f", "e", "d", "b"], "the read that waited doesn't show the older log");

  // Two first reads of a collection at once, answered the newest first: the older answer
  // changes nothing, though neither had a copy when it began.
  const readKept = run("readKept");
  const keptNow = () => plain(run('keptReads().get("/api/kept")'));
  const gate = () => {
    let open;
    keptGates.push(new Promise((resolve) => { open = resolve; }));
    return () => open();
  };
  const [openA, openB] = [gate(), gate()];
  const a = readKept("/api/kept", { list: "items" });
  await settle();
  kept.set([...kept.items, { id: "k2", name: "Two" }]);
  const b = readKept("/api/kept", { list: "items" });
  await settle();
  openB();
  assert.deepEqual(ids((await b).items), ["k1", "k2"]);
  openA();
  assert.deepEqual(ids((await a).items), ["k1", "k2"], "the older answer resolves the newer copy");
  assert.deepEqual([keptNow().version, ids(keptNow().answer.items)], [kept.version, ["k1", "k2"]]);

  // Two reads of what changed since the same version, at once: the first answered adds an item
  // that the other's newer answer nets out of its delta. That delta isn't merged into the copy
  // the first moved on: what changed since its version is read, and the item is gone.
  const [openC, openD] = [gate(), gate()];
  kept.set([...kept.items, { id: "k3", name: "Three" }]);
  const c = readKept("/api/kept", { list: "items" });
  await settle();
  kept.set(kept.items.filter((item) => item.id !== "k3"));
  const d = readKept("/api/kept", { list: "items" });
  await settle();
  openC();
  assert.deepEqual(ids((await c).items), ["k1", "k2", "k3"]);
  openD();
  assert.deepEqual(ids((await d).items), ["k1", "k2"], "the item added and removed is gone");
  assert.deepEqual([keptNow().version, ids(keptNow().answer.items)], [kept.version, ["k1", "k2"]]);

  await stateCases();
  console.log("ok: the stand-in's collections update on their events, with since, If-None-Match and 304s");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
