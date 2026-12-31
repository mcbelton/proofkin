// The page reads a long list only while it shows, and a message in full only as it is opened
// (#3182), run by tests/ui.rs: app.js's own gates (readWhenShown, readsShown), ui/inbox.js's
// loadInbox, app.js's liveRuns and ui/standin.js's Messages, on ui/index.html's own Tasks pane
// and Settings page, on the small fake page of tests/fake-page.cjs. The browser's part is played
// here: what shows (checkVisibility: nothing hidden, nor in a collapsed pane but its head), a
// ResizeObserver that tells the lists it watches they got a box as the page is laid out again,
// and an IntersectionObserver that tells a card it scrolled into view. Every request goes to a
// fake agent that answers only the routes the cases expect; anything else fails.
// - `pane`: a collapsed Tasks pane reads none of the Inbox, its evidence runs or the stand-in's
//   lists, however often the page refreshes, but a change of the runs reads what the task cards
//   show of them (GET /api/runs?lists=true); opening the pane reads what the Inbox's handlers did
//   once, for Needs you, and the Inbox's lists only once its own page shows (#3523), the runs
//   below it once they scroll into view, and the stand-in's card, in Settings, reads its lists
//   only once it shows and is in view; on a phone's width a pane collapsed on a wider screen
//   reads what waits in the Inbox once it shows;
// - `detail`: the stand-in's log comes as summaries, a page at a time; opening a message reads
//   it in full once, which stays as other messages are opened and it is opened again, Previous
//   and Next too, and is read again only when an event says its row changed.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, mountSettings } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const AT = 1_700_000_000_000;

// ---------- the browser ----------
/// Whether the window is as narrow as a phone's (at most 760 px): its panes show one at a time,
/// and none collapsed (ui/app.css).
let phone = false;
/// Whether an element shows, as ui/app.css lays the page out: not while it or what holds it is
/// hidden ([hidden] is display: none), nor inside a collapsed pane but for its head, but on a
/// phone.
Element.prototype.checkVisibility = function checkVisibility() {
  for (let n = this; n instanceof Element; n = n.parentNode) {
    if (n.hasAttribute("hidden")) return false;
    const pane = n.parentNode;
    if (!phone && pane instanceof Element && pane.hasAttribute("data-collapsed") && pane.matches(".pane") && !n.matches(".pane-head")) return false;
  }
  return this.isConnected;
};
/// The elements watched for their size and for being in view, each with its observer.
const sized = new Map();
const viewed = new Map();
class ResizeObserver {
  constructor(callback) {
    this.callback = callback;
  }
  observe(node) {
    sized.set(node, this);
  }
  unobserve(node) {
    sized.delete(node);
  }
  disconnect() {}
}
class IntersectionObserver {
  constructor(callback) {
    this.callback = callback;
  }
  observe(node) {
    viewed.set(node, this);
  }
  unobserve(node) {
    viewed.delete(node);
  }
  disconnect() {}
}
/// The page laid out again: each watched element that shows now got a box, and its observer is told.
async function layOut() {
  for (const [node, observer] of [...sized]) if (node.checkVisibility()) await observer.callback([{ target: node }], observer);
  await settle();
}
/// `node` scrolled into view (or out of it), as its IntersectionObserver tells.
async function scrolled(node, inView) {
  const observer = viewed.get(node);
  assert.ok(observer, "the card waits to be in view");
  await observer.callback([{ target: node, isIntersecting: inView }], observer);
  await settle();
}
/// Lets every read the page started end.
async function settle() {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
}

// ---------- the agent ----------
const requests = [];
const stray = [];
const toasts = [];
/// The stand-in's log as the agent has it: rows as their summaries (GET /api/standin/log's
/// page) and each message in full (GET /api/standin/log/{id}), at `version`.
const standin = { version: 1, entries: [], changed: [] };
const full = (id, minutes, question, extra = {}) => ({
  id, at_ms: AT - minutes * 60_000, asker: { name: `Asker ${id}`, id: `${id}@contoso.com` },
  chat_name: "Design review", where: "19:design@thread.v2", decision: "take-message", rule: 8,
  reason: "no topic answers it", question, reasons: ["no topic answers it"], ...extra,
});
/// A message's row: its summary, with the start of its question and none of the rest.
const summary = ({ question, reasons, ...entry }) => ({ ...entry, preview: question.slice(0, 40) });
const page = (items, next) => ({
  collection: "standin-log", version: standin.version, full: true, items, total: standin.entries.length, next, limit: 20,
});
/// The answer of each request the cases expect: by "METHOD path", or by a function of the path.
const routes = {
  "GET /api/runs?limit=20": { runs: [], total: 0, next: null },
  "GET /api/inbox?limit=50": { requests: [] },
  "GET /api/inbox/runs": { runs: [] },
  "GET /api/inbox/follows": { follows: [] },
  "GET /api/standin": { enabled: true, topics: [], offer: { skills: [], mcp: [] } },
  "GET /api/standin/queue?limit=20": { collection: "standin-queue", version: 1, full: true, items: [], total: 0, next: null },
  "GET /api/standin/digest?summary=1": { summary: true, digest: null },
};
function standinLog(p) {
  const url = new URL(p, "http://agent");
  if (url.pathname !== "/api/standin/log") {
    const id = decodeURIComponent(url.pathname.slice("/api/standin/log/".length));
    return standin.entries.find((entry) => entry.id === id) ?? null;
  }
  if (url.searchParams.has("since")) {
    // What changed since the page's version, of the whole log (#3492).
    return { collection: "standin-log", version: standin.version, full: false, added: [], removed: [], changed: standin.changed.map(summary), next: null };
  }
  // Two rows a page, the second page from the cursor.
  const rows = standin.entries.map(summary);
  const at = url.searchParams.has("cursor") ? Number(url.searchParams.get("cursor")) : 0;
  return page(rows.slice(at, at + 2), at + 2 < rows.length ? String(at + 2) : null);
}
const fakeFetch = async (p, options = {}) => {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}`);
  const answer = method === "GET" && p.startsWith("/api/standin/log") ? standinLog(p) : routes[`${method} ${p}`];
  if (answer === undefined || answer === null) {
    stray.push(`${method} ${p}`);
    return { ok: false, status: 404, statusText: "Not Found", json: async () => ({ error: `no route ${method} ${p}` }) };
  }
  return { ok: true, status: 200, statusText: "OK", headers: { get: () => null }, json: async () => JSON.parse(JSON.stringify(answer)) };
};
/// The requests made since `from`, of the paths that start with one of `heads`.
const made = (from, ...heads) => requests.slice(from).filter((r) => heads.some((head) => r.startsWith(`GET ${head}`)));

// ---------- the page ----------
// ui/index.html's Tasks pane (with the Inbox and the evidence runs) and Settings page (with the
// stand-in's card), Settings closed as the page opens; then the scripts that read them.
mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mount(index, "section", 'class="inbox-page" id="inbox-page"');
mountSettings(index);
for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"]) {
  mount(index, "dialog", `id="${id}"`);
}
assert.ok($("#settings").hidden, "Settings is closed as the page opens");
assert.ok($("#inbox-page").hidden, "so is the Inbox's page (#3523)");
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, ResizeObserver, IntersectionObserver, URL, URLSearchParams, console,
  setTimeout, clearTimeout,
  CSS: { escape: (s) => String(s) },
  signIn: Promise.resolve(),
  authLost: false,
  token: "token",
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: fakeFetch,
  toast: (message) => toasts.push(message),
  stamp: (ms) => new Date(ms).toISOString(),
  getComputedStyle: () => ({ display: "block" }),
  matchMedia: (query) => ({ media: query, matches: phone && query === "(max-width: 760px)" }),
  window: { location: { hash: "" }, addEventListener() {}, setTimeout, clearTimeout },
  liveHeard: () => {},
  renderInbox: () => {},
  inboxDrawStates: () => {},
});
for (const file of ["pane-filter.js", "pane-find.js", "pane-pages.js", "inbox.js", "standin.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const S = vm.runInContext("standinState", sandbox);
// The stand-in's own settings (GET /api/standin) are drawn by other tests (standin.test.cjs).
sandbox.renderStandin = () => {};
/// What the page's refresh reads of these lists (app.js's refresh, on a new state or event).
const refresh = () => Promise.all([
  sandbox.liveRuns(), sandbox.loadInbox({ live: true }), sandbox.loadInboxAsked(), sandbox.loadStandin(),
]);
const card = () => sandbox.standinCard();

async function paneCases() {
  // The Tasks pane collapsed to its rail, Settings closed: the page's refreshes read none of the
  // pane's lists, nor the stand-in's.
  $("#tasks-pane").setAttribute("data-collapsed", "");
  let from = requests.length;
  await refresh();
  await refresh();
  await settle();
  assert.deepEqual(made(from, "/api/inbox", "/api/runs", "/api/standin/"), [], "a collapsed pane reads none of its lists");
  assert.ok(sized.has($("#tasks-pane")), "the pane waits to show");

  // Laid out again with the pane still collapsed, still nothing.
  await layOut();
  assert.deepEqual(made(from, "/api/inbox", "/api/runs", "/api/standin/"), []);

  // A change of the runs while their section is out of view reads what the task cards show of
  // them, the run lists, and none of the saved runs (#3182).
  const links = [{ id: "run-2", resumes: "run-1" }, { id: "run-1", resumed_by: ["run-2"] }];
  const resuming = { id: "run-2", resumes: "run-1", plan: "p", step_outcomes: { work: "failed" } };
  routes["GET /api/runs?lists=true"] = { resuming: [resuming], run_links: links, auto_resumes: [], run_superseded: [] };
  const drawTasks = sandbox.renderTasks;
  let drawn = 0;
  // app.js's state, which the run lists are kept in, with a saved run and one that was resuming
  // then, and loadRuns' count of reads.
  const saved = { id: "run-1", steps_done: 1, step_outcomes: { work: "done" } };
  const ended = { id: "run-0", resumes: "run-x", plan: "p", step_outcomes: {} };
  Object.assign(sandbox, { state: { runs: [saved, ended] }, runListsRequest: 0, renderTasks: () => drawn++ });
  await sandbox.liveRuns({ lists: true });
  assert.deepEqual(made(from, "/api/runs"), ["GET /api/runs?lists=true"], "only the run lists are read");
  assert.deepEqual(JSON.parse(JSON.stringify(sandbox.state.runLinks)), links);
  assert.deepEqual([...sandbox.state.runs].map((r) => r.id), ["run-1", "run-2"], "the saved runs stay, the resuming ones are new");
  assert.equal(drawn, 1, "the task cards are drawn again with them");
  sandbox.state.runs = [];
  from = requests.length;

  // The pane opens: what the Inbox's handlers did is read, once, for the requests that wait on
  // the owner in Needs you; the Inbox's list, on its own page (#3523), the evidence runs, below
  // it, and the stand-in's card, in Settings, still read nothing.
  $("#tasks-pane").removeAttribute("data-collapsed");
  await layOut();
  assert.deepEqual(made(from, "/api/inbox", "/api/runs"), ["GET /api/inbox/runs"],
    "opening the pane reads what waits on the owner, not the Inbox");
  assert.deepEqual(made(from, "/api/standin/"), [], "the stand-in's card doesn't show: none of its lists is read");

  // The Inbox's page opens: its lists are read, once, as it shows; closed again, a refresh
  // reads them no more.
  from = requests.length;
  $("#inbox-page").hidden = false;
  await layOut();
  await refresh();
  assert.deepEqual(made(from, "/api/inbox").sort(), [
    "GET /api/inbox/follows", "GET /api/inbox/follows", "GET /api/inbox/runs", "GET /api/inbox/runs",
    "GET /api/inbox?limit=50", "GET /api/inbox?limit=50",
  ], "the open page reads the Inbox as it shows and on each refresh, and nothing more for Needs you");
  $("#inbox-page").hidden = true;
  from = requests.length;
  await sandbox.loadInbox({ live: true });
  assert.deepEqual(made(from, "/api/inbox?"), [], "the closed page reads no Inbox");
  from = requests.length;

  // The evidence runs scroll into view: they are read, once (#3182).
  const runs = $("#runs-h").closest("section");
  await scrolled(runs, true);
  assert.deepEqual(made(from, "/api/runs"), ["GET /api/runs?limit=20"], "the runs in view are read once");

  // While they show, a refresh reads them at once.
  from = requests.length;
  await sandbox.liveRuns();
  assert.deepEqual(made(from, "/api/runs"), ["GET /api/runs?limit=20"]);
  from = requests.length;
  routes["GET /api/runs?limit=20&lists=true"] = {
    ...routes["GET /api/runs?lists=true"], runs: [], total: 0, next: null,
  };
  await sandbox.liveRuns({ lists: true });
  assert.deepEqual(made(from, "/api/runs"), ["GET /api/runs?limit=20&lists=true"]);
  assert.deepEqual([...sandbox.state.runs].map((r) => r.id), ["run-2"]);
  sandbox.renderTasks = drawTasks;

  // Settings opens on the stand-in's card: it shows, but it isn't read until it is in view.
  from = requests.length;
  $("#settings").hidden = false;
  await layOut();
  await refresh();
  assert.deepEqual(made(from, "/api/standin/"), [], "a card out of view reads nothing");
  await scrolled(card(), false);
  assert.deepEqual(made(from, "/api/standin/"), []);
  // Scrolled into view, it reads each of its lists once: the log's first page by its limit.
  await scrolled(card(), true);
  assert.deepEqual(made(from, "/api/standin/").sort(), [
    "GET /api/standin/digest?summary=1", "GET /api/standin/log?limit=20", "GET /api/standin/queue?limit=20",
  ], "the card in view reads its lists once each");

  // On a phone, which shows one pane at a time, a pane collapsed on a wider screen shows whole
  // when its tab shows it: what waits on the owner in the Inbox is read then, not before.
  $("#settings").hidden = true;
  $("#tasks-pane").setAttribute("data-collapsed", "");
  from = requests.length;
  await sandbox.loadInboxAsked();
  await layOut();
  assert.deepEqual(made(from, "/api/inbox"), [], "collapsed on a wide screen, the pane reads nothing");
  phone = true;
  await layOut();
  assert.deepEqual(made(from, "/api/inbox"), ["GET /api/inbox/runs"],
    "on a phone the pane shows whole, and reads what waits on the owner once");
  phone = false;
  $("#tasks-pane").removeAttribute("data-collapsed");
  assert.deepEqual(stray, []);
  assert.deepEqual(toasts, []);
  console.log("ok: a collapsed pane, a closed Settings and a card out of view read none of their lists until they show");
}

async function detailCases() {
  standin.entries = [
    full("m1", 1, "Can you review my design doc by Friday? It has three parts."),
    full("m2", 2, "When does the release ship, and who signs it off?"),
    full("m3", 3, "Is the meeting moved to Thursday afternoon this week?"),
  ];
  // The card shows and is in view, Settings open.
  $("#settings").hidden = false;
  await sandbox.loadStandin();
  await scrolled(card(), true);
  assert.ok(made(0, "/api/standin/log?limit=20").length, "the log's first page is read");
  S.view = "all";
  sandbox.renderStandinMessages();
  const rows = () => [...document.querySelectorAll("#standin-messages .standin-row-open")].map((b) => b.dataset.id);
  assert.deepEqual(rows(), ["m1", "m2"], "the first page lists its rows");
  assert.match($("#standin-messages-status").textContent, /3 messages; showing the newest 2/, "with the log's total");
  const row = (id) => document.querySelector(`#standin-messages .standin-row-open[data-id="${id}"]`);
  const reads = (id) => requests.filter((r) => r === `GET /api/standin/log/${id}`).length;

  // Opening a message reads it in full, once: the reading pane shows its whole question.
  await fire(row("m1"), "click");
  await settle();
  assert.equal(reads("m1"), 1, "opening a message reads it in full");
  assert.match($("#standin-reader").textContent, /It has three parts\./, "the reading pane shows the message in full");
  // Opened again, after another one, it isn't read again.
  await fire(row("m2"), "click");
  await fire(row("m1"), "click");
  await fire(row("m1"), "click");
  await settle();
  assert.deepEqual([reads("m1"), reads("m2")], [1, 1], "each message is read in full once");
  assert.match($("#standin-reader").textContent, /It has three parts\./);

  // Next goes past the page read: the log's next page is read by its cursor, then m3 in full.
  await fire($("#standin-reader-next"), "click");
  await fire($("#standin-reader-next"), "click");
  await settle();
  assert.deepEqual(made(0, "/api/standin/log?limit=20&cursor="), ["GET /api/standin/log?limit=20&cursor=2"], "Next reads the next page");
  assert.equal(S.selected, "m3");
  assert.equal(reads("m3"), 1);
  assert.match($("#standin-reader").textContent, /moved to Thursday afternoon/);
  // Previous goes back over messages read: none is read again.
  await fire($("#standin-reader-prev"), "click");
  await fire($("#standin-reader-prev"), "click");
  await settle();
  assert.equal(S.selected, "m1");
  assert.deepEqual([reads("m1"), reads("m2"), reads("m3")], [1, 1, 1], "Previous reads none again");

  // An event says the log changed: m1's row changed, so the message shown is read again, and
  // the delta applies to the pages read; m2, which didn't change, isn't.
  standin.version = 2;
  standin.entries[0] = { ...standin.entries[0], question: "Can you review my design doc by Monday instead? It has four parts." };
  standin.changed = [standin.entries[0]];
  const from = requests.length;
  await sandbox.standinReread("log")();
  await settle();
  assert.deepEqual(made(from, "/api/standin/log"), [
    "GET /api/standin/log?limit=20&since=1", "GET /api/standin/log/m1",
  ], "a change reads what changed, then the message shown in full again");
  assert.match($("#standin-reader").textContent, /It has four parts\./, "the reading pane shows it as it is now");
  assert.deepEqual(rows(), ["m1", "m2", "m3"], "the change applies to the pages read");
  await fire(row("m2"), "click");
  await settle();
  assert.equal(reads("m2"), 1, "a message whose row didn't change isn't read again");

  const q1 = full("q1", 5, "First question for you, with more than forty characters.", { waits: true });
  const q2 = full("q2", 4, "Second question for you, with the answer beyond the preview.", { waits: true });
  const queue = "/api/standin/queue?limit=20";
  const waiting = { collection: "standin-queue", version: 2, full: true, total: 2, limit: 20 };
  routes[`GET ${queue}&since=1`] = { ...waiting, items: [summary(q1)], next: "next+" };
  routes[`GET ${queue}&cursor=next%2B`] = { ...waiting, items: [summary(q2)], next: null };
  routes["GET /api/standin/queue/q2"] = q2;
  const start = requests.length;
  await sandbox.loadStandinLog(["queue"]);
  await fire($("#standin-view-waiting"), "click");
  assert.deepEqual(rows(), ["q1"]);
  assert.equal($("#standin-view-waiting").textContent, "Waiting for you (2)");
  assert.equal($("#standin-messages-more").hidden, false);
  await fire($("#standin-messages-more"), "click");
  assert.deepEqual(rows(), ["q1", "q2"]);
  assert.equal($("#standin-messages-more").hidden, true);
  await Promise.all([fire(row("q2"), "click"), fire(row("q2"), "click")]);
  await fire(row("q2"), "click");
  assert.match($("#standin-reader").textContent, /beyond the preview/);
  assert.deepEqual(made(start, "/api/standin/queue"), [
    `GET ${queue}&since=1`, `GET ${queue}&cursor=next%2B`, "GET /api/standin/queue/q2",
  ]);
  const changed = { ...q2, question: "The edited question that waits for you." };
  routes[`GET ${queue}&since=2`] = {
    ...waiting, version: 3, full: false, changed: [summary(changed)], removed: [], added: [], next: null,
  };
  routes["GET /api/standin/queue/q2"] = changed;
  await sandbox.loadStandinLog(["queue"]);
  assert.deepEqual(rows(), ["q1", "q2"]);
  assert.match($("#standin-reader").textContent, /edited question/, "refresh updates the selected item on page two");
  assert.equal(made(start, "/api/standin/queue/q2").length, 2);
  assert.deepEqual(stray, []);
  assert.deepEqual(toasts, []);
  console.log("ok: opening a stand-in message reads it in full once, and again only when its row changes");
}

const cases = { pane: paneCases, detail: detailCases };
const section = process.argv[2];
assert.ok(cases[section], `usage: node tests/lazy-lists.test.cjs ${Object.keys(cases).join("|")}`);
cases[section]().catch((err) => {
  console.error(err);
  process.exit(1);
});
