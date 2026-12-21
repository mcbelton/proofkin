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
const { $, EventSource, answer, document, load, navigate, pageErrors, requests, settle, useVirtualClock, version } =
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
answer("GET /api/state", () => ({
  me, peers: [], trusted: [], squads: [], tasks: [], ignored: [], projects: [], peer_names: {}, approvals: [],
  builtin_checks: [], seq: SEQ, feed: items(16, 45), feed_page: { version: "v1", total: 45, next: "c15", limit: 30 },
}));
answer("GET /api/feed", (_, { path }) => {
  assert.equal(path, "/api/feed?limit=30&cursor=c15", "Show more reads the page before the newest");
  return { items: items(1, 15).reverse(), version: "v1", total: 45, next: null, limit: 30 };
});

const gets = (from = 0) => requests.slice(from).filter((r) => r.method === "GET").map((r) => r.path);
function readTwice(paths) {
  const counts = new Map();
  for (const p of paths) counts.set(p, (counts.get(p) ?? 0) + 1);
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
  // and the Lead tab's session wait until they show.
  assert.deepEqual([...start].sort(), [
    "/api/chat/conversations", "/api/develop/sessions", "/api/develop/waiting",     "/api/github",
        "/api/inbox/actions", "/api/inbox/follows", "/api/inbox/runs", "/api/inbox?limit=50", "/api/private-chat", "/api/start", "/api/state",
    "/api/tracker", "/api/workers", "/api/workiq",
  ], `the page reads what its first view shows: ${start.join(", ")}`);
  assert.deepEqual(readTwice(start), [], "each endpoint is read once at start");
  assert.equal(start.filter((p) => p.startsWith("/api/state")).length, 1);
  assert.ok(!start.some((p) => p.startsWith("/api/feed")), "the feed comes with the state");
  assert.equal(feedTexts().length, 30, "the state's newest page shows");
  assert.equal(feedTexts()[0], "item 16");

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
  assert.deepEqual(readTwice(again), [], "each endpoint is read once in the load again");
  assert.ok(again.length > 10 && again.length <= 15, `the load again reads what the page shows: ${again.join(", ")}`);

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
