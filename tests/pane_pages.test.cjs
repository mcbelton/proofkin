// Cases for the Tasks pane's sections the server searches and pages (ui/pane-pages.js, #2499),
// run by tests/ui.rs: what the find and the toolbar ask of GET /api/runs and GET /api/audit,
// then Evidence runs and the Audit log as the page draws them, with app.js's own el and cards,
// on the small fake page of tests/fake-page.cjs, against a fake server whose answers the test
// gives one by one: the first page, Load older (its button, focus, status and errors), a live
// update that keeps what was loaded, the toolbar and the find as the request's parameters, and
// an answer that comes after a newer request was sent.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, HTMLElement: Element, URLSearchParams, console });
for (const file of ["pane-filter.js", "pane-find.js", "pane-pages.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
// The cards' times: stamp's words need the page's clock, which isn't what these cases test.
sandbox.stamp = (ms) => `at ${ms}`;
const P = vm.runInContext(`({ paneFindParse, paneFind, panePagesRunsAsk, panePagesAuditAsk, panePagesUrl,
  panePagesLimit, panePagesOlderStatus, panePages, panePagesSection, panePagesFindChanged, PANE_PAGES_SPECS,
  PANE_PAGES_FIND_MS })`, sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));

const NOW = Date.UTC(2025, 5, 2, 12, 0);
const HOUR = 3600e3;
const RUNS = P.PANE_PAGES_SPECS.runs;
const AUDIT = P.PANE_PAGES_SPECS.audit;

/** Storage as the browser's localStorage. */
function fakeStorage() {
  const map = new Map();
  return {
    map,
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

/** A window whose address, history and timers the test plays; `delays` has each timer's ms. */
function fakeWindow() {
  const listeners = {};
  const timers = new Map();
  let next = 1;
  const win = {
    location: { hash: "", pathname: "/", search: "" },
    delays: [],
    history: {
      replaceState(_, __, url) {
        win.location.hash = url.startsWith("#") ? url : "";
      },
    },
    addEventListener: (type, fn) => (listeners[type] ??= []).push(fn),
    setTimeout(fn, ms) {
      win.delays.push(ms);
      timers.set(next, fn);
      return next++;
    },
    clearTimeout: (id) => timers.delete(id),
    /** Runs the timers waiting now: how many. */
    flush() {
      const due = [...timers.values()];
      timers.clear();
      for (const fn of due) fn();
      return due.length;
    },
  };
  return win;
}

/** A server that answers each request when the test says: `calls` in the order sent. */
function fakeServer() {
  const calls = [];
  return {
    calls,
    fetch: (url) => new Promise((resolve, reject) => calls.push({ url, resolve, reject })),
    urls: () => calls.map((c) => c.url),
    last: () => calls.at(-1),
  };
}

/** Lets the page's awaits run. */
const settle = () => new Promise((resolve) => setImmediate(resolve));

const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const $ = (s) => document.querySelector(s);
const ids = (sel) => $(sel).children.map((li) => li.getAttribute("id"));

/** The Tasks pane as index.html has it. */
function pane() {
  body.replaceChildren();
  mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
}

/** Evidence runs r1 (the oldest) to r`n`, newest first, as GET /api/runs answers them. */
function runs(from, to) {
  const list = [];
  for (let i = from; i >= to; i -= 1) {
    list.push({
      id: `r${i}`, title: `Run ${i}`, plan: 12, started_unix: i * 60, proven: 1, claims: 2,
      steps_done: 2, steps: 2, passed: false, pull_request_checks_passed: false,
    });
  }
  return list;
}

/** Audit log entries, newest first, as GET /api/audit answers them. */
function entries(from, to) {
  const list = [];
  for (let i = from; i >= to; i -= 1) list.push({ ts_ms: i * 1000, limits_by: "you", limits_text: `Limits ${i}` });
  return list;
}

// ---------- what each section asks of the server ----------
function askCases() {
  const parse = (q) => P.paneFindParse(q, NOW);
  const runsAsk = (q, on = {}) => plain(P.panePagesRunsAsk(parse(q), on));
  const auditAsk = (q, on = {}) => plain(P.panePagesAuditAsk(parse(q), on));

  assert.deepEqual(runsAsk(""), { params: {}, none: null });
  assert.deepEqual(runsAsk("is:failed plan:12 flaky #7 since:1h"), {
    params: { plan: "12", verdict: "fail", q: "flaky 7", since: String(NOW - HOUR) }, none: null,
  });
  // The find's is: and the toolbar's verdicts both hold: what both ask.
  assert.deepEqual(runsAsk("is:done").params, { verdict: "pass,pr" });
  assert.deepEqual(runsAsk("is:done", { verdict: ["pr", "fail"] }).params, { verdict: "pr" });
  assert.deepEqual(runsAsk("", { verdict: ["fail", "none"] }).params, { verdict: "fail,none" });
  assert.match(runsAsk("is:done", { verdict: ["fail"] }).none, /both what the find's is: and the filters ask/);
  // What an evidence run can't have matches none of them, and nothing is asked.
  assert.equal(runsAsk("peer:carol").none, "An evidence run has no peer:, so none matches the find.");
  assert.equal(runsAsk("repo:x model:y").none, "An evidence run has no repo: or model:, so none matches the find.");
  assert.match(runsAsk("plan:1 plan:2").none, /one plan: at a time/);
  assert.match(runsAsk("is:running").none, /only is:done, is:passed, is:failed or is:skipped/);

  // The audit log: the toolbar's chips as its parameters, the find's qualifiers as words of an
  // entry, one value of each.
  assert.deepEqual(auditAsk("peer:carol pr:42 merged since:1h", { by: ["you"], kind: ["merge", "pause"] }), {
    params: { by: "you", kind: "merge,pause", q: "merged carol 42", since: String(NOW - HOUR) }, none: null,
  });
  assert.deepEqual(auditAsk("", { by: [] }), { params: {}, none: null });
  assert.equal(auditAsk("is:failed").none, "The audit log has no is:, so nothing in it matches the find.");
  assert.equal(auditAsk("peer:a peer:b").none, "The audit log is found by one peer: at a time.");

  assert.equal(P.panePagesUrl("/api/runs", { verdict: "fail", q: "a b" }, 20), "/api/runs?verdict=fail&q=a+b&limit=20");
  assert.equal(P.panePagesUrl("/api/runs", {}, 20, "r26"), "/api/runs?limit=20&cursor=r26");
  assert.equal(P.panePagesUrl("/api/audit", {}, 50, 0), "/api/audit?limit=50&before=0");
  // A live update asks for what the list holds, a page at least, and at most what the server gives.
  assert.equal(P.panePagesLimit(0, 20, 200), 20);
  assert.equal(P.panePagesLimit(45, 20, 200), 45);
  assert.equal(P.panePagesLimit(500, 20, 200), 200);

  assert.equal(P.panePagesOlderStatus(RUNS, 20, 40, 45, true), "20 older evidence runs loaded: 40 of 45 shown.");
  assert.equal(P.panePagesOlderStatus(RUNS, 5, 45, 45, false),
    "5 older evidence runs loaded: all 45 shown, back to the first.");
  assert.equal(P.panePagesOlderStatus(AUDIT, 1, 51, null, true), "1 older entry loaded: 51 shown.");
}

// ---------- Evidence runs ----------
async function runsCases() {
  pane();
  const win = fakeWindow();
  const storage = fakeStorage();
  const server = fakeServer();
  let query = "";
  const section = P.panePages(RUNS, {
    document, win, storage, profile: "work", fetch: server.fetch, query: () => query, now: () => NOW,
  });
  const list = $("#runs-list");
  const older = $("#runs-older");

  // Its toolbar is in its place, shown; nothing is asked until it loads.
  assert.equal($("#runs-filter-host").hidden, false);
  assert.ok($("#runs-filter-host #runs-filter"));
  assert.equal(server.calls.length, 0);

  // The first page: the newest 20, of how many match.
  let loading = section.reload();
  assert.deepEqual(server.urls(), ["/api/runs?limit=20"]);
  assert.equal(list.getAttribute("aria-busy"), "true");
  server.last().resolve({ runs: runs(45, 26), total: 45, next: "r26" });
  await loading;
  assert.equal(list.getAttribute("aria-busy"), null);
  assert.equal(list.children.length, 20);
  assert.equal(list.children[0].getAttribute("id"), "run-r45");
  assert.equal($("#runs-count").textContent, "20 of 45");
  assert.equal($("#runs-filter-count").textContent, "20 of 45");
  assert.equal(list.getAttribute("data-total"), "45");
  assert.equal($("#runs-more").hidden, false);
  assert.equal(older.textContent, "Show more");

  // Load older: its button is busy and says so while the page loads; a second press asks nothing.
  older.focus();
  let clicked = fire(older, "click");
  assert.deepEqual(server.urls().slice(1), ["/api/runs?limit=20&cursor=r26"]);
  assert.equal(older.getAttribute("aria-disabled"), "true", "busy, it keeps its focus (#2670)");
  assert.equal(older.disabled, false);
  assert.equal(document.activeElement, older);
  assert.equal(older.textContent, "Loading…");
  await section.older();
  assert.equal(server.calls.length, 2);
  // It fails: why, inline under the button, which can try again; what the list holds stays.
  server.last().reject(new Error("The agent didn't answer in time."));
  await clicked;
  assert.equal($("#runs-older-error").textContent, "The agent didn't answer in time.");
  assert.equal($("#runs-older-error").getAttribute("role"), "alert");
  assert.equal(older.hasAttribute("aria-disabled"), false);
  assert.equal(older.textContent, "Show more");
  assert.equal(list.children.length, 20);
  assert.equal(document.activeElement, older);

  // It loads: the older page follows the newest, the count and the status say how many, and
  // the focus stays on the button while older ones remain.
  clicked = fire(older, "click");
  assert.equal(server.last().url, "/api/runs?limit=20&cursor=r26");
  assert.equal($("#runs-older-error").textContent, "");
  server.last().resolve({ runs: runs(25, 6), total: 45, next: "r6" });
  await clicked;
  assert.equal(list.children.length, 40);
  assert.deepEqual([ids("#runs-list")[19], ids("#runs-list")[20]], ["run-r26", "run-r25"]);
  assert.equal($("#runs-count").textContent, "40 of 45");
  assert.equal($("#runs-older-status").textContent, "20 older evidence runs loaded: 40 of 45 shown.");
  assert.equal($("#runs-older-status").getAttribute("role"), "status");
  assert.equal(document.activeElement, older);

  // A live update asks for as many as the list holds, so it keeps what Load older loaded.
  loading = section.reload();
  assert.equal(server.last().url, "/api/runs?limit=40");
  server.last().resolve({ runs: runs(46, 7), total: 46, next: "r7" });
  await loading;
  assert.equal(list.children.length, 40);
  assert.equal($("#runs-count").textContent, "40 of 46");

  // The last page: the button goes, and the first run it loaded takes the focus.
  older.focus();
  clicked = fire(older, "click");
  assert.equal(server.last().url, "/api/runs?limit=20&cursor=r7");
  server.last().resolve({ runs: runs(6, 1), total: 46, next: null });
  await clicked;
  assert.equal(list.children.length, 46);
  assert.equal($("#runs-count").textContent, "46");
  assert.equal($("#runs-more").hidden, true);
  assert.equal($("#runs-older-status").textContent, "6 older evidence runs loaded: all 46 shown, back to the first.");
  assert.equal(document.activeElement, $("#run-r6"));
  assert.equal($("#run-r6").getAttribute("tabindex"), "-1");

  // A chip of its toolbar asks the server for the first page of what it filters, kept in storage.
  await fire($('#runs-filter [data-chip="fail"]'), "click");
  assert.equal(server.last().url, "/api/runs?verdict=fail&limit=20");
  assert.equal(storage.map.get("proofkin-pane-filter:work:runs"), JSON.stringify({ on: { verdict: ["fail"] }, sort: "" }));
  const stale = server.last();
  // The find changes before it answers: the older answer, coming last, is dropped.
  query = "flaky plan:12";
  loading = section.reload({ fresh: true });
  assert.equal(server.last().url, "/api/runs?plan=12&verdict=fail&q=flaky&limit=20");
  server.last().resolve({ runs: runs(9, 9), total: 1, next: null });
  await loading;
  stale.resolve({ runs: runs(45, 26), total: 45, next: "r26" });
  await settle();
  assert.deepEqual(ids("#runs-list"), ["run-r9"]);
  assert.equal($("#runs-count").textContent, "1");
  assert.equal($("#runs-more").hidden, true);

  // What a run can't have asks nothing, and says why.
  const sent = server.calls.length;
  query = "peer:carol";
  await section.reload({ fresh: true });
  assert.equal(server.calls.length, sent);
  assert.equal(list.children.length, 1);
  assert.equal(list.children[0].getAttribute("class"), "empty");
  assert.equal(list.children[0].textContent, "An evidence run has no peer:, so none matches the find.");
  assert.equal($("#runs-count").textContent, "0");

  // Nothing matches what the filters ask: said so, not "No runs yet".
  query = "";
  loading = section.reload({ fresh: true });
  server.last().resolve({ runs: [], total: 0, next: null });
  await loading;
  assert.equal(list.children[0].textContent, "No evidence run matches the find and filters.");

  // A failed update says why above the list, keeps it, and clears once one succeeds.
  loading = section.reload();
  server.last().reject(new Error("The agent is busy."));
  await loading;
  assert.equal($("#runs-error").textContent, "The agent is busy.");
  assert.equal($("#runs-error").getAttribute("role"), "alert");
  assert.equal(list.children[0].textContent, "No evidence run matches the find and filters.");
  loading = section.reload();
  server.last().resolve({ runs: runs(9, 9), total: 1, next: null });
  await loading;
  assert.equal($("#runs-error").textContent, "");
  assert.deepEqual(ids("#runs-list"), ["run-r9"]);

  // Load older pressed while a live update is on its way, which answers first: the older page,
  // asked past the list's old end, would leave a gap after the new one, so it is dropped.
  loading = section.reload({ fresh: true });
  server.last().resolve({ runs: runs(45, 26), total: 45, next: "r26" });
  await loading;
  loading = section.reload();
  older.focus();
  clicked = fire(older, "click");
  assert.equal(server.last().url, "/api/runs?verdict=fail&limit=20&cursor=r26");
  const olderPage = server.last();
  server.calls.at(-2).resolve({ runs: runs(46, 27), total: 46, next: "r27" });
  await loading;
  olderPage.resolve({ runs: runs(25, 6), total: 46, next: "r6" });
  await clicked;
  assert.equal(list.children.length, 20);
  assert.deepEqual([ids("#runs-list")[0], ids("#runs-list").at(-1)], ["run-r46", "run-r27"]);
  assert.equal($("#runs-count").textContent, "20 of 46");
  assert.equal(document.activeElement, older);
  // The button then asks past the new end.
  clicked = fire(older, "click");
  assert.equal(server.last().url, "/api/runs?verdict=fail&limit=20&cursor=r27");
  server.last().resolve({ runs: runs(26, 7), total: 46, next: "r7" });
  await clicked;
  assert.equal(list.children.length, 40);
  assert.deepEqual([ids("#runs-list")[19], ids("#runs-list")[20]], ["run-r27", "run-r26"]);
}

// ---------- the Audit log ----------
async function auditCases() {
  pane();
  const server = fakeServer();
  let query = "";
  const section = P.panePages(AUDIT, {
    document, win: fakeWindow(), storage: fakeStorage(), profile: "work", fetch: server.fetch,
    query: () => query, now: () => NOW,
  });
  const panel = $("#audit-panel");
  const list = $("#audit-list");
  assert.equal(panel.hidden, true);

  // The log can't be read while its section is hidden: the error goes to whoever asked.
  let loading = section.reload();
  assert.equal(server.last().url, "/api/audit?limit=50");
  server.last().reject(new Error("No audit log."));
  await assert.rejects(loading, /No audit log/);

  // The log is off: its section stays hidden.
  loading = section.reload();
  server.last().resolve({ enabled: false, entries: [], next: null });
  await loading;
  assert.equal(panel.hidden, true);

  // The newest 50; the server doesn't say how many match, so the count is what it holds.
  loading = section.reload();
  server.last().resolve({ enabled: true, entries: entries(60, 11), next: 4096 });
  await loading;
  assert.equal(panel.hidden, false);
  assert.equal(list.children.length, 50);
  assert.equal(list.children[0].textContent, "Limits 60at 60000");
  assert.equal($("#audit-count").textContent, "50");
  assert.equal(list.getAttribute("data-total"), null);
  assert.equal($("#audit-more").hidden, false);

  // Its toolbar's chips and the find's qualifiers ask the server.
  await fire($('#audit-filter [data-chip="you"]'), "click");
  assert.equal(server.last().url, "/api/audit?by=you&limit=50");
  await fire($('#audit-filter [data-chip="merge"]'), "click");
  assert.equal(server.last().url, "/api/audit?by=you&kind=merge&limit=50");
  query = "peer:carol";
  loading = section.reload({ fresh: true });
  assert.equal(server.last().url, "/api/audit?by=you&kind=merge&q=carol&limit=50");
  server.last().resolve({ enabled: true, entries: entries(60, 11), next: 4096 });
  await loading;

  // Load older pages back by the server's offset, a page of 50 at a time.
  const clicked = fire($("#audit-older"), "click");
  assert.equal(server.last().url, "/api/audit?by=you&kind=merge&q=carol&limit=50&before=4096");
  server.last().resolve({ enabled: true, entries: entries(10, 10), next: null });
  await clicked;
  assert.equal(list.children.length, 51);
  assert.equal($("#audit-count").textContent, "51");
  assert.equal($("#audit-more").hidden, true);
  assert.equal($("#audit-older-status").textContent, "1 older entry loaded: all 51 shown, back to the first.");

  // Shown, a failed update says why above the list and keeps it.
  loading = section.reload();
  assert.equal(server.last().url, "/api/audit?by=you&kind=merge&q=carol&limit=51");
  server.last().reject(new Error("The agent is busy."));
  await loading;
  assert.equal($("#audit-error").textContent, "The agent is busy.");
  assert.equal(list.children.length, 51);

  // A plan's pauses, those an Idea made among them, have chips apart from the agent's own.
  query = "";
  const chip = (value) => $(`#audit-filter [data-chip="${value}"]`);
  assert.match(chip("pause").textContent, /Agent pauses/);
  for (const value of ["you", "merge", "plan_pause", "idea"]) await fire(chip(value), "click");
  assert.equal(server.last().url, "/api/audit?from=idea&kind=plan_pause&limit=50");
}

// ---------- the find and the page ----------
async function findCases() {
  pane();
  const win = fakeWindow();
  const storage = fakeStorage();
  const server = fakeServer();
  let query = "";
  const section = P.panePages(RUNS, {
    document, win, storage, profile: "work", fetch: server.fetch, query: () => query, now: () => NOW,
  });
  const loading = section.reload();
  server.last().resolve({ runs: runs(45, 26), total: 45, next: "r26" });
  await loading;

  // The find hides none of a server section's cards: the server found them. Its link says how
  // many the list holds of how many match.
  let changed = 0;
  const find = P.paneFind({ win, storage, profile: "work", now: () => NOW, onChange: () => (changed += 1) });
  assert.ok(find);
  const input = $("#pane-find-input");
  input.value = "flaky";
  await fire(input, "input");
  assert.equal(changed, 1);
  assert.equal($("#runs-list").querySelectorAll(".pane-find-miss").length, 0);
  assert.equal($('#pane-find-sections [data-section="runs"]').textContent, "Evidence runs 20 of 45");
  assert.doesNotMatch($("#runs-h").closest("section").getAttribute("class"), /pane-find-folded/);

  // On the page: each section made once, as it first loads; the find's change asks them all
  // again once the typing settles.
  pane();
  const pageWin = fakeWindow();
  pageWin.localStorage = fakeStorage();
  Object.assign(sandbox, {
    window: pageWin, api: server.fetch, state: { runs: [{ id: "active" }] }, renderTasks() {},
    setTimeout: (fn, ms) => pageWin.setTimeout(fn, ms), clearTimeout: (id) => pageWin.clearTimeout(id),
  });
  const onPage = P.panePagesSection("runs");
  assert.ok(onPage);
  assert.equal(P.panePagesSection("runs"), onPage);
  const start = server.calls.length;
  const first = sandbox.loadRuns();
  assert.deepEqual(server.urls().slice(start), ["/api/runs?limit=20"]);
  server.last().resolve({ runs: runs(1, 1), total: 1, next: null });
  await first;
  assert.deepEqual(server.urls().slice(start), ["/api/runs?limit=20"], "no whole-list read before or after the page");
  assert.deepEqual(plain(sandbox.state.runs.map((r) => r.id)), ["r1", "active"]);
  let paused = false;
  const refresh = sandbox.loadRuns({ hold: () => paused });
  paused = true;
  server.last().resolve({ runs: runs(2, 1), total: 2, next: null });
  await refresh;
  assert.deepEqual(ids("#runs-list"), ["run-r1"], "a page arriving after Pause is not drawn");
  assert.deepEqual(plain(sandbox.state.runs.map((r) => r.id)), ["r1", "active"]);
  pageWin.flush();
  const sent = server.calls.length;
  P.panePagesFindChanged();
  P.panePagesFindChanged();
  assert.equal(server.calls.length, sent, "nothing is asked while the find is typed");
  assert.equal(pageWin.flush(), 1);
  assert.equal(pageWin.delays.at(-1), P.PANE_PAGES_FIND_MS);
  assert.deepEqual(server.urls().slice(sent), ["/api/runs?limit=20"]);
  server.last().resolve({ runs: runs(3, 1), total: 3, next: null, schedule_names: ["smoke", "night"] });
  await settle();
  assert.equal($("#runs-count").textContent, "3");

  // A schedule's name is offered even if none of its runs are on the page.
  assert.doesNotMatch($("#runs-list").textContent, /Scheduled:/);
  await fire($('#runs-filter [data-chip="night"]'), "click");
  assert.equal(server.last().url, "/api/runs?schedule=night&limit=20");
  sandbox.showScheduleRuns("smoke");
  assert.equal(document.activeElement, $("#runs-h"));
  assert.equal(server.last().url, "/api/runs?schedule=smoke&limit=20");
  assert.equal(pageWin.location.hash, "#tasks?runs-schedule=smoke");
  const saved = { ...runs(3, 3)[0], schedule: "smoke" };
  server.last().resolve({ runs: [saved], total: 2, next: "r3", schedule_names: ["night", "smoke"] });
  await settle();
  assert.match($("#runs-list").textContent, /Scheduled: smoke · Plan 12/);
  assert.equal($('#runs-filter [data-chip="smoke"]').getAttribute("aria-pressed"), "true");
  const older = onPage.older();
  assert.equal(server.last().url, "/api/runs?schedule=smoke&limit=20&cursor=r3");
  server.last().resolve({ runs: [{ ...saved, id: "r1" }], total: 2, next: null });
  await older;
  assert.deepEqual(ids("#runs-list"), ["run-r3", "run-r1"]);
  await fire($('#runs-filter [data-chip="*"]'), "click");
  assert.equal(server.last().url, "/api/runs?schedule=*&limit=20");
  await fire($('#runs-filter [data-chip="night"]'), "click");
  assert.equal(server.last().url, "/api/runs?schedule=night&limit=20");
  assert.equal($('#runs-filter [data-chip="*"]').getAttribute("aria-pressed"), "false");

  // The page loads the script after the toolbar and the find it uses.
  const at = (name) => index.indexOf(`<script src="/${name}?v={{version}}" defer></script>`);
  assert.ok(at("pane-filter.js") > 0 && at("pane-filter.js") < at("pane-pages.js"));
  assert.ok(at("pane-find.js") > 0 && at("pane-find.js") < at("pane-pages.js"));
}

(async () => {
  askCases();
  await runsCases();
  await auditCases();
  await findCases();
  console.log("ok: Evidence runs and the Audit log search on the server and load older pages");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
