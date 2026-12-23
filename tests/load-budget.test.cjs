// The first load's budget (#3182), run by tests/ui.rs against a real agent on the performance
// fixture (e2e/perf/fixture.mjs) at today's volume and at ten times it:
//
//   node tests/load-budget.test.cjs SCALE BASE TOKEN
//
// The whole page as a browser loads it (tests/whole-page.cjs), each request it sends answered
// by the agent at BASE, signed in with TOKEN. The stream opens as the agent opens it (`opened`
// with the seq of the state the page read), and once nothing is left to answer, the first view
// must have sent at most 15 requests (e2e/perf/budgets.json's cold-requests) whose answers weigh
// at most 300,000 bytes in all (cold-api-bytes), each endpoint read once. Then bring each card
// into view and open individual items (#3505). Time Settings on the warm agent (#3536). Only
// the first view's requests go back to Rust for cold timing, as JSON after the "ok: ..." line.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
// The page's time zone is one where it is midday now: Tasks folds away what ended before local
// midnight, and the fixture's tasks ended over the last hours, so just after midnight no done
// task's card would be drawn. (Etc/GMT-5 is five hours ahead of UTC.)
const hoursAhead = 12 - new Date().getUTCHours();
process.env.TZ = `Etc/GMT${hoursAhead > 0 ? "-" : "+"}${Math.abs(hoursAhead)}`;
const { $, EventSource, context, idle, load, navigate, pageErrors, requests, serveFrom, toasts, useVirtualClock } =
  require("./whole-page.cjs");

const MAX_REQUESTS = 15;
const MAX_BYTES = 300_000;
const SETTINGS_MS = process.env.PROOFKIN_STRICT_LOAD_BUDGET !== undefined ? 400 : 10_000;
const [scale, base, token] = process.argv.slice(2);
assert.ok(["1", "10"].includes(scale) && base && token, "usage: node tests/load-budget.test.cjs SCALE BASE TOKEN");
serveFrom(base, token);
// Let short deferred reads run, but don't charge a slow machine's five-second Get started
// retry to whichever card happens to be opening. The Rust replay still uses wall time.
const clock = useVirtualClock(Date.now());
async function settled() {
  await idle();
  await clock.advance(350);
  await idle();
}
// A wait nothing ends (no timer or request left) mustn't pass as a run that ended well.
process.on("exit", (code) => {
  if (code === 0 && !finished) {
    console.error("the test ended before its checks ran");
    process.exitCode = 1;
  }
});
let finished = false;

// The whole page has no layout. Deliver the browser's intersection to the actual observers
// the page registered, just as in lazy-lists.test.cjs.
const watched = new Map();
context.IntersectionObserver = class {
  constructor(callback) { this.callback = callback; }
  observe(node) { watched.set(node, this); }
  unobserve(node) { watched.delete(node); }
  disconnect() {
    for (const [node, observer] of watched) if (observer === this) watched.delete(node);
  }
};

async function scrollToCard(node) {
  assert.ok(node && !node.closest("[hidden]"), `the card ${node?.id} shows`);
  node.scrollIntoView();
  for (const [target, observer] of watched) {
    observer.callback([{ target, isIntersecting: target === node }], observer);
  }
  await settled();
}

const endpoint = (r) => r.path.split("?")[0];
const report = [];
function budget(name, sent, maxRequests, maxBytes, required = []) {
  const bytes = sent.reduce((sum, r) => sum + r.bytes, 0);
  const list = sent.map((r) => `${r.method} ${r.path} ${r.status} ${r.bytes}`).join("; ");
  assert.ok(sent.every((r) => r.status === 200 || r.status === 304), `${name}: unanswered request: ${list}`);
  assert.ok(sent.length <= maxRequests, `${name}: at most ${maxRequests} requests, not ${sent.length}: ${list}`);
  if (maxBytes !== null) assert.ok(bytes <= maxBytes, `${name}: at most ${maxBytes} bytes, not ${bytes}: ${list}`);
  const reads = sent.filter((r) => r.method === "GET").map(endpoint);
  assert.deepEqual(reads, [...new Set(reads)], `${name}: one read per endpoint, regardless of query: ${list}`);
  for (const path of required) {
    assert.ok(sent.some((r) => r.method === "GET" && r.path === path && r.status === 200 && r.bytes > 0),
      `${name}: expected GET ${path}: ${list}`);
  }
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], `${name}: the page shows no error`);
  assert.deepEqual(pageErrors.map(String), []);
  report.push(`${name}: ${sent.length} requests, ${bytes} bytes`);
}

async function settingsBudget() {
  const visit = requests.length;
  async function open(hash, section, paths) {
    const from = requests.length;
    const started = performance.now();
    navigate(hash);
    await settled();
    const sent = requests.slice(from);
    const page = $("#settings");
    assert.ok(!page.hidden, `${hash} shows Settings`);
    assert.deepEqual(page.querySelectorAll(".settings-section:not([hidden])").map((n) => n.id),
      [`settings-${section}`], hash);
    budget(hash, sent, hash === "#settings" ? 8 : paths.length, null, paths);
    assert.deepEqual(sent.map(endpoint).sort(), paths.slice().sort(), `${hash}: only what the section draws`);
    // The page's clock is virtual. Time the real requests, not idle()'s extra quiet polls.
    const ms = Math.ceil(Math.max(...sent.map((r) => r.answeredAt)) - started);
    report.push(`${hash} quiet in ${ms} ms`);
    assert.ok(ms <= SETTINGS_MS, `${hash} quiet in ${ms} ms, over ${SETTINGS_MS} ms at scale ${scale}`);
  }

  await open("#settings", "agent", ["/api/plans/settings", "/api/profile/name", "/api/reviews"]);
  await open("#settings/github", "github", ["/api/plans/merge-freeze", "/api/lessons/pulls",
    "/api/deps/pulls", "/api/repo-accounts", "/api/inbox/repos"]);
  await open("#settings/workers", "workers", ["/api/factory/agents", "/api/factory/catalog", "/api/skills"]);
  const reads = requests.slice(visit).map(endpoint);
  assert.deepEqual(reads, [...new Set(reads)], "one read per endpoint across the entire Settings visit");
  navigate("");
  // No card to open here. Advancing another interval would put the five-second Get started
  // retry in the last detail read.
  await idle();
}

async function firstCardReads(first) {
  const { LEAD_SESSION } = await import("../e2e/perf/fixture.mjs");
  const session = `/api/develop/sessions/${LEAD_SESSION}`;
  assert.ok(!first.some((r) => /^\/api\/(runs\b|standin\b|develop\/sessions\/|tasks\/)/.test(r.path)),
    "runs, stand-in, Lead conversation and task details wait until shown");

  // Needs you's read of what waits on the owner is in the first view; the Inbox's own page
  // reads its lists only as it opens (#3523).
  budget("Needs you", first.filter((r) => r.path.startsWith("/api/inbox")), 1, 20_000, ["/api/inbox/runs"]);
  let from = requests.length;
  navigate("#inbox");
  await settled();
  budget("Inbox", requests.slice(from), 4, 40_000, ["/api/inbox?limit=50"]);
  assert.equal(vm.runInContext("inboxState.info.requests.length", context), 50);
  assert.ok($("#inbox-list .inbox-request"));
  navigate("");
  // The panes' reads start as the page closes. Advancing another interval would put the
  // five-second Get started retry in the last detail read.
  await idle();

  from = requests.length;
  await scrollToCard($("#tasks-h").closest("section"));
  budget("Tasks", [...first.filter((r) => endpoint(r) === "/api/state"), ...requests.slice(from)],
    1, 265_000, ["/api/state"]);
  assert.ok($("#task-list [data-key]"), "scrolling to Tasks draws its cards");
  // Just after midnight all done tasks may be in the group that starts collapsed (#3184).
  from = requests.length;
  const earlier = $('#task-list [data-group-toggle="ended-earlier"]');
  if (!$("#task-list .task.done .task-details") && earlier?.getAttribute("aria-expanded") === "false") {
    earlier.click();
  }
  // A standalone task may also be past the first page of its group.
  const done = vm.runInContext("state.tasks", context).findLast((t) => t.plan == null && t.status === "done");
  const card = context.taskGroupsReveal(`task:${done.id}`);
  await idle();
  assert.deepEqual(requests.slice(from).map(endpoint), [], "revealing a done task reads nothing more");
  assert.ok(card?.matches(".task.done") && card.querySelector(".task-details"), "a done task's card shows its details");

  from = requests.length;
  await scrollToCard($("#runs-h").closest("section"));
  // The audit log below the runs also loads at this intersection.
  budget("Runs", requests.slice(from), 2, 30_000, ["/api/runs?limit=20"]);
  assert.equal($("#runs-list").dataset.total, String(200 * scale));
  assert.equal($("#runs-list").children.length, 20);

  from = requests.length;
  $('[data-mode="develop"]').click();
  await scrollToCard($("#develop-view"));
  budget("Lead", [...first.filter((r) => endpoint(r) === "/api/develop/sessions"), ...requests.slice(from)],
    3, 30_000, ["/api/develop/sessions", "/api/develop/settings", `${session}?limit=20`]);
  const lead = vm.runInContext("developState.open", context);
  assert.equal(lead.id, LEAD_SESSION);
  assert.equal(lead.total, 200 * scale);
  assert.equal(lead.messages.length, 20);
  assert.equal(lead.messages.at(-1).at, lead.total - 1);
  assert.ok(lead.messages.every((m) => !m.images && !m.attachments && !m.tools));

  // The address loads the stand-in's configuration. Its lists and digest wait for the card.
  from = requests.length;
  navigate("#settings/standin");
  await settled();
  const settings = requests.slice(from).filter((r) => r.path.startsWith("/api/standin"));
  assert.deepEqual(settings.map((r) => r.path), ["/api/standin"]);
  from = requests.length;
  await scrollToCard($("#standin-h").closest(".card"));
  budget("Stand-in", [...settings, ...requests.slice(from)], 4, 40_000, [
    "/api/standin/queue?limit=20", "/api/standin/log?limit=20", "/api/standin/digest?summary=1",
  ]);
  const standin = vm.runInContext("standinState", context);
  assert.equal(standin.queueTotal, 20 * scale);
  assert.equal(standin.queue.length, 20);
  assert.ok(standin.queue.every((q) => typeof q.preview === "string" && !("question" in q)));
  assert.equal(standin.digest.summary, true);
  assert.equal(standin.digestDetail, null);
}

async function openDetail(button, path) {
  const from = requests.length;
  assert.ok(!requests.some((r) => endpoint(r) === path), `${path} wasn't read before opening`);
  button.click();
  await settled();
  assert.deepEqual(requests.slice(from).map((r) => `${r.method} ${r.path} ${r.status}`), [`GET ${path} 200`]);
  assert.deepEqual(pageErrors.map(String), []);
}

async function detailsOnOpen() {
  const standin = vm.runInContext("standinState", context);
  $("#standin-view-waiting").click();
  const row = $("#standin-messages .standin-row-open");
  const id = row.dataset.id;
  assert.ok(standin.queue.some((q) => q.id === id && !q.question));
  await openDetail(row, `/api/standin/queue/${id}`);
  const question = standin.details.get(id)?.entry?.question;
  assert.ok(question && $("#standin-reader").textContent.includes(question), "the reader shows the full question");

  navigate("");
  await settled();
  const lead = vm.runInContext("developState.open", context);
  const message = lead.messages.find((m) => m.role === "lead" && m.cut);
  assert.ok(message, "a Lead answer longer than its preview");
  const selector = `#develop-message-${message.at}`;
  const shown = () => $(selector).closest(".msg-body").querySelector(".bubble").textContent;
  const preview = shown();
  await openDetail($(selector), `/api/develop/sessions/${lead.id}/messages/${message.at}`);
  assert.equal($(selector).getAttribute("aria-expanded"), "true");
  assert.ok(shown().length > preview.length, "the Lead answer expands beyond its preview");

  // A finished plan's steps or the group for older tasks may be folded.
  const task = $("#task-list .task.done");
  context.taskGroupsReveal(`task:${task.dataset.task}`);
  await openDetail(task.querySelector(".task-details summary"), `/api/tasks/${task.dataset.task}`);
  assert.ok(task.querySelector(".task-details .result")?.textContent, "the task shows its output");
}

(async () => {
  const started = Date.now();
  await load();
  const seq = await vm.runInContext("stateRead", context);
  assert.ok(Number.isFinite(seq), `the page read the state's seq: ${seq}`);
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq }, "opened");
  await settled();
  const ms = Date.now() - started;
  const sent = requests.map(({ method, path, status, bytes }) => ({ method, path, status, bytes }));
  budget("First view", sent, MAX_REQUESTS, MAX_BYTES);
  assert.equal($("#settings .settings-section"), null, "no Settings sections on the first view");
  const tasks = vm.runInContext("state.tasks", context);
  assert.equal(tasks.length, scale === "1" ? 56 : 500);
  assert.ok(tasks.every((t) => t.finished_ms && t.has_output && !("output" in t) && !("prompt" in t)),
    "every finished task with output arrived as a summary");
  await settingsBudget();
  await firstCardReads(sent);
  await detailsOnOpen();
  console.log(`ok: at scale ${scale}, first view in ${ms} ms; ${report.join("; ")}`);
  console.log(JSON.stringify(sent));
  finished = true;
  process.exit(0);
})().catch((err) => {
  console.error(JSON.stringify(requests.map(({ method, path, status, bytes }) => ({ method, path, status, bytes }))));
  console.error(`At scale ${scale}: ${report.join("; ")}`);
  console.error(err);
  process.exit(1);
});
