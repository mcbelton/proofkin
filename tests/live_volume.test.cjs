// The page's network use at today's volume (#3181), run by tests/ui.rs: the whole page as a
// browser loads it (tests/whole-page.cjs), on a virtual clock, against an agent that answers as
// src/ui/inbox_changes.rs and src/ui/standin_versions.rs do: 116 Inbox requests, 42 messages in
// the stand-in's log, 17 waiting in its queue and its digest, each versioned, and every other
// read with an ETag (src/ui/caching.rs). Each request and its bytes are counted, and each event's.
// - An idle page, shown, for 60 s reads no collection, and under 50 KB in all.
// - One new stand-in question is one event for each collection it changes (the log and the
//   queue) and one read of each, which holds that entry alone; the card shows it. One new Inbox
//   request is one read, which holds that request alone.
// - Back after 5 minutes with the tab hidden, the stream's open reads each collection once,
//   with what changed since: a 304 where nothing did.
"use strict";
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const vm = require("node:vm");
const { Collection, START } = require("./collections-fake.cjs");
const {
  $, Event, EventSource, Versioned, answer, context, document, load, navigate, pageErrors, requests, settle, useVirtualClock, version,
} = require("./whole-page.cjs");

const clock = useVirtualClock(START + 3_600_000);
const KB = 1000;

// ---------- what the agent has ----------
/// `item` with its `field` padded with words until it weighs `bytes` as JSON.
function sized(item, field, bytes) {
  const words = "the stand-in read this in the release channel and kept every word of it ";
  const short = bytes - Buffer.byteLength(JSON.stringify(item));
  if (short <= 0) return item;
  return { ...item, [field]: `${item[field] ?? ""} ${words.repeat(Math.ceil(short / words.length))}`.slice(0, (item[field] ?? "").length + short) };
}
const bytesOf = (value) => Buffer.byteLength(JSON.stringify(value));

// The Inbox (#3181): 116 requests of about 1.5 KB each, 8 of them snoozed and 6 ignored, which
// its answer with no since lists apart, as inbox_changes.rs does.
const inboxRequest = (i, extra = {}) => sized({
  id: `r${String(i).padStart(7, "0")}`, state: "waiting", revision: 1, asked_ms: START - i * 60_000, ask: "mention",
  headline: `Request ${i}: the release notes for the passkey sign-in`, from: "Bob Example", item_count: 1,
  places: [{ source: "teams", source_name: "Teams", where: "Design review", link: null, at_ms: START - i * 60_000 }],
  link: null, refs: [], account: null,
  triage: {
    verdict: "act", kind: null, repo: null, missing: [], confidence: 80, summary: "", why: "Bob asks for the notes.",
    at_ms: START - i * 60_000, model: null, by: "rules", current: true,
  },
  graded: null, grades: [], ...extra,
}, "headline", 1500);
const snoozedOf = (r) => Boolean(r.snoozed) && r.state !== "ignored";
const inbox = new Collection("inbox", "requests", Array.from({ length: 116 }, (_, i) => inboxRequest(i, {
  ...(i >= 100 && i < 108 ? { snoozed: { until_ms: null, at_ms: START - 1000 } } : {}),
  ...(i >= 110 ? { state: "ignored" } : {}),
})), { on: true, counts: { waiting: 102, ignored: 6 }, tallies: {} }, [], (items) => ({
  requests: items.filter((r) => !snoozedOf(r)), snoozed: items.filter(snoozedOf),
}));

// The stand-in: 42 messages in its log of about 2.5 KB each, the 17 newest waiting for the owner
// in its queue at about 2.8 KB each, and its digest at about 14 KB.
const MEGAN = { name: "Megan Bowen", id: "megan@contoso.com" };
const message = (i, extra = {}) => ({
  id: `m${String(i).padStart(7, "0")}`, at_ms: START - i * 600_000, asker: MEGAN, chat_name: "Design review",
  where: "19:design@thread.v2", decision: "take-message", rule: 8, reason: "no topic answers it",
  question: `Question ${i}: can you review my design doc by Friday?`, reply: "Alice's stand-in (AI): I've taken a message for her.",
  ...extra,
});
const logged = (i, extra) => sized(message(i, extra), "reason", 2500);
const waiting = (i, extra) => sized(message(i, { waits: true, ...extra }), "reason", 2800);
const log = new Collection("standin-log", "log", Array.from({ length: 42 }, (_, i) => logged(i, i < 17 ? { waits: true } : {})), {
  retention: { days: 30, shown: "30 days" }, queue_days: 7,
}, [], (items) => ({ log: items }));
const queue = new Collection("standin-queue", "queue", Array.from({ length: 17 }, (_, i) => waiting(16 - i)).reverse()
  .sort((a, b) => a.at_ms - b.at_ms), { reactions: [] }, ["reactions"], (items) => ({ queue: items }));
const gist = (i) => sized({ id: `m${String(i).padStart(7, "0")}`, at: START - i * 600_000, ...MEGAN, asker: MEGAN, gist: "" }, "gist", 700);
const digest = {
  version: START,
  body: {
    period: "away", notices: null, daily: false,
    digest: {
      from: START - 86_400_000, to: START, counts: { answered: 3, taken: 17, skipped: 0 },
      places: [], answered: [gist(40), gist(41), gist(39)], waiting: Array.from({ length: 17 }, (_, i) => gist(i)),
      gaps: [], failed: [], reactions: [], not_running: [], not_running_since: null, budget_spent: [],
    },
  },
};
const digestEtag = () => `W/"standin-digest-${digest.version}"`;

const versioned = (collection) => (_, { path: asked, headers }) => {
  const { status, etag, body } = collection.answer(asked, headers);
  return new Versioned(status, body ?? null, etag);
};
answer("GET /api/inbox", versioned(inbox));
answer("GET /api/standin/log", versioned(log));
answer("GET /api/standin/queue", versioned(queue));
answer("GET /api/standin/digest", (_, { headers }) => {
  if (headers["If-None-Match"] === digestEtag()) return new Versioned(304, null, digestEtag());
  return new Versioned(200, { collection: "standin-digest", version: digest.version, full: true, ...digest.body }, digestEtag());
});
/// Every other read answers with an ETag of its body, and a 304 for an If-None-Match of it.
const hashed = (value) => (_, { headers }) => {
  const body = typeof value === "function" ? value() : value;
  const etag = `W/"${crypto.createHash("sha256").update(JSON.stringify(body)).digest("hex").slice(0, 16)}"`;
  return new Versioned(headers["If-None-Match"] === etag ? 304 : 200, body, etag);
};
const me = {
  name: "boss", short: "abc123", id: "abc123def456", ticket: "ticket0123456789abcdefghij", profile: "boss", version,
  network: "internet", relay: "relay.example", service: true, paused: false, standby: false,
  providers: ["copilot"], accounts: [{ provider: "copilot", account: "ada" }], models: {},
  access: "workspace-write", workspace: "C:/work", serving: true, can_invite: false,
  ui_hosts: [], ui_hosts_link_only: [], shares: [],
};
answer("GET /api/state", hashed({
  me, peers: [], trusted: [], squads: [], feed: [], tasks: [], ignored: [], projects: [], peer_names: {}, approvals: [], builtin_checks: [], seq: 1,
}));
answer("GET /api/inbox/runs", hashed({ runs: [] }));
answer("GET /api/inbox/follows", hashed({ follows: [] }));
answer("GET /api/inbox/actions", hashed({
  handlers: [], actions: [], policies: ["off", "practice", "ask", "auto"], places: [], builtins: [], auto_approvals_forbidden_by: null,
}));
answer("GET /api/inbox/repos", hashed({ repos: [] }));
answer("GET /api/inbox/assigned-work", hashed({ settings: { work_repositories_only: false, me: {}, members: {} }, error: null, follows: [] }));
answer("GET /api/standin", hashed({ offer: { knowledge: [], mcp: [], skills: [] }, topics: [] }));
answer("GET /api/github", hashed({ account: { user: "ada", host: "github.com" }, serving: true, accounts: [], repos: [] }));
answer("GET /api/playbooks", hashed({ playbooks: [] }));
answer("GET /api/skills", hashed({ skills: [], agents: [] }));
answer("GET /api/workiq", hashed({ own: true, signed_in: true, profile: "boss", hint: "" }));
answer("GET /api/tracker", hashed({ linked: false, signed_in: true, other: [] }));

// ---------- what the page sends ----------
const COLLECTIONS = ["/api/inbox", "/api/inbox/runs", "/api/inbox/follows", "/api/standin/log", "/api/standin/queue", "/api/standin/digest"];
const base = (r) => r.path.split("?")[0];
/// The reads of the collections in `sent`, each as `path If-None-Match status`.
const collectionReads = (sent) => sent.filter((r) => r.method === "GET" && COLLECTIONS.includes(base(r)))
  .map((r) => `${r.path} ${r.headers["If-None-Match"] ?? "-"} ${r.status}`);
const weight = (sent) => sent.reduce((sum, r) => sum + r.bytes, 0);
const list = (sent) => sent.map((r) => `${r.method} ${r.path} ${r.status} ${r.bytes} B`).join("; ");
/// What `work` sent: its requests, and the bytes they and the events received weigh.
async function measure(work) {
  const from = requests.length;
  const events = EventSource.bytes;
  await work();
  await settle();
  const sent = requests.slice(from);
  return { sent, bytes: weight(sent) + EventSource.bytes - events };
}
const page = (expression) => vm.runInContext(expression, context);
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const since = (path, collection) => `${path}?since=${collection.version} ${collection.etag()}`;
// The path of the stand-in log's first page (#3182).
const LOG = "/api/standin/log?limit=20";
const QUEUE = "/api/standin/queue?limit=20";
const DIGEST = "/api/standin/digest?summary=1";
// The path of the Inbox's first page (#3182).
const INBOX = "/api/inbox?limit=50";

(async () => {
  await load();
  // The Inbox reads only while its page shows (#3523), and the stand-in's lists only while
  // its card is in view (#3182). Show the Inbox beside Settings › Stand-in to read both.
  // The card is on the page only once Settings is first opened (#3595).
  await settle();
  navigate("#settings/standin");
  page("standinCard().listInView = true");
  $("#inbox-page").hidden = false;
  await page("readsShown()");
  await settle();
  let stream = EventSource.last;
  stream.open();
  await settle();
  assert.deepEqual(pageErrors, [], "the page loads without an error it doesn't catch");
  // The fixture is today's volume: the first reads weigh what the issue measured. The log's
  // and the Inbox's first pages are asked by their limits; this agent answers them whole, as
  // before pages.
  const first = (path) => requests.find((r) => r.path === path && r.status === 200);
  assert.ok(Math.abs(first(INBOX).bytes - 176 * KB) < 10 * KB, `the Inbox weighs ${first(INBOX).bytes} B`);
  assert.ok(Math.abs(first(LOG).bytes - 106 * KB) < 6 * KB, `the log weighs ${first(LOG).bytes} B`);
  assert.ok(Math.abs(first(QUEUE).bytes - 48 * KB) < 4 * KB, `the queue weighs ${first(QUEUE).bytes} B`);
  assert.ok(Math.abs(first(DIGEST).bytes - 14 * KB) < 2 * KB, `the digest weighs ${first(DIGEST).bytes} B`);
  assert.equal(page("inboxState.info.requests.length"), 116, "the Inbox keeps its snoozed requests among the others");
  assert.equal(page("standinState.queue.length"), 17);
  assert.equal(page("standinState.log.log.length"), 42);

  // An idle page, shown, for 60 s: the agent's keepalive every 15 s, and nothing else.
  const idle = await measure(async () => {
    for (let at = 0; at < 60_000; at += 15_000) {
      await clock.advance(15_000);
      stream.send({}, "keepalive");
    }
  });
  assert.deepEqual(collectionReads(idle.sent), [], `an idle page reads no collection: ${list(idle.sent)}`);
  assert.ok(idle.bytes < 50 * KB, `an idle minute reads ${idle.bytes} B: ${list(idle.sent)}`);

  // One new stand-in question, taken as a message: one event for the log and one for the queue,
  // each read once, and only the new entry comes. The card shows it, waiting for the owner.
  const asked = waiting(-1, { question: "Can you sign off the launch plan today?" });
  const had = { log: log.version, queue: queue.version };
  const question = await measure(async () => {
    stream.send(log.set([asked, ...log.items]));
    stream.send(queue.set([...queue.items, asked]));
  });
  assert.deepEqual(collectionReads(question.sent), [
    `${LOG}&since=${had.log} W/"standin-log-${had.log}" 200`,
    `${QUEUE}&since=${had.queue} W/"standin-queue-${had.queue}" 200`,
  ], "one read of each collection the question changed, of what changed since");
  assert.equal(question.sent.length, 2, `nothing else is read: ${list(question.sent)}`);
  assert.ok(question.bytes < 2 * bytesOf(asked) + 2 * KB, `a new question moves ${question.bytes} B`);
  assert.equal(page("standinState.queue.length"), 18);
  assert.equal(page("standinState.log.log.length"), 43);
  assert.ok(page("Array.isArray(standinState.reactions)"), "the queue's reactions stay a list after a delta");
  assert.equal(words($("#standin-view-waiting")), "Waiting for you (18)");
  assert.ok(words($("#standin-messages")).includes("Can you sign off the launch plan today?"), "the card shows the new question");

  // One new Inbox request: one read, of what changed since; its runs and follows, which have no
  // event of their own, answer 304.
  const added = inboxRequest(200, { headline: "Review the launch plan" });
  const hadInbox = inbox.version;
  const request = await measure(async () => {
    stream.send(inbox.set([added, ...inbox.items]));
  });
  const reads = collectionReads(request.sent);
  assert.deepEqual(reads.filter((r) => r.startsWith("/api/inbox?")), [`${INBOX}&since=${hadInbox} W/"inbox-${hadInbox}" 200`]);
  assert.ok(reads.filter((r) => !r.startsWith("/api/inbox?")).every((r) => r.endsWith(" 304")), `the rest answer 304: ${reads}`);
  assert.equal(request.sent.length, reads.length, `nothing else is read: ${list(request.sent)}`);
  assert.ok(request.bytes < bytesOf(added) + 2 * KB, `a new Inbox request moves ${request.bytes} B`);
  assert.equal(page("inboxState.info.requests.length"), 117);
  assert.equal(words($("#inbox-fresh-show")), "1 new – show", "the new request waits to be shown");

  // Away for 5 minutes, the tab hidden: its stream closes. Meanwhile the Inbox gets a request
  // and loses a snoozed one, and the log a message that waits for nothing; the queue and the
  // digest don't change.
  document.hidden = true;
  document.visibilityState = "hidden";
  document.dispatchEvent(new Event("visibilitychange"));
  assert.equal(stream.readyState, EventSource.CLOSED, "a hidden tab closes its stream");
  const away = await measure(() => clock.advance(5 * 60_000));
  assert.deepEqual(collectionReads(away.sent), [], `a hidden tab reads no collection: ${list(away.sent)}`);
  const gone = inbox.items.find(snoozedOf);
  const later = inboxRequest(201, { headline: "The launch moved to Monday" });
  inbox.set([later, ...inbox.items.filter((r) => r !== gone)]);
  const answered = logged(-2, { decision: "answer", question: "When is the launch?" });
  log.set([answered, ...log.items]);
  const hadAll = { inbox: inbox.version - 1, log: log.version - 1, queue: queue.version };
  // Shown again, the tab opens a stream, and its open reads each collection once.
  const back = await measure(async () => {
    document.hidden = false;
    document.visibilityState = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    assert.notEqual(EventSource.last, stream, "shown again, the tab opens a new stream");
    stream = EventSource.last;
    stream.open();
    // The agent's events moved on while the stream was closed (#3182).
    stream.send({ type: "opened", seq: Number.MAX_SAFE_INTEGER }, "opened");
  });
  const again = collectionReads(back.sent).sort();
  assert.deepEqual(again, [
    `/api/inbox/follows ${requests.findLast((r) => r.path === "/api/inbox/follows").headers["If-None-Match"]} 304`,
    `/api/inbox/runs ${requests.findLast((r) => r.path === "/api/inbox/runs").headers["If-None-Match"]} 304`,
    `${INBOX}&since=${hadAll.inbox} W/"inbox-${hadAll.inbox}" 200`,
    `${DIGEST} ${digestEtag()} 304`,
    `${LOG}&since=${hadAll.log} W/"standin-log-${hadAll.log}" 200`,
    `${QUEUE}&since=${hadAll.queue} W/"standin-queue-${hadAll.queue}" 304`,
  ].sort(), "each collection is read once, with what changed since, and a 304 where nothing did");
  const moved = back.sent.filter((r) => COLLECTIONS.includes(base(r))).reduce((sum, r) => sum + r.bytes, 0);
  assert.ok(moved < bytesOf(later) + bytesOf(answered) + 2 * KB, `the collections moved ${moved} B`);
  assert.equal(page("inboxState.info.requests.length"), 117, "one request added and one snoozed request removed");
  assert.ok(!page(`inboxState.info.requests.some((r) => r.id === ${JSON.stringify(gone.id)})`), "the removed snoozed request is gone");
  assert.equal(page("standinState.log.log.length"), 44);
  assert.equal(page("standinState.queue.length"), 18);
  // Shown for 5 minutes with nothing changed: the slow refresh reads none of the Inbox's
  // collections. Its runs and follows name no collection, but the Inbox's events read them.
  const shownIdle = await measure(async () => {
    for (let at = 0; at < 5 * 60_000; at += 15_000) {
      await clock.advance(15_000);
      stream.send({}, "keepalive");
    }
  });
  const inboxReads = collectionReads(shownIdle.sent).filter((r) => r.startsWith("/api/inbox"));
  assert.deepEqual(inboxReads, [], `5 idle minutes read none of the Inbox: ${list(shownIdle.sent)}`);
  assert.deepEqual(pageErrors, [], "nothing failed that the page doesn't catch");
  console.log("ok: an idle page reads no collection, and a change or a reconnect reads only what changed");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
