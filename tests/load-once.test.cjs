// The page reads each endpoint once per load (#3182), run by tests/ui.rs: the whole page as a
// browser loads it (tests/whole-page.cjs), on a virtual clock.
// - At start, with the stream opened as the agent opens it (`opened` with the seq of the state
//   it read), every GET is sent once, and the feed is the state's newest page: no read of
//   /api/feed.
// - A stream that opens again (the agent's `reopen`) with an `opened` no newer than what the
//   page heard reads nothing again but the private chat's catch-up.
// - One that opens after events the page missed reads the state again, once, and each other
//   endpoint once in that load, even when an event comes on it while it checks its state.
// - The feed's Show more reads the page before its newest, once, and puts it above.
// - Settings opens reading the settings that waited for it once each.
"use strict";
const assert = require("node:assert/strict");
const { $, EventSource, Versioned, answer, context, document, load, navigate, pageErrors, requests, settle, useVirtualClock, version } =
  require("./whole-page.cjs");

useVirtualClock(Date.UTC(2025, 0, 1));
const SEQ = 1_700_000_000_000_000;
const me = {
  name: "boss", short: "abc123", id: "abc123def456", profile: "boss", version, providers: ["copilot"],
  accounts: [], models: {}, shares: [], ui_hosts: [], ui_hosts_link_only: [],
};
// 45 items in the feed: the state holds the newest 30, oldest first, and the cursor to the 15
// before them; GET /api/feed answers newest first, as src/ui/feed.rs does.
const item = (i) => ({ id: i, kind: "system", level: "info", text: `item ${i}`, ts: Date.UTC(2025, 0, 1) - (45 - i) * 1000 });
const items = (from, to) => Array.from({ length: to - from + 1 }, (_, k) => item(from + k));
const task = {
  id: 7, provider: "copilot", status: "done", state: "done", started_ms: SEQ / 1000, finished_ms: SEQ / 1000 + 1000,
  title: "Summarize the change", peer: "ada", target: "ada", folder: "app", has_output: true,
  counts: { images: 0, attachments: 1, checks: 2 },
};
let needsYou = 0;
answer("GET /api/workers", { workers: [], folders: [], profile: "boss" });
const snapshot = () => ({
  me, peers: [], trusted: [], squads: [], tasks: [task], ignored: [], projects: [], peer_names: {}, approvals: [],
  counts: { tasks: 1, approvals: 0, needs_you: needsYou },
  builtin_checks: [], seq: SEQ, feed: items(16, 45), feed_page: { version: "v1", total: 45, next: "c15", limit: 30 },
});
answer("GET /api/state", () => new Versioned(200, {
  ...snapshot(), collection: "state", version: 1, full: true,
}, 'W/"state-1"'));
answer("GET /api/state?since=1", () => new Versioned(304, null, 'W/"state-1"'));
answer("GET /api/tasks/7", { status: 200, body: {
  ...task, prompt: "Summarize the change in **detail**.", output: "The **finished** result.",
  attachments: [{ name: "notes.txt", chars: 5 }],
} });
answer("GET /api/feed", (_, { path }) => {
  assert.equal(path, "/api/feed?limit=30&cursor=c15", "Show more reads the page before the newest");
  return { items: items(1, 15).reverse(), version: "v1", total: 45, next: null, limit: 30 };
});

const gets = (from = 0) => requests.slice(from).filter((r) => r.method === "GET").map((r) => r.path);
function readTwice(paths) {
  const counts = new Map();
  for (const path of paths) {
    const p = path.split("?")[0];
    counts.set(p, (counts.get(p) ?? 0) + 1);
  }
  return [...counts].filter(([, n]) => n > 1).map(([p, n]) => `${p} (${n} times)`);
}
const chatCatchUp = (p) => p.startsWith("/api/private-chat");
const feedTexts = () => document.querySelectorAll("#feed .sys .sys-body").map((n) => n.textContent);

(async () => {
  await load();
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq: SEQ }, "opened");
  await settle(60);
  const start = gets();
  // The first view reads only what it draws (#3182): the settings, the cards below the Inbox
  // and the Lead tab's session wait until they show, and the Inbox, on its own page (#3523),
  // reads only what its handlers did, for what waits on you in Needs you.
  assert.deepEqual([...start].sort(), [
    "/api/chat/conversations", "/api/develop/sessions", "/api/develop/waiting", "/api/github",
    "/api/inbox/runs", "/api/private-chat", "/api/start", "/api/state",
    "/api/tracker", "/api/workers", "/api/workiq",
  ], `the page reads what its first view shows: ${start.join(", ")}`);
  assert.deepEqual(readTwice(start), [], "each endpoint is read once at start");
  assert.equal(start.filter((p) => p.startsWith("/api/state")).length, 1);
  assert.ok(!start.some((p) => p.startsWith("/api/feed")), "the feed comes with the state");
  assert.equal(feedTexts().length, 30, "the state's newest page shows");
  assert.equal(feedTexts()[0], "item 16");
  const card = () => $("#task-7");
  const toggle = () => card().querySelector(".task-details summary").click();
  const taskReads = () => gets().filter((path) => path === "/api/tasks/7").length;
  assert.match(card().textContent, /ada:app/);
  assert.match(card().textContent, /Summarize the change/);
  assert.match(card().textContent, /1 attachment · 2 checks/);
  assert.doesNotMatch(card().textContent, /in detail|finished result/);
  toggle();
  await settle();
  assert.equal(taskReads(), 1);
  assert.match(card().textContent, /Summarize the change in detail/);
  assert.match(card().textContent, /notes\.txt/);
  assert.match(card().querySelector(".result").textContent, /finished result/);

  // The agent asks the page to open its stream again; nothing was sent meanwhile.
  let before = requests.length;
  EventSource.last.send({ type: "reopen" }, "reopen");
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq: SEQ }, "opened");
  await settle(60);
  assert.deepEqual(gets(before).filter((p) => !chatCatchUp(p)), [], "a stream that missed nothing reads nothing again");

  // Opened again after three events the page didn't hear: it loads again, each endpoint once.
  before = requests.length;
  EventSource.last.send({ type: "reopen" }, "reopen");
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq: SEQ + 3 }, "opened");
  await settle(60);
  const again = gets(before).filter((p) => !chatCatchUp(p));
  assert.equal(again.filter((p) => p.startsWith("/api/state")).length, 1, "the state is read again once");
  const refreshed = requests.slice(before).find((r) => r.path === "/api/state?since=1");
  assert.equal(refreshed.headers["If-None-Match"], 'W/"state-1"');
  assert.equal(refreshed.status, 304);
  assert.deepEqual(readTwice(again), [], "each endpoint is read once in the load again");
  assert.ok(again.length >= 8 && again.length <= 12, `the load again reads what the page shows: ${again.join(", ")}`);
  assert.equal(taskReads(), 1, "an unchanged summary on reconnect keeps the open task's read");
  assert.ok(card().querySelector(".task-details").open);
  assert.match(card().querySelector(".result").textContent, /finished result/);
  toggle();
  assert.doesNotMatch(card().textContent, /in detail|finished result/);
  toggle();
  await settle();
  assert.equal(taskReads(), 2, "reopening reads it once again");

  // Opened again after an event the page didn't hear, with the next event already coming while
  // the page checks its state: what it heard before this stream opened says it missed one.
  before = requests.length;
  EventSource.last.send({ type: "reopen" }, "reopen");
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq: SEQ + 1 }, "opened");
  EventSource.last.send({ type: "approvals", seq: SEQ + 2, approvals: [] });
  await settle(60);
  const missed = gets(before).filter((p) => !chatCatchUp(p));
  assert.equal(missed.filter((p) => p.startsWith("/api/state")).length, 1, `a missed event loads again: ${missed.join(", ")}`);

  // Show more puts the 15 before the newest page above it, read once, and is gone at the start.
  before = requests.length;
  const more = $("#feed .feed-more");
  assert.equal(more?.textContent, "Show more");
  more.click();
  await settle(20);
  assert.deepEqual(gets(before), ["/api/feed?limit=30&cursor=c15"]);
  const texts = feedTexts();
  assert.equal(texts.length, 45);
  assert.equal(texts[0], "item 1");
  assert.equal(texts[15], "item 16");
  assert.equal($("#feed .feed-more"), null, "nothing before the first item");

  // Only the Inbox needs attention. It stays unread while collapsed, even as the
  // count changes with no change to any task, approval or previously drawn row.
  $("#tasks-pane-toggle").click();
  before = requests.length;
  let revision = 1;
  for (const n of [3, 0, 1]) {
    needsYou = n;
    const { tasks, ...fields } = snapshot();
    const since = revision++;
    answer(`GET /api/state?since=${since}`, new Versioned(200, {
      ...fields, collection: "state", version: revision, since, full: false, added: [], changed: [], removed: [],
    }, `W/"state-${revision}"`));
    await context.loadState();
    assert.equal($("#tasks-pane-needs-you").hidden, n === 0);
    if (n) assert.equal($("#tasks-pane-needs-you-count").textContent, n === 1 ? "1 needs you" : "3 need you");
  }
  assert.deepEqual(gets(before).filter((p) => p.startsWith("/api/inbox")), []);
  before = requests.length;
  const inboxChanged = (version, n) => EventSource.last.send({
    type: "collection", collection: "inbox", seq: SEQ + version, version, inbox_counts: { needs_you: n },
  });
  inboxChanged(7, 0);
  assert.ok($("#tasks-pane-needs-you").hidden);
  inboxChanged(9, 1);
  inboxChanged(8, 3);
  await settle();
  assert.equal($("#tasks-pane-needs-you-count").textContent, "1 needs you");
  assert.deepEqual(gets(before), [], "live counts need neither a page nor a fresh snapshot");
  assert.equal(taskReads(), 2);
  answer("GET /api/inbox/runs", { runs: [] });
  $("#tasks-pane-needs-you").click();
  await settle(60);
  assert.equal(document.activeElement, $("#needs-you-h"), "focus reaches the strip once its Inbox item arrives");
  // The request waits for an answer, not a sign-off: Needs you counts it, from the state's
  // counts, and the Inbox's list waits for its page (#3523).
  assert.match($("#needs-you-list").textContent, /1 Inbox request/);
  assert.ok(!gets(before).some((p) => p.startsWith("/api/inbox?")), "the Inbox's list isn't read for its count");

  const { tasks, ...fields } = snapshot();
  answer(`GET /api/state?since=${revision}`, new Versioned(200, {
    ...fields, collection: "state", version: 5, since: revision, full: false,
    added: [{ ...task, id: 8, title: "New summary" }], changed: [], removed: [7],
  }, 'W/"state-5"'));
  await context.loadState();
  assert.equal(card(), null, "a removed task leaves the list");
  assert.match($("#task-8").textContent, /New summary/);
  assert.equal(taskReads(), 2, "merging summaries didn't reload details");

  // Settings opens on Data and retention: the assigned-work handler's settings and the
  // stand-in's, which waited for it to show, are read as it opens, each once.
  before = requests.length;
  navigate("#settings/data");
  await settle(60);
  const settings = gets(before).filter((p) => !chatCatchUp(p));
  for (const p of ["/api/inbox/assigned-work", "/api/standin"]) {
    assert.equal(settings.filter((s) => s === p).length, 1, `${p} is read once as Settings opens: ${settings.join(", ")}`);
  }

  assert.deepEqual(pageErrors.map(String), []);
  console.log(`ok: ${start.length} reads at start, each once`);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
