// Cases for the Tasks pane's find bar (ui/pane-find.js, #2497), run by tests/ui.rs: its pure
// helpers (the query and its qualifiers, the matching, the records the sections give their
// cards, the address and the storage), then the bar on the pane as ui/index.html has it, on the
// small fake page of tests/fake-page.cjs, in a window whose address, history, storage and timers
// the test plays.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, HTMLElement: Element, URLSearchParams, console });
for (const file of ["plan-family.js", "pane-filter.js", "pane-find.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const F = vm.runInContext(`({ paneFindParse, paneFindActive, paneFindMatch, paneFindRepoOf, paneFindTaskRecord,
  paneFindPlanRecord, paneFindRunRecord, paneFindInboxRecord, paneFindTag, paneFindFromHash, paneFindHash, paneFindKey,
  paneFindLoad, paneFindSave, paneFindStatus, paneFind, planFamilies, PANE_FIND_SAY_MS })`, sandbox);
// Objects made in the page's context compare by their JSON here.
const plain = (value) => JSON.parse(JSON.stringify(value));

// Noon, 31 January 2025, by the machine's own clock (since: days are local).
const NOW = new Date(2025, 0, 31, 12, 0).getTime();
const HOUR = 3600e3;
const DAY = 24 * HOUR;

// ---------- the query ----------
function parseCases() {
  const q = F.paneFindParse('Build 42 #7 is:failed IS:running peer:"build box" Repo:Acme/App plan:#12 pr:5 issue:9 model:GPT priority:HIGH since:2d', NOW);
  assert.deepEqual(plain(q), {
    words: ["build"],
    numbers: [42, 7],
    quals: { is: ["failed", "running"], peer: ["build box"], repo: ["acme/app"], plan: [12], pr: [5], issue: [9], model: ["gpt"], priority: ["high"] },
    since: NOW - 2 * DAY,
    errors: [],
    empty: false,
  });
  assert.equal(F.paneFindActive(q), true);

  // since: a day from its local midnight, a day and time, a time ago, today, yesterday; of
  // several, the earliest (one kind's values match any of them).
  const since = (v) => F.paneFindParse(`since:${v}`, NOW).since;
  assert.equal(since("2025-01-30"), new Date(2025, 0, 30).getTime());
  assert.equal(since("2025-01-30T09:30"), new Date(2025, 0, 30, 9, 30).getTime());
  assert.equal(since("30m"), NOW - 30 * 60e3);
  assert.equal(since("3h"), NOW - 3 * HOUR);
  assert.equal(since("1w"), NOW - 7 * DAY);
  assert.equal(since("today"), new Date(2025, 0, 31).getTime());
  assert.equal(since("Yesterday"), new Date(2025, 0, 30).getTime());
  assert.equal(F.paneFindParse("since:2025-01-01 since:3h", NOW).since, new Date(2025, 0, 1).getTime());

  // A wrong value is an error, in words, and asks nothing; the rest of the query still does.
  const bad = F.paneFindParse("deploy pr:abc priority:soon since:2025-02-31 since:later issue:#x", NOW);
  assert.deepEqual(plain(bad.errors), [
    "pr: needs a number, such as pr:42, not “abc”.",
    "priority: is urgent, high, normal or low, not “soon”.",
    "since: needs a day (2025-01-31), a time ago (30m, 3h, 2d, 1w), today or yesterday, not “2025-02-31”.",
    "since: needs a day (2025-01-31), a time ago (30m, 3h, 2d, 1w), today or yesterday, not “later”.",
    "issue: needs a number, such as issue:42, not “#x”.",
  ]);
  assert.deepEqual(plain(bad.words), ["deploy"]);
  assert.deepEqual(plain(bad.quals), {});
  assert.equal(bad.since, null);

  // An unknown qualifier is a word; an empty one is ignored while it is typed; quotes keep
  // spaces; nothing typed asks nothing.
  assert.deepEqual(plain(F.paneFindParse("http://x foo:bar", NOW).words), ["http://x", "foo:bar"]);
  const typing = F.paneFindParse("peer: ", NOW);
  assert.equal(typing.empty, true);
  assert.equal(F.paneFindActive(typing), false);
  assert.deepEqual(plain(F.paneFindParse('"Two Words" peer:"half', NOW)), {
    words: ["two words"], numbers: [], quals: { peer: ["half"] }, since: null, errors: [], empty: false,
  });
  assert.equal(F.paneFindActive(F.paneFindParse("   ", NOW)), false);
}

// ---------- the matching ----------
function matchCases() {
  const record = {
    text: ["Fix the README"], numbers: [31], is: ["failed"], peer: ["builder-one", "Carol's box"],
    repo: ["acme/app"], plan: [12], pr: [5], issue: [9, null], model: ["gpt-5"], priority: ["high"],
    at: [NOW - 5 * HOUR, null],
  };
  const match = (query, text = "card 31 · step build", r = record) => F.paneFindMatch(F.paneFindParse(query, NOW), text, r);
  assert.equal(match(""), true, "nothing asked: every card");
  assert.equal(match("readme"), true, "a word of the record's text");
  assert.equal(match("STEP build"), true, "every word, in any case, of the card's words");
  assert.equal(match("step deploy"), false, "every word must match");
  assert.equal(match("12"), true, "a number: its plan");
  assert.equal(match("#5 9"), true, "its pull request and issue");
  assert.equal(match("3"), false, "a number matches whole, not inside 31");
  assert.equal(match("31", "card"), true, "its own numbers");
  assert.equal(match("is:failed"), true);
  assert.equal(match("is:fail"), false, "is: names the state whole");
  assert.equal(match("is:running is:failed"), true, "one kind's values: any of them");
  assert.equal(match("is:failed peer:builder"), true, "peer: a part of a name");
  assert.equal(match('peer:"carol\'s box"'), true);
  assert.equal(match("is:failed peer:bob"), false, "different kinds: all of them");
  assert.equal(match("repo:ACME/"), true);
  assert.equal(match("plan:12 pr:5 issue:#9"), true);
  assert.equal(match("plan:1"), false, "plan: the number, whole");
  assert.equal(match("model:gpt"), true);
  assert.equal(match("priority:high"), true);
  assert.equal(match("priority:normal"), false);
  assert.equal(match("since:6h"), true);
  assert.equal(match("since:3h"), false);
  assert.equal(match("since:today"), true);
  assert.equal(match("since:3h", "card", null), false, "a card without a record matches no qualifier");
  assert.equal(match("readme", "Fix the README", null), true, "but its words still match");
  assert.equal(match("since:bogus readme"), true, "a wrong value asks nothing");

  assert.equal(F.paneFindRepoOf("https://github.com/acme/app/pull/5"), "acme/app");
  assert.equal(F.paneFindRepoOf("https://github.com/acme/app/issues/9"), "acme/app");
  assert.equal(F.paneFindRepoOf("https://dev.azure.com/org/proj/_git/svc/pullrequest/3"), "proj/svc");
  assert.equal(F.paneFindRepoOf("https://example.com/"), null);
  assert.equal(F.paneFindRepoOf(undefined), null);
}

// ---------- what the sections give their cards ----------
const STEP = (over) => ({
  id: 1, prompt: "build it", target: "builder-one", status: "done", started_ms: NOW - 2 * DAY, finished_ms: NOW - 2 * DAY + HOUR,
  plan: 40, step: "build", shape: { repo: "acme/app", model: "gpt-5" }, ...over,
});

function recordCases() {
  // A task on its own: shown as waiting while its peer waits, its pull request's repository.
  const task = F.paneFindTaskRecord({
    id: 7, prompt: "tidy", target: "review-bot-3", status: "running", progress: { waiting: "github" },
    started_ms: NOW - HOUR, model: "claude", pull: { number: 88, url: "https://github.com/acme/web/pull/88" },
  });
  assert.deepEqual(plain(task.is), ["running", "waiting", null, null]);
  assert.deepEqual(plain(task.repo).filter(Boolean), ["acme/web"]);
  assert.deepEqual(plain(task.pr), [88]);
  assert.deepEqual(plain(task.priority), [], "a task outside a plan has no priority");
  assert.equal(F.paneFindMatch(F.paneFindParse("is:waiting pr:88 repo:web model:claude since:2h", NOW), "", task), true);

  // A plan card: every run of its family, its state as its newest run has it.
  const tasks = [
    STEP({ id: 1, status: "done", issue: { number: 101, url: "https://github.com/acme/app/issues/101" } }),
    STEP({ id: 2, step: "test", target: "builder-two", status: "failed", run: "run-40" }),
    STEP({ id: 3, plan: 41, step: "test", target: "builder-two", status: "running", resumes: "run-40", started_ms: NOW - HOUR,
      plan_run: { priority: "urgent" }, paused: { plan: { by: "me", at_ms: NOW } } }),
  ];
  const plans = F.planFamilies(tasks, []);
  assert.equal(plans.get(41).root, 40);
  const card = F.paneFindPlanRecord(plans, 40);
  assert.deepEqual(plain(card.is), ["running", "paused"], "the newest run's state, not a resumed step's");
  assert.deepEqual(plain(card.plan), [40, 40, 41]);
  const asks = (query) => F.paneFindMatch(F.paneFindParse(query, NOW), "", card);
  assert.equal(asks("is:running peer:builder-two plan:41 issue:101 priority:urgent repo:acme/app since:2h"), true);
  assert.equal(asks("is:failed"), false, "a step resumed later doesn't make the plan failed");
  assert.equal(asks("priority:normal"), true, "an earlier run's priority (none set: normal) is the family's too");
  const done = F.paneFindPlanRecord(F.planFamilies([STEP({ status: "skipped" }), STEP({ id: 2, status: "done" })], []), 40);
  assert.deepEqual(plain(done.is), ["done"]);

  // An evidence run and an inbox request.
  const run = F.paneFindRunRecord({ id: "run-40", title: "Ship it", plan: 40, passed: false, claims: 2, started_unix: (NOW - HOUR) / 1000 }, "failed");
  assert.equal(F.paneFindMatch(F.paneFindParse("is:failed plan:40 since:2h run-40", NOW), "", run), true);
  const ask = F.paneFindInboxRecord({ state: "waiting", from: "Dana", triage: { repo: "acme/app", model: "gpt-5" }, asked_ms: NOW - 3 * DAY, places: [{ at_ms: NOW - HOUR }] });
  assert.equal(F.paneFindMatch(F.paneFindParse("is:waiting peer:dana repo:acme since:2h model:gpt", NOW), "", ask), true,
    "asked again an hour ago: since: counts its latest place");

  const li = document.createElement("li");
  assert.equal(F.paneFindTag(li, task), li);
  assert.equal(li.paneFind, task);
}

// ---------- the address and the storage ----------
/** Storage as the browser's localStorage, optionally refusing every call. */
function fakeStorage(refuse = false) {
  const map = new Map();
  const check = () => {
    if (refuse) throw new Error("SecurityError: storage is blocked");
  };
  return {
    map,
    getItem: (k) => (check(), map.has(k) ? map.get(k) : null),
    setItem: (k, v) => (check(), map.set(k, String(v))),
    removeItem: (k) => (check(), map.delete(k)),
  };
}

function addressCases() {
  assert.equal(F.paneFindFromHash("#tasks?is=failed&q=peer%3Abob+since%3A2d"), "peer:bob since:2d");
  assert.equal(F.paneFindFromHash("#tasks?q="), "");
  for (const other of ["", "#tasks", "#tasks?is=failed", "#settings/agent", "#t=abc", "#start"]) {
    assert.equal(F.paneFindFromHash(other), null, `${other} names no query`);
  }
  assert.equal(F.paneFindHash("", "peer:bob"), "#tasks?q=peer%3Abob");
  assert.equal(F.paneFindHash("#", "x"), "#tasks?q=x");
  assert.equal(F.paneFindHash("#tasks?is=failed&sort=oldest", "a b"), "#tasks?is=failed&sort=oldest&q=a+b",
    "the toolbar's parameters stay");
  assert.equal(F.paneFindHash("#tasks?is=failed&q=old", ""), "#tasks?is=failed");
  assert.equal(F.paneFindHash("#tasks?q=old", "  "), "#tasks", "an empty query leaves the address");
  assert.equal(F.paneFindHash("#tasks?q=x", "x"), null, "no change");
  assert.equal(F.paneFindHash("", ""), null);
  assert.equal(F.paneFindHash("#settings/agent", "x"), null, "another page's address stays");
  // The toolbar reads its own parameters beside q.
  assert.deepEqual(plain(vm.runInContext("paneFilterRoute", sandbox)("#tasks?is=failed&q=x").params.getAll("is")), ["failed"]);

  const storage = fakeStorage();
  const key = F.paneFindKey("work");
  assert.equal(key, "proofkin-pane-find:work");
  assert.equal(F.paneFindLoad(storage, key), "");
  assert.equal(F.paneFindSave(storage, key, "is:failed"), true);
  assert.equal(F.paneFindLoad(storage, key), "is:failed");
  assert.equal(F.paneFindSave(storage, key, " "), true);
  assert.equal(storage.map.has(key), false, "an empty query is forgotten");
  assert.equal(F.paneFindLoad(fakeStorage(true), key), "", "blocked storage keeps nothing");
  assert.equal(F.paneFindSave(fakeStorage(true), key, "x"), false);
  assert.equal(F.paneFindLoad(null, key), "");

  assert.equal(F.paneFindStatus("x", 4, 2), "4 matches in 2 sections");
  assert.equal(F.paneFindStatus("x", 1, 1), "1 match in 1 section");
  assert.equal(F.paneFindStatus(" zzz ", 0, 0), "Nothing in this pane matches “zzz”. Escape clears the find.");
}

// ---------- the bar on the pane ----------
/** A window whose address, history and timers the test plays. */
function fakeWindow(hash = "") {
  const listeners = {};
  const timers = new Map();
  let next = 1;
  const win = {
    location: { hash, pathname: "/", search: "" },
    replaced: [],
    history: {
      replaceState(_, __, url) {
        win.replaced.push(url);
        win.location.hash = url.startsWith("#") ? url : "";
      },
    },
    addEventListener: (type, fn) => (listeners[type] ??= []).push(fn),
    setTimeout(fn, ms) {
      assert.equal(ms, F.PANE_FIND_SAY_MS);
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
    /** Opens `url` in this tab, as a link or the address bar does. */
    go(url) {
      win.location.hash = url;
      for (const fn of listeners.hashchange ?? []) fn();
    },
  };
  return win;
}

const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const $ = (s) => document.querySelector(s);
const el = (...args) => sandbox.el(...args);
const card = (key, text, record) => F.paneFindTag(el("li", { class: "task", "data-card": key }, text), record);
const TASK_CARDS = () => [
  card("t1", "Fix the README · builder-one", { is: ["failed"], peer: ["builder-one"], plan: [12], at: [NOW - HOUR] }),
  card("t2", "Ship the release · carol", { is: ["done"], peer: ["carol"], plan: [13], at: [NOW - 3 * DAY] }),
  card("t3", "Plan 14 · carol", { is: ["running"], peer: ["carol"], plan: [14], at: [NOW - 5 * 60e3] }),
];

/** The Tasks pane as index.html has it, its sections drawn, and the find bar on it. */
function pane(win, storage, { profile = "work" } = {}) {
  body.replaceChildren();
  mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
  $("#task-list").replaceChildren(...TASK_CARDS());
  $("#runs-list").replaceChildren(
    card("r1", "Evidence run of carol's plan", { is: ["done"], peer: ["carol"], at: [NOW] }),
    card("r2", "Evidence run 7", { is: ["failed"], at: [NOW] }));
  $("#schedule-list").replaceChildren(card("s1", "nightly", { is: ["active"] }));
  // Placeholders and cards a section hides itself.
  $("#kb-list").replaceChildren(el("li", { class: "empty" }, "Nothing yet."));
  const hidden = card("s2", "hidden by its section, carol", { is: ["paused"], peer: ["carol"] });
  hidden.hidden = true;
  $("#schedule-list").append(hidden);
  // A section the page hides: its cards are no matches to go to.
  $("#approvals-list").replaceChildren(card("a1", "Approve carol's step", { peer: ["carol"] }));
  return F.paneFind({ win, storage, profile, now: () => NOW });
}

// The cards the find hides, of those the page would show.
const missing = () => document.querySelectorAll(".pane-find-miss").filter((li) => !li.closest("[hidden]"))
  .map((li) => li.getAttribute("data-card"));
const entry = (id) => $(`#pane-find-sections [data-section="${id}"]`);
const shownEntries = () => document.querySelectorAll("#pane-find-sections li").filter((li) => !li.hidden)
  .map((li) => li.textContent);
const statusText = () => $("#pane-find-status").textContent;
const input = () => $("#pane-find-input");
async function type(text) {
  input().value = text;
  await fire(input(), "input");
}

async function barCases() {
  let win = fakeWindow();
  let storage = fakeStorage();
  let find = pane(win, storage);

  // The markup: a search landmark, a label above the field, a hint and an error below it, a
  // polite status, and the per-section links hidden until something is typed.
  assert.equal($("#pane-find").getAttribute("role"), "search");
  assert.equal($('label[for="pane-find-input"]').textContent, "Find in this pane");
  assert.equal(input().getAttribute("type"), "search");
  assert.equal(input().getAttribute("aria-describedby"), "pane-find-hint pane-find-error");
  assert.match($("#pane-find-hint").textContent, /is:.*peer:.*repo:.*plan:.*pr:.*issue:.*model:.*priority:.*since:.*Escape clears it/s);
  assert.equal($("#pane-find-error").getAttribute("role"), "alert");
  assert.equal($("#pane-find-status").getAttribute("role"), "status");
  assert.equal($("#pane-find-sections").getAttribute("aria-label"), "Matches by section");
  assert.equal($("#pane-find-sections").hidden, true);
  assert.deepEqual(missing(), []);
  assert.equal(win.flush(), 1);
  assert.equal(statusText(), "", "nothing is said as the page opens");

  // Typing: the cards that don't match hide, each section says how many match, kept in
  // storage and the address; the focus stays in the field.
  input().focus();
  await type("peer:carol");
  assert.deepEqual(missing(), ["t1", "s1", "r2"]);
  assert.equal($("#pane-find-sections").hidden, false);
  assert.deepEqual(shownEntries(), ["Tasks 2 of 3", "Schedules 0 of 1", "Evidence runs 1 of 2"],
    "a hidden section, an empty one and a card its section hides count for nothing");
  assert.equal(entry("tasks").querySelector("a").getAttribute("href"), "#tasks-h");
  assert.equal(entry("schedules").querySelector("a"), null, "a section without a match isn't linked");
  assert.equal(document.activeElement, input());
  assert.deepEqual(win.replaced, ["#tasks?q=peer%3Acarol"]);
  assert.equal(storage.map.get("proofkin-pane-find:work"), "peer:carol");
  assert.equal(statusText(), "", "said once the typing settles");
  assert.equal(win.flush(), 1);
  assert.equal(statusText(), "3 matches in 2 sections");
  assert.equal(input().getAttribute("aria-invalid"), null);

  // A section's link moves the focus to its heading, focusable for it.
  assert.equal($("#runs-h").getAttribute("tabindex"), null);
  const go = await fire(entry("runs").querySelector("a"), "click");
  assert.equal(go.defaultPrevented, true, "the address keeps the query");
  assert.equal($("#runs-h").getAttribute("tabindex"), "-1");
  assert.equal(document.activeElement, $("#runs-h"));

  // Live updates keep the query: a section drawn again is found again, and the status speaks
  // only once what it says changed.
  $("#task-list").replaceChildren(...TASK_CARDS(), card("t4", "New · carol", { peer: ["carol"] }));
  find.refresh();
  assert.deepEqual(missing(), ["t1", "s1", "r2"]);
  assert.equal(entry("tasks").textContent, "Tasks 3 of 4");
  win.flush();
  assert.equal(statusText(), "4 matches in 2 sections");
  $("#pane-find-status").textContent = "(said before)";
  find.refresh();
  win.flush();
  assert.equal(statusText(), "(said before)", "a redraw that finds the same says nothing");

  // Words, numbers and qualifiers together; a wrong value is an inline error, said once the
  // typing settles, with aria-invalid, and keeps what was typed.
  await type("plan:14 is:running since:1h");
  assert.deepEqual(missing(), ["t1", "t2", "t4", "s1", "r1", "r2"]);
  await type("plan:14 since:later");
  assert.equal($("#pane-find-error").textContent, "");
  win.flush();
  assert.equal($("#pane-find-error").textContent,
    "since: needs a day (2025-01-31), a time ago (30m, 3h, 2d, 1w), today or yesterday, not “later”.");
  assert.equal(input().getAttribute("aria-invalid"), "true");
  assert.equal(input().value, "plan:14 since:later");
  assert.deepEqual(missing(), ["t1", "t2", "t4", "s1", "r1", "r2"], "the rest of the query still finds");
  await type("zzz");
  win.flush();
  assert.equal($("#pane-find-error").textContent, "");
  assert.equal(input().getAttribute("aria-invalid"), null);
  assert.equal(statusText(), "Nothing in this pane matches “zzz”. Escape clears the find.");
  assert.deepEqual(shownEntries(), ["Tasks 0 of 4", "Schedules 0 of 1", "Evidence runs 0 of 2"]);

  // Escape clears it: every card back (one its section hides stays hidden), the links gone,
  // the address and storage cleared, and the toolbar's parameters kept.
  win.go("#tasks?is=failed&q=zzz");
  await fire(input(), "keydown", { key: "Escape" });
  assert.equal(input().value, "");
  assert.deepEqual(missing(), []);
  assert.equal(document.querySelector('[data-card="s2"]').hidden, true);
  assert.equal($("#pane-find-sections").hidden, true);
  assert.equal(win.location.hash, "#tasks?is=failed");
  assert.equal(storage.map.has("proofkin-pane-find:work"), false);
  win.flush();
  assert.equal(statusText(), "");
  const esc = await fire(input(), "keydown", { key: "Escape" });
  assert.equal(esc.defaultPrevented, false, "an empty field leaves Escape to the page");

  // A reload keeps the query, from storage, without touching the main page's address.
  await type("since:2h");
  win = fakeWindow("");
  find = pane(win, storage);
  assert.equal(input().value, "since:2h");
  assert.deepEqual(missing(), ["t2", "s1"]);
  assert.deepEqual(win.replaced, [], "opening the page leaves its address alone");
  // Another profile in the same browser keeps its own.
  find = pane(fakeWindow(""), storage, { profile: "home" });
  assert.equal(input().value, "");
  assert.deepEqual(missing(), []);

  // A shared link wins over storage, and is kept; one opened in the tab sets the query;
  // another page's address changes nothing.
  win = fakeWindow("#tasks?q=is%3Afailed");
  find = pane(win, storage);
  assert.equal(input().value, "is:failed");
  assert.deepEqual(missing(), ["t2", "t3", "s1", "r1"]);
  assert.equal(storage.map.get("proofkin-pane-find:work"), "is:failed");
  win.go("#tasks?q=nightly");
  assert.equal(input().value, "nightly");
  assert.deepEqual(missing(), ["t1", "t2", "t3", "r1", "r2"]);
  win.flush();
  assert.equal(statusText(), "1 match in 1 section");
  win.go("#settings/agent");
  assert.equal(input().value, "nightly");
  assert.equal(find.query, "nightly");

  // Blocked storage: the bar works, and the address alone keeps the query.
  win = fakeWindow("");
  find = pane(win, fakeStorage(true));
  await type("readme");
  assert.deepEqual(missing(), ["t2", "t3", "s1", "r1", "r2"]);
  assert.equal(win.location.hash, "#tasks?q=readme");

  // The page loads it after the toolbar it shares the address with.
  assert.ok(index.indexOf('src="/pane-filter.js') < index.indexOf('src="/pane-find.js'));
}

parseCases();
matchCases();
recordCases();
addressCases();
barCases().then(() => console.log("ok: pane find bar"), (err) => {
  console.error(err);
  process.exitCode = 1;
});
