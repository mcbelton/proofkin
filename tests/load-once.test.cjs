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
// - Settings reads just the addressed section, then search results as they scroll into view,
//   with one read per endpoint across a visit (#3536).
"use strict";
const assert = require("node:assert/strict");
const { $, Event, EventSource, Versioned, answer, context, document, load, navigate, pageErrors, requests, settle, useVirtualClock, version } =
  require("./whole-page.cjs");

const clock = useVirtualClock(Date.UTC(2025, 0, 1));
const watched = new Map();
context.IntersectionObserver = class {
  constructor(callback) { this.callback = callback; }
  observe(node) { watched.set(node, this); }
  unobserve(node) { watched.delete(node); }
  disconnect() {
    for (const [node, observer] of watched) if (observer === this) watched.delete(node);
  }
};
const SEQ = 1_700_000_000_000_000;
const me = {
  name: "boss", short: "abc123", id: "abc123def456", profile: "boss", version, providers: ["copilot"],
  accounts: [], models: {}, shares: [], ui_hosts: [], ui_hosts_link_only: [], can_invite: true,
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
answer("GET /api/github", { account: { user: "ada", host: "github.com" }, serving: true, accounts: [], repos: [] });
answer("GET /api/inbox/repos", { repos: [] });
const snapshot = () => ({
  me, peers: [], trusted: [], squads: [], tasks: [task], ignored: [], projects: [], peer_names: {}, approvals: [],
  counts: { tasks: 1, approvals: 0, needs_you: needsYou, inbox: { on: false } },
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

async function settingsReads() {
  const plans = "/api/plans/settings";
  const flags = Object.fromEntries(["auto-limits", "delegate-knowledge", "fix-main-first", "work-off", "install-ci-rust",
    "upgrade-peers", "install-releases", "cancel-ci-on-conflict", "delegate", "auto-resume"].map((k) => [k, { enabled: false }]));
  const body = {
    ...flags, checks: { mode: "local" }, merge: { mode: "owner" }, "merge-queue": { mode: "strict" },
    "keep-awake": { mode: "plugged-in", status: "idle" }, limits: { limits: {}, ranges: {}, ranges_summary: "default" },
  };
  const etag = 'W/"settings-1"';
  answer(`GET ${plans}`, new Versioned(200, body, etag));
  answer("PUT /api/plans/auto-resume", (sent) => sent);
  answer("GET /api/skills", { skills: [{ name: "inspect", source: "profile" }], agents: [] });
  answer("GET /api/factory/agents", { agents: [] });
  answer("GET /api/factory/catalog", { entries: [] });
  answer("GET /api/plugins", { plugins: [] });
  answer("GET /api/mcp", { shares: [], templates: [] });
  answer("GET /api/connect", { on: false });
  answer("GET /api/invites", []);
  answer("GET /api/reviews", { serving: true, offers: [], skills: [], agents: [], peers: [], folders: [] });
  answer("GET /api/profile/name", { name: "Ada", default: "Ada", max_chars: 100 });
  answer("GET /api/plans/merge-freeze", { freeze: null });
  answer("GET /api/lessons/pulls", { pulls: [] });
  answer("GET /api/deps/pulls", { repos: [] });
  const accounts = { hosts: [], repos: [], trackers: [], events: [], state_at_ms: null };
  answer("GET /api/repo-accounts", accounts);
  answer("GET /api/settings/history", { settings: [] });
  answer("GET /api/inbox/actions", { handlers: [], actions: [], policies: [], builtins: [] });
  answer("GET /api/inbox/assigned-work", { settings: { me: {}, members: {} }, follows: [] });
  answer("GET /api/inbox/standing-approvals", { standing: [], days: 30 });
  answer("GET /api/tunnel", { ready: "ready", tunnel: null });
  answer("GET /api/devices", { devices: [] });
  answer("GET /api/chat/settings", { settings: {}, limits: {} });
  answer("GET /api/plans/draft/defaults", { model: "opus", effort: "high", usual: [] });
  answer("GET /api/standin", {
    active: false, inactive: [], away: { setting: "auto" }, polls: { gaps: [] }, topics: [], label: { text: "Ada" },
    retention: { days: 30 },
  });
  async function expectReads(action, paths) {
    const from = requests.length;
    action();
    await settle(40);
    assert.deepEqual(gets(from).sort(), [...paths].sort());
  }
  const open = (hash, paths) => expectReads(() => navigate(hash), paths);
  const event = (type, fields = {}) => EventSource.last.send({ type, ...fields });
  const branches = "/api/repos/app/branches";
  answer(`GET ${branches}`, { states: { "p2p/test": { safe_to_delete: true, in_base: true } } });
  answer("GET /api/github", {
    account: { user: "ada", host: "github.com" }, serving: true, accounts: [],
    repos: [{ name: "app", slug: "ada/app", host: "github.com", branch: "main",
      branches: [{ name: "p2p/test", unix: 1, subject: "A change" }] }],
  });
  answer("GET /api/tracker", { linked: false, signed_in: true, other: [] });
  await expectReads(() => event("github"), ["/api/github"]);
  // Skills and Develop can open their dialogs before the cards that summarize them exist.
  await context.openTools("skills");
  assert.match($("#skill-groups").textContent, /inspect/);
  $("#tools-dialog").close();
  await context.loadFactory();
  await context.factoryDeletedHere("draft", { undo_ms: 60000 });
  assert.equal(document.activeElement, $("#develop-factory [data-undo]"));
  assert.equal(document.querySelectorAll(".settings-section").length, 0);
  assert.equal($("#github"), null, "a live update before the first visit keeps the sections off the page");
  const visit = requests.length;
  await open("#settings", [plans, "/api/profile/name", "/api/reviews"]);
  assert.match($("#github").textContent, /ada\/app/, "the first visit draws the latest GitHub answer");
  assert.match($("#tools-summary").textContent, /1 skill/);
  assert.ok($("#factory-list [data-undo]"), "the factory row picks up the pending Undo");
  await expectReads(() => { event("tunnel"); event("catalog"); event("deps"); }, []);
  await clock.advance(300);
  assert.deepEqual(gets(visit).sort(), [plans, "/api/profile/name", "/api/reviews"]);
  assert.equal($("#settings-agent").hidden, false);
  assert.match($("#plan-auto-resume").textContent, /Turn on/);
  await expectReads(() => $("#plan-auto-resume").click(), []);
  assert.equal(requests.at(-1).path, "/api/plans/auto-resume");
  assert.equal(requests.at(-1).method, "PUT");
  await context.loadAutoResume();
  assert.match($("#plan-auto-resume").textContent, /Turn off/);
  const search = $("#settings-search");
  const find = (words) => expectReads(() => {
    search.value = words;
    search.dispatchEvent(new Event("input"));
  }, []);
  await find("github");
  assert.ok(!$("#settings-github").hidden);
  await expectReads(() => {
    navigate("#settings/github");
    // Even if it beats the cold GET, the snapshot arrives without another read.
    event("repo-accounts", { accounts: { ...accounts, state_at_ms: 1 } });
  }, ["/api/plans/merge-freeze", "/api/lessons/pulls", "/api/deps/pulls",
    "/api/repo-accounts", "/api/inbox/repos", branches]);
  assert.match($("#repo-accounts").textContent, /No account yet/);
  assert.match($("#github .branch-state").textContent, /on main/);
  await expectReads(() => { event("github"); event("tracker"); }, ["/api/github", "/api/tracker"]);
  assert.match($("#github .branch-state").textContent, /on main/);
  await open("#settings/workers", ["/api/factory/agents", "/api/factory/catalog", "/api/skills"]);
  await open("#settings/tools", ["/api/plugins", "/api/mcp", "/api/connect"]);
  assert.match($("#tools-summary").textContent, /1 skill/);
  await open("#settings/folders", []);
  await open("#settings/workiq", []);
  await open("#settings/models", ["/api/plans/draft/defaults"]);
  assert.equal($("#setting-draft-plans-value .setting-now-value").textContent, "opus · high reasoning");
  await open("#settings/peers", ["/api/invites", "/api/settings/history"]);
  await open("#settings/inbox", ["/api/inbox/actions", "/api/inbox/assigned-work", "/api/inbox/standing-approvals"]);
  // Both sections ask for the same stand-in before the first answer arrives.
  await expectReads(() => {
    navigate("#settings/data");
    navigate("#settings/standin");
    navigate("#settings/data");
  }, ["/api/standin", "/api/chat/settings"]);
  assert.match($("#setting-standin-retention-value").textContent, /30 days/);
  await open("#settings/agent", []);
  assert.match($("#plan-auto-resume").textContent, /Turn off/);

  // Search shows matching sections together. Only the intersection starts a new read.
  const access = $("#settings-access");
  await find("remote access");
  assert.ok(!access.hidden && watched.has(access));
  const intersect = (isIntersecting) => watched.get(access).callback([{ target: access, isIntersecting }]);
  await expectReads(() => intersect(false), []);
  await expectReads(() => intersect(true), ["/api/tunnel", "/api/devices"]);
  await expectReads(() => { intersect(false); intersect(true); }, []);
  await open("#settings/access", []);
  assert.deepEqual(readTwice(gets(visit)), []);
  assert.deepEqual(requests.slice(visit).filter((r) => r.status !== 200).map((r) => r.path), []);

  navigate("#");
  await settle();
  await open("#settings/data", ["/api/standin", "/api/chat/settings"]);
  await open("#settings/folders", [plans]);
  assert.equal(requests.at(-1).headers["If-None-Match"], etag);
  navigate("#");
  await settle();
  answer(`GET ${plans}`, new Versioned(304, null, etag));
  await open("#settings/github", [plans, "/api/plans/merge-freeze", "/api/lessons/pulls", "/api/deps/pulls",
    "/api/repo-accounts", "/api/inbox/repos", branches]);
  assert.equal(requests.findLast((r) => r.path === plans).headers["If-None-Match"], etag);
  assert.equal($("#plan-merge-state").textContent, "Off");
  assert.equal($("#plan-merge-error").textContent, "");

  // No event says a pull request opened, closed or merged: the slow refresh reads the branches'
  // status again, though their rows are the same.
  const slow = requests.length;
  context.refreshSlowPanels();
  await settle(40);
  assert.ok(gets(slow).includes(branches), `the slow refresh reads ${branches}: ${gets(slow).join(", ")}`);

  // A repository linked since the section showed gets its Inbox settings.
  const web = { name: "web", slug: "ada/web", host: "github.com", branch: "main", branches: [] };
  answer("GET /api/github", {
    account: { user: "ada", host: "github.com" }, serving: true, accounts: [],
    repos: [{ name: "app", slug: "ada/app", host: "github.com", branch: "main",
      branches: [{ name: "p2p/test", unix: 1, subject: "A change" }] }, web],
  });
  answer("GET /api/inbox/repos", { repos: [{ name: "github.com/ada/web", host: "github.com", slug: "ada/web", connected: true, on: true }] });
  await expectReads(() => event("github"), ["/api/github", "/api/inbox/repos"]);
  assert.ok($('#github [data-inbox-settings="github.com/ada/web"]'), "the new repository's Inbox settings show");

  // A change announced while the combined GET is pending must not be swallowed by it.
  let version = 1;
  answer(`GET ${plans}`, () => new Versioned(200, {
    ...body, merge: { mode: ++version === 2 ? "owner" : "auto" },
  }, `W/"settings-${version}"`));
  await expectReads(() => { event("limits"); event("limits"); }, [plans, plans]);
  assert.equal($("#plan-merge-state").textContent, "On");

  // A save that finished before the read is tried again is in that try's answer: a change made
  // elsewhere after it wins.
  let release;
  let tries = 0;
  const owner = (n) => new Versioned(200, { ...body, merge: { mode: "owner" } }, `W/"settings-${n}"`);
  answer(`GET ${plans}`, () => (++tries === 1 ? new Promise((resolve) => { release = () => resolve(owner(10)); }) : owner(11)));
  answer("PUT /api/plans/merge", (sent) => sent);
  await expectReads(() => event("limits"), [plans]);
  await context.savePlanSetting("/api/plans/merge", { method: "PUT", body: JSON.stringify({ mode: "auto" }) });
  event("limits");
  release();
  await settle(40);
  assert.equal(tries, 2);
  assert.equal($("#plan-merge-state").textContent, "Off");

  // Visiting the plan controls doesn't make them a permanent dependency of other sections.
  await open("#settings/workers", ["/api/factory/agents", "/api/factory/catalog", "/api/skills"]);
  answer("GET /api/runs?lists=true", { resuming: [], auto_resumes: [], run_links: [] });
  await expectReads(() => event("plan-settings"), ["/api/runs?lists=true"]);
  await open("#settings/folders", [plans]);

  // A pull request arriving later still needs the deferred merge hold, even outside Settings.
  navigate("#");
  await settle();
  const pull = { ...task, id: 9, plan: 10, step: "fix", status: "running", state: "running",
    finished_ms: null, pull_request: true };
  await expectReads(() => event("task", { task: pull }), ["/api/plans/merge-freeze"]);
  await expectReads(() => event("task", { task: pull }), []);
}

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
  assert.match($("#inbox-line-text").textContent, /The Inbox is off/);
  assert.equal($("#inbox-line-enable").hidden, false);
  assert.equal(start.filter((p) => p.startsWith("/api/state")).length, 1);
  assert.ok(!start.some((p) => p.startsWith("/api/feed")), "the feed comes with the state");
  assert.equal(feedTexts().length, 30, "the state's newest page shows");
  assert.equal(feedTexts()[0], "item 16");
  // Task 7 ended before today: its group starts collapsed and draws its cards as it opens (#3184).
  assert.equal($("#task-7"), null);
  $('[data-group-toggle="ended-earlier"]').click();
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
    type: "collection", collection: "inbox", seq: SEQ + version, version, inbox_counts: { needs_you: n, on: true },
  });
  inboxChanged(7, 0);
  await settle();
  assert.ok($("#tasks-pane-needs-you").hidden);
  assert.equal($("#inbox-line-enable").hidden, true, "the new Inbox status arrived with the count");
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

  await settingsReads();

  assert.deepEqual(pageErrors.map(String), []);
  console.log(`ok: ${start.length} reads at start, each once`);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
