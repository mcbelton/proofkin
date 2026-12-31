// Cases for the toolbars of the Tasks pane's Waiting for your approval, Waiting to start and From
// an idea, and of the Inbox on its own page (ui/pane-sections.js, #2500, #3523): the Inbox's
// filters (source, state with Ignored, kind, triage grade), sorts (by triage, newest, oldest) and
// own find bar, the other three's
// sorts (oldest first, the default, or newest), the toolbar shown only once a section holds more
// than a few items, and the find bar's matches in each section, by words and by what each card's
// record says. The Tasks pane and the Inbox's page load from ui/index.html on the small fake page of
// tests/fake-page.cjs, drawn by the page's own renderApprovals, renderDevelopAfter, renderInbox and
// renderIdeas, in a window whose address and storage the test plays.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const NOW = Date.UTC(2025, 0, 31, 12, 0);
const HOUR = 3600e3;

const sandbox = Object.assign(loadApp({}, statement("const relative"), statement("const andList"), statement("const DAY_KEYS"),
  statement("const LAST_STATUS"), statement("const ICONS")), {
  document, Node, HTMLElement: Element, URLSearchParams, console,
  state: { approvals: [], tasks: [], runs: [], peers: [] },
  stamp: (ms) => `at ${ms}`,
  toast: () => {},
  api: async (p) => assert.fail(`no request was expected: ${p}`),
  mdPreview: { attach: (note) => ({ box: note }) },
  renderMarkdown: (text) => text,
  externalLink: (_href, text) => text,
  // ui/m365.js's: a topic imported from Microsoft 365 says so.
  knowledgeOrigin: (labels) => (labels ? { text: "From Microsoft 365", title: "its labels" } : null),
});
for (const file of ["pane-filter.js", "pane-find.js", "pane-sections.js", "inbox.js", "develop.js", "idea.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const S = vm.runInContext(`({ paneFilterWanted, paneFilterApply, paneFilterClean, paneFind, paneSectionsInit,
  paneSectionState, renderApprovals, renderDevelopAfter, renderInbox, renderIdeas, inboxState, developState,
  ideaState, PANE_SECTION_SPECS, PANE_FILTER_FEW, renderMonitors, renderKnowledge, renderSkills, renderSchedules })`, sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));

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

/** A window whose address and history the test plays; its timers wait for flush(). */
function fakeWindow(hash = "") {
  const timers = new Map();
  let next = 1;
  const win = {
    location: { hash, pathname: "/", search: "" },
    history: {
      replaceState(_, __, url) {
        win.location.hash = url.startsWith("#") ? url : "";
      },
    },
    addEventListener() {},
    setTimeout(fn) {
      timers.set(next, fn);
      return next++;
    },
    clearTimeout: (id) => timers.delete(id),
    flush() {
      const due = [...timers.values()];
      timers.clear();
      for (const fn of due) fn();
    },
  };
  return win;
}

// ---------- what each section has ----------
const place = (source, at) => ({
  source, source_name: { teams: "Teams", mail: "mail", github: "GitHub", "azure-boards": "Azure Boards" }[source],
  where: "here", link: null, at_ms: at,
});
const triage = (more) => ({
  verdict: "act", kind: null, repo: null, missing: [], confidence: 80, summary: "", why: "", at_ms: 1, model: null,
  by: "rules", current: true, ...more,
});
const request = (id, state, source, asked, more = {}) => ({
  id, state, revision: 1, asked_ms: asked, headline: `Request ${id}`, from: "Ana Example", item_count: 1,
  places: [place(source, asked)], link: null, refs: [], account: null, triage: null, graded: null, grades: [], ...more,
});
const REQUESTS = [
  request("r1", "waiting", "teams", NOW - 5 * HOUR, { triage: triage({ kind: "review" }), from: "Bob Example" }),
  request("r2", "new", "mail", NOW - HOUR),
  request("r3", "triaged", "github", NOW - 2 * HOUR, {
    triage: triage({ kind: "review" }), graded: { kind_right: true, repo_right: true },
  }),
  request("r4", "triaged", "azure-boards", NOW - 3 * HOUR, {
    triage: triage({ verdict: "fyi" }), graded: { kind_right: true, repo_right: false },
  }),
  request("r5", "waiting", "github", NOW - 4 * HOUR, { triage: triage({ kind: "question" }) }),
  request("r6", "ignored", "teams", NOW - 30 * 60e3, { triage: triage({ verdict: "none" }) }),
  request("r7", "triaged", "mail", NOW - 6 * HOUR, { triage: triage({ verdict: "fyi" }) }),
];
const approval = (id, from, more = {}) => ({ id, from, title: `Sign off step ${id}`, text: "What to approve", ...more });
const waiting = (id, created) => ({
  id: `w${id}`, waits_for: `issue #${id} closes`, summary: `Plan ${id}`, session_title: "Lead", created_ms: created, plan: "a: do it",
});
const idea = (id, status, created, peer = "builder") => ({
  id: `idea-${id}`, title: `Idea ${id}`, status, summary: "spec", peer, folder: "app", created_unix: created,
});
// Health's monitors, Knowledge's topics, Skills and Schedules, each in the order the agent
// gives them (by name; schedules in the order added).
const SEC = NOW / 1000;
const monitor = (name, share, more) => ({
  name, share, check: "test", every_secs: 300, samples: 10, availability: 100, slo: 99, meets_slo: true,
  p95_ms: 40, last_ok: true, last_ts: SEC - 10 * 3600, open_incident: false, ...more,
});
const MONITORS = [
  monitor("api", "app", { availability: 99.9, last_ts: SEC - 3600 }),
  monitor("db", "app", { availability: 95, meets_slo: false, last_ok: false }),
  monitor("docs", "site"),
  monitor("queue", "app", { availability: 80, meets_slo: false, last_ok: false, open_incident: true }),
  monitor("search", "site", { problem: "its folder isn't shared", availability: null, meets_slo: null, last_ok: null, last_ts: null }),
  monitor("web", "site", { samples: 0, availability: null, meets_slo: null, last_ok: null, last_ts: null }),
];
const topic = (name, modified, more) => ({ name, chars: 100, modified_unix: modified, sharing: { scope: "own", why: "chosen" }, ...more });
const TOPICS = [
  topic("alpha", 10),
  topic("beta", 50, { chars: 300, tsg: { status: "active" }, sharing: { scope: "private", why: "chosen" } }),
  topic("delta", 20, { chars: 200, tsg: { status: "draft" }, sharing: undefined }),
  topic("epsilon", 60, { chars: 2000, sharing: { scope: "any", why: "chosen" } }),
  topic("gamma", 30, { chars: 5000, workiq: { labels: ["General"] }, cut: true }),
  topic("zeta", 40, { chars: 50 }),
];
const skill = (name, source, more) => ({ name, source, description: `What ${name} does`, ...more });
const SKILLS = [
  skill("author-plan", "built-in"),
  skill("deploy", "plugin", { plugin: "ops-kit" }),
  skill("lint", "plugin", { plugin: "acme-tools", description: "Checks the style" }),
  skill("my-notes", "profile", { sharing: { scope: "any", why: "default" } }),
  skill("review", "built-in"),
  skill("secret", "profile", { sharing: { scope: "private", why: "chosen" } }),
];
const schedule = (name, more) => ({
  name, plan: `${name}: run it`, enabled: true, running: false, when: "every 1h", when_parts: null, steps: 1,
  source: null, next_unix: null, last_status: null, last_run_unix: null, last_result: null, ...more,
});
const SCHEDULES = [
  schedule("nightly", { next_unix: 1000, last_status: "passed", last_run_unix: 500 }),
  schedule("backup", { enabled: false, last_status: "failed", last_run_unix: 700 }),
  schedule("sync", { running: true, next_unix: 900 }),
  schedule("weekly", { next_unix: 2000 }),
  schedule("audit", { next_unix: 800, last_status: "missed", last_run_unix: 600 }),
  schedule("cleanup", { enabled: false, last_status: "cancelled", last_run_unix: 100 }),
];

// ---------- the pure parts ----------
function specCases() {
  const inbox = S.PANE_SECTION_SPECS.inbox;
  const ids = (state) => S.paneFilterApply(inbox, S.paneFilterClean(inbox, state), REQUESTS).map((r) => r.id);
  // Sorts: by triage (the default: waiting, not triaged, triaged, ignored, each newest first),
  // newest and oldest by when it was asked.
  assert.equal(inbox.sorts[0].value, "triage");
  assert.deepEqual(ids({}), ["r5", "r1", "r2", "r3", "r4", "r7", "r6"]);
  assert.deepEqual(ids({ sort: "newest" }), ["r6", "r2", "r3", "r4", "r5", "r1", "r7"]);
  assert.deepEqual(ids({ sort: "oldest" }), ["r7", "r1", "r5", "r4", "r3", "r2", "r6"]);
  // Filters: a source, two of them (either), a state, a grade, and a kind or verdict; different
  // filters must all match.
  assert.deepEqual(ids({ on: { source: ["teams"] } }), ["r1", "r6"]);
  assert.deepEqual(ids({ on: { source: ["mail", "azure-boards"] } }), ["r2", "r4", "r7"]);
  assert.deepEqual(ids({ on: { state: ["ignored"] } }), ["r6"]);
  assert.deepEqual(ids({ on: { grade: ["right"] } }), ["r3"]);
  assert.deepEqual(ids({ on: { grade: ["wrong"] } }), ["r4"]);
  assert.deepEqual(ids({ on: { grade: ["ungraded"] } }), ["r5", "r1", "r7", "r6"], "a request not triaged has no grade");
  assert.deepEqual(ids({ on: { kind: ["review"] } }), ["r1", "r3"]);
  assert.deepEqual(ids({ on: { kind: ["fyi"] } }), ["r4", "r7"]);
  assert.deepEqual(ids({ on: { source: ["github"], kind: ["review"] } }), ["r3"]);
  const kinds = inbox.groups.find((g) => g.param === "kind").values(REQUESTS);
  assert.deepEqual(plain(kinds), [
    { value: "fyi", label: "For your information" }, { value: "none", label: "Needs nothing" },
    { value: "question", label: "question" }, { value: "review", label: "review" },
  ]);

  // The other three sort oldest first (the default) or newest, and have no filters.
  for (const [id, items, order] of [
    ["approvals", [approval(9, "bob"), approval(3, "ana"), approval(5, "cy")], [3, 5, 9]],
    ["develop-after", [waiting(1, 300), waiting(2, 100), waiting(3, 200)], ["w2", "w3", "w1"]],
    ["ideas", [idea(1, "running", 30), idea(2, "done", 10), idea(3, "failed", 20)], ["idea-2", "idea-3", "idea-1"]],
  ]) {
    const spec = S.PANE_SECTION_SPECS[id];
    assert.equal(spec.chips, undefined, `${id} has no filters`);
    assert.deepEqual(plain(spec.sorts.map((s) => s.value)), ["oldest", "newest"]);
    const sorted = (sort) => S.paneFilterApply(spec, S.paneFilterClean(spec, { sort }), items).map((i) => i.id);
    assert.deepEqual(sorted(undefined), order, id);
    assert.deepEqual(sorted("newest"), [...order].reverse(), id);
  }

  // A section with only a few items shows only the find bar, unless its filters or sort aren't
  // the defaults: then they show, to be cleared.
  assert.equal(S.PANE_FILTER_FEW, 5);
  assert.equal(S.paneFilterWanted(inbox, S.paneFilterClean(inbox, {}), 5), false);
  assert.equal(S.paneFilterWanted(inbox, S.paneFilterClean(inbox, {}), 6), true);
  assert.equal(S.paneFilterWanted(inbox, S.paneFilterClean(inbox, { sort: "newest" }), 2), true);
  assert.equal(S.paneFilterWanted(inbox, S.paneFilterClean(inbox, { on: { source: ["mail"] } }), 1), true);
}

/** The names `spec` shows of `items` with toolbar state `state`. */
function names(id, items, state) {
  const spec = S.PANE_SECTION_SPECS[id];
  return S.paneFilterApply(spec, S.paneFilterClean(spec, state), items).map((i) => i.name);
}

function librarySpecCases() {
  // Health: by name (the default), problems first (incident, failing, can't run, unknown, up),
  // lowest availability first (no data last); by state, SLO and folder.
  assert.equal(S.PANE_SECTION_SPECS.health.sorts[0].value, "name");
  assert.deepEqual(names("health", [...MONITORS].reverse(), {}), ["api", "db", "docs", "queue", "search", "web"]);
  assert.deepEqual(names("health", MONITORS, { sort: "problems" }), ["queue", "db", "search", "web", "api", "docs"]);
  assert.deepEqual(names("health", MONITORS, { sort: "availability" }), ["queue", "db", "api", "docs", "search", "web"]);
  assert.deepEqual(names("health", MONITORS, { on: { state: ["failing", "misconfigured"] } }), ["db", "search"]);
  assert.deepEqual(names("health", MONITORS, { on: { slo: ["missed"] } }), ["db", "queue"]);
  assert.deepEqual(names("health", MONITORS, { on: { folder: ["site"], state: ["up"] } }), ["docs"]);
  assert.deepEqual(plain(S.PANE_SECTION_SPECS.health.groups.find((g) => g.param === "folder").values(MONITORS)),
    [{ value: "app", label: "app" }, { value: "site", label: "site" }]);

  // Knowledge: by name, changed last first, largest first; by kind, sharing (unreadable is "not
  // shared") and TSG status.
  assert.deepEqual(names("knowledge", TOPICS, { sort: "changed" }), ["epsilon", "beta", "zeta", "gamma", "delta", "alpha"]);
  assert.deepEqual(names("knowledge", TOPICS, { sort: "largest" }), ["gamma", "epsilon", "beta", "delta", "alpha", "zeta"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { kind: ["tsg"] } }), ["beta", "delta"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { kind: ["m365"] } }), ["gamma"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { kind: ["other"] } }), ["alpha", "epsilon", "zeta"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { sharing: ["none"] } }), ["delta"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { sharing: ["own", "private"] } }), ["alpha", "beta", "gamma", "zeta"]);
  assert.deepEqual(names("knowledge", TOPICS, { on: { tsg: ["draft"] } }), ["delta"]);

  // Skills: by name, or yours first, then plugins', then the built-in ones; by source, the
  // sharing of yours (a skill not yours has none), and plugin.
  assert.deepEqual(names("skills", SKILLS, { sort: "source" }), ["my-notes", "secret", "deploy", "lint", "author-plan", "review"]);
  assert.deepEqual(names("skills", SKILLS, { on: { source: ["profile"] } }), ["my-notes", "secret"]);
  assert.deepEqual(names("skills", SKILLS, { on: { sharing: ["any"] } }), ["my-notes"]);
  assert.deepEqual(names("skills", SKILLS, { on: { plugin: ["acme-tools"] } }), ["lint"]);
  assert.deepEqual(plain(S.PANE_SECTION_SPECS.skills.groups.find((g) => g.param === "plugin").values(SKILLS)),
    [{ value: "acme-tools", label: "acme-tools" }, { value: "ops-kit", label: "ops-kit" }]);

  // Schedules: the order added (the default), next run first (running, paused or none last),
  // by name, ran last first; by state and last run.
  assert.equal(S.PANE_SECTION_SPECS.schedules.sorts[0].value, "added");
  assert.deepEqual(names("schedules", SCHEDULES, {}), ["nightly", "backup", "sync", "weekly", "audit", "cleanup"]);
  assert.deepEqual(names("schedules", SCHEDULES, { sort: "next" }), ["audit", "nightly", "weekly", "backup", "cleanup", "sync"]);
  assert.deepEqual(names("schedules", SCHEDULES, { sort: "name" }), ["audit", "backup", "cleanup", "nightly", "sync", "weekly"]);
  assert.deepEqual(names("schedules", SCHEDULES, { sort: "last" }), ["backup", "audit", "nightly", "cleanup", "sync", "weekly"]);
  assert.deepEqual(names("schedules", SCHEDULES, { on: { state: ["paused"] } }), ["backup", "cleanup"]);
  assert.deepEqual(names("schedules", SCHEDULES, { on: { state: ["running"] } }), ["sync"]);
  assert.deepEqual(names("schedules", SCHEDULES, { on: { last: ["never", "missed"] } }), ["sync", "weekly", "audit"]);
  const skipped = { ...SCHEDULES[0], last_skip: { due_unix: 850, reason: "the run before was still going" } };
  const withSkip = [skipped, ...SCHEDULES.slice(1)];
  assert.deepEqual(names("schedules", withSkip, { on: { last: ["skipped"] } }), ["nightly"]);
  assert.deepEqual(names("schedules", withSkip, { on: { last: ["passed"] } }), []);
  assert.equal(names("schedules", withSkip, { sort: "last" })[0], "nightly");
}

// ---------- the sections on the page ----------
const classes = (node) => node.className.split(/\s+/);
/** The ids of list `sel`'s cards the find shows, without their section's prefix. */
const ids = (sel) => $(sel).children.filter((li) => !classes(li).includes("pane-find-miss"))
  .map((li) => (li.getAttribute("data-request") ?? li.getAttribute("id") ?? "").replace(/^(inbox-|develop-after-|idea-item-)/, ""));
const host = (id) => $(`#${id}-filter-host`);
const chip = (id, param, value) => host(id).querySelector(`[data-param="${param}"][data-chip="${value}"]`);
const sortBy = async (id, value) => {
  const select = $(`#${id}-filter-sort`);
  select.value = value;
  await fire(select, "change");
};
const entry = (id) => $(`#pane-find-sections [data-section="${id}"]`);

/** The Tasks pane as index.html has it, with the find bar on it and the sections set up, the
 * Inbox's page with its own find bar (#3523), and the Needs you strip's status line, which the
 * page keeps outside the panes. */
function pane(win, storage) {
  body.replaceChildren();
  mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
  mount(index, "section", 'class="inbox-page" id="inbox-page"');
  $("#inbox-page").hidden = !/^#inbox(?:[/?]|$)/.test(win.location.hash);
  mount(index, "p", 'class="visually-hidden" id="needs-you-status"');
  S.paneSectionsInit({ win, storage, profile: "work" });
  sandbox.findWith = { win, storage, profile: "work", now: () => NOW };
  vm.runInContext(`inboxFindOnPage = paneFind({ ...findWith, prefix: "inbox-find", sections: INBOX_FIND_SECTIONS,
    pane: "inbox", keyOf: inboxFindKey, place: "the Inbox", onChange: () => renderInbox() })`, sandbox);
  return S.paneFind({ win, storage, profile: "work", now: () => NOW });
}

function drawInbox(requests) {
  S.inboxState.info = { on: true, requests, counts: {}, tallies: {} };
  S.renderInbox();
}

async function inboxCases() {
  // The Inbox's sections are on its page (#3523): its address keeps their filters.
  const win = fakeWindow("#inbox");
  const storage = fakeStorage();
  pane(win, storage);

  // A few requests: only the find bar.
  drawInbox(REQUESTS.slice(0, 4));
  assert.equal(host("inbox").hidden, true);
  assert.deepEqual(ids("#inbox-list"), ["r1", "r2", "r3", "r4"]);

  // More: the toolbar, its groups labelled, the rarer ones under More filters, and the order by
  // triage, the ignored request folded apart.
  drawInbox(REQUESTS);
  assert.equal(host("inbox").hidden, false);
  assert.equal($("#inbox-filter").getAttribute("aria-label"), "Filter and sort the Inbox");
  assert.deepEqual($("#inbox-filter").querySelectorAll(".pane-filter-chips").map((g) => g.querySelector(".muted").textContent),
    ["Source", "State", "Kind", "Triage grade"]);
  assert.deepEqual($("#inbox-filter-more").querySelectorAll("[data-group]").map((g) => g.getAttribute("data-group")), ["kind", "grade"]);
  assert.deepEqual(ids("#inbox-list"), ["r5", "r1", "r2", "r3", "r4", "r7"]);
  // Closed, the fold draws none of its rows (#3184); open, it does.
  assert.deepEqual(ids("#inbox-ignored-list"), []);
  S.inboxState.ignoredOpen = true;
  S.renderInbox();
  assert.deepEqual(ids("#inbox-ignored-list"), ["r6"]);
  assert.equal($("#inbox-ignored").hidden, false);

  // A source: only its requests, the ignored one still folded; kept in the address.
  await fire(chip("inbox", "source", "teams"), "click");
  assert.equal(chip("inbox", "source", "teams").getAttribute("aria-pressed"), "true");
  assert.deepEqual(ids("#inbox-list"), ["r1"]);
  assert.deepEqual(ids("#inbox-ignored-list"), ["r6"]);
  assert.equal(win.location.hash, "#inbox?inbox-source=teams");
  assert.equal($("#inbox-filter-count").textContent, "2 of 7");

  // Ignored: the ignored requests are listed with the rest, and nothing is folded.
  await fire(chip("inbox", "state", "ignored"), "click");
  assert.deepEqual(ids("#inbox-list"), ["r6"]);
  assert.equal($("#inbox-ignored").hidden, true);
  assert.deepEqual(plain(S.paneSectionState("inbox").on), { source: ["teams"], state: ["ignored"] });

  // A grade that none of them has: the Inbox says the filters hide them all, and offers Clear
  // filters (#2621).
  await fire(chip("inbox", "grade", "right"), "click");
  assert.deepEqual($("#inbox-list").children, []);
  assert.equal($("#inbox-no-match").hidden, false);
  assert.equal($("#inbox-no-match").textContent.replace(/\s+/g, " ").trim(), "No request matches the filters or the find. Clear filters");
  assert.equal($("#inbox-empty").hidden, true);

  // Clear, then a kind and the newest first.
  await fire($("#inbox-filter-clear"), "click");
  assert.equal(win.location.hash, "#inbox");
  assert.equal($("#inbox-no-match").hidden, true);
  await fire(chip("inbox", "kind", "review"), "click");
  assert.deepEqual(ids("#inbox-list"), ["r1", "r3"]);
  await fire(chip("inbox", "kind", "review"), "click");
  await sortBy("inbox", "newest");
  assert.deepEqual(ids("#inbox-list"), ["r2", "r3", "r4", "r5", "r1", "r7"]);
  assert.equal(win.location.hash, "#inbox?inbox-sort=newest");
  await sortBy("inbox", "oldest");
  assert.deepEqual(ids("#inbox-list"), ["r7", "r1", "r5", "r4", "r3", "r2"]);

  // A live update keeps the sort; a few requests keep the toolbar while the sort isn't the
  // default, so it can be cleared.
  drawInbox(REQUESTS.slice(0, 3));
  assert.deepEqual(ids("#inbox-list"), ["r1", "r3", "r2"]);
  assert.equal(host("inbox").hidden, false);
  // Cleared, the toolbar that has the focus stays until the focus leaves it.
  $("#inbox-filter-clear").focus();
  await fire($("#inbox-filter-clear"), "click");
  assert.deepEqual(ids("#inbox-list"), ["r1", "r2", "r3"]);
  assert.equal(host("inbox").hidden, false);
  $("#pane-find-input").focus();
  drawInbox(REQUESTS.slice(0, 3));
  assert.equal(host("inbox").hidden, true);

  // A link with the section's filters sets them.
  const linked = fakeWindow("#inbox?inbox-grade=wrong");
  pane(linked, fakeStorage());
  drawInbox(REQUESTS);
  assert.deepEqual(ids("#inbox-list"), ["r4"]);
  assert.equal(chip("inbox", "grade", "wrong").getAttribute("aria-pressed"), "true");

  // The Inbox's own find (#3523): the requests by what they show, with the toolbar's filters
  // under it; its status line names the Inbox.
  const find = vm.runInContext("inboxFindOnPage", sandbox);
  const input = $("#inbox-find-input");
  const type = async (text) => {
    input.value = text;
    await fire(input, "input");
    find.refresh(); // as the page's MutationObserver does
    linked.flush();
  };
  await type("request r4");
  assert.deepEqual(ids("#inbox-list"), ["r4"]);
  assert.equal($("#inbox-find-status").textContent, "1 match in the Inbox");
  await type("request r1");
  assert.deepEqual(ids("#inbox-list"), []);
  assert.equal($("#inbox-find-status").textContent, "Nothing in the Inbox matches “request r1”. Escape clears the find.");
  assert.equal(linked.location.hash, "#inbox?inbox-grade=wrong&q=request+r1", "the address keeps the find too");
  await type("");
}

// Requests done elsewhere (#2892) are listed and found, but count in neither the toolbar's count
// nor the find bar's.
async function inboxDoneElsewhereCases() {
  const win = fakeWindow("#inbox");
  pane(win, fakeStorage());
  const find = vm.runInContext("inboxFindOnPage", sandbox);
  const done = [1, 2, 3, 4, 5, 6].map((n) => request(`d${n}`, "done_elsewhere", "github", NOW - n * HOUR, {
    done_elsewhere: { reason: "merged", ref: `github.com/acme/app#${n}`, at: "2025-01-31T11:00:00Z" },
  }));
  const finished = request("finished", "done", "teams", NOW, {
    done_at: "2025-01-31T12:00:00Z", done_by: "work",
  });
  drawInbox([REQUESTS[0], ...done, finished]);
  assert.equal(host("inbox").hidden, false);
  assert.equal($("#inbox-filter-count").textContent, "1");
  assert.equal($("#inbox-done-summary").textContent, "Done (1)");
  find.set("is:done finished");
  win.flush();
  assert.equal($("#inbox-find-status").textContent, "1 match in the Inbox");
  assert.equal($("#inbox-no-match").hidden, true);
  assert.equal($("#inbox-done").open, false);
  assert.equal($("#inbox-done").hidden, false);
  find.set("");
  drawInbox([REQUESTS[0], ...done]);
  // Alike, the six fold into one group (#2893), whose rows the find bar reads as the list's own,
  // though folded it draws none of them (#3184).
  assert.equal($("#inbox-list").querySelectorAll("li.inbox-group").length, 1);
  assert.deepEqual($("#inbox-list").querySelectorAll(".inbox-group-rows li"), []);
  const listed = () => [...vm.runInContext("inboxListIds().shown", sandbox)];
  assert.equal(listed().length, 7);
  const input = $("#inbox-find-input");
  const status = () => $("#inbox-find-status").textContent;
  input.value = "Request";
  await fire(input, "input");
  find.refresh();
  assert.equal(listed().length, 7);
  win.flush();
  assert.equal(status(), "1 match in the Inbox", "the requests done elsewhere count in no count");
  input.value = "Request d1";
  await fire(input, "input");
  find.refresh();
  assert.deepEqual(listed(), ["d1"]);
  win.flush();
  assert.equal(status(), "Nothing in the Inbox matches “Request d1”. Escape clears the find.");
}

async function otherSectionsCases() {
  const win = fakeWindow();
  const find = pane(win, fakeStorage());
  const approvals = [6, 2, 4, 1, 5, 3].map((id) => approval(id, id === 4 ? "carol" : "bob"));
  approvals[0].pull_request = "https://github.com/acme/app/pull/88";

  // Waiting for your approval: a few, no toolbar, the order they came in.
  sandbox.state.approvals = approvals.slice(0, 2);
  S.renderApprovals();
  assert.equal(host("approvals").hidden, true);
  assert.equal($("#approvals-list").children.length, 2);
  // More: oldest first by default, or newest; the toolbar only sorts.
  sandbox.state.approvals = approvals;
  S.renderApprovals();
  assert.equal(host("approvals").hidden, false);
  assert.equal($("#approvals-filter").getAttribute("aria-label"), "Sort Waiting for your approval");
  assert.equal($("#approvals-filter").querySelector(".pane-filter-chips"), null);
  const titles = () => $("#approvals-list").children.map((li) => li.querySelector(".task-title").textContent.split(" ")[3]);
  assert.deepEqual(titles(), ["1", "2", "3", "4", "5", "6"]);
  await sortBy("approvals", "newest");
  assert.deepEqual(titles(), ["6", "5", "4", "3", "2", "1"]);
  assert.equal(win.location.hash, "#tasks?approvals-sort=newest");

  // Waiting to start.
  S.developState.waiting = [5, 1, 3, 6, 2, 4].map((n) => waiting(n, NOW - n * HOUR));
  S.renderDevelopAfter();
  assert.equal(host("develop-after").hidden, false);
  assert.deepEqual(ids("#develop-after-list"), ["w6", "w5", "w4", "w3", "w2", "w1"]);
  await sortBy("develop-after", "newest");
  assert.deepEqual(ids("#develop-after-list"), ["w1", "w2", "w3", "w4", "w5", "w6"]);

  // From an idea.
  S.ideaState.flows = [idea(1, "running", 50), idea(2, "failed", 10), idea(3, "approving", 30, "carol"),
    idea(4, "done", 20), idea(5, "paused", 40), idea(6, "done", 60)];
  S.renderIdeas();
  assert.equal(host("ideas").hidden, false);
  assert.deepEqual(ids("#ideas-list"), [2, 4, 3, 5, 1, 6].map((n) => `idea-${n}`));
  await sortBy("ideas", "newest");
  assert.deepEqual(ids("#ideas-list"), [6, 1, 5, 3, 4, 2].map((n) => `idea-${n}`));
  assert.equal(win.location.hash, "#tasks?approvals-sort=newest&after-sort=newest&ideas-sort=newest",
    "each section keeps its own parameter");

  // The find bar's matches show in each section, by what each card's record says.
  S.inboxState.info = { on: true, requests: REQUESTS, counts: {}, tallies: {} };
  S.renderInbox();
  const input = $("#pane-find-input");
  const type = async (text) => {
    input.value = text;
    await fire(input, "input");
  };
  await type("peer:carol");
  assert.deepEqual(ids("#approvals-list").length, 1);
  assert.equal(entry("approvals").textContent, "Waiting for your approval 1 of 6");
  assert.deepEqual(ids("#ideas-list"), ["idea-3"]);
  assert.equal(entry("ideas").textContent, "From an idea 1 of 6");
  assert.equal(entry("inbox"), null, "the Inbox has a page and a find of its own (#3523)");
  await type("pr:88 repo:acme/app");
  assert.equal(entry("approvals").textContent, "Waiting for your approval 1 of 6");
  await type("is:waiting since:2h");
  assert.equal(entry("develop-after").textContent, "Waiting to start 2 of 6");
  assert.deepEqual(ids("#develop-after-list"), ["w1", "w2"], "newest first, as it was sorted");
  assert.equal(entry("approvals").textContent, "Waiting for your approval 0 of 6", "an approval says no time");
  await type("is:paused");
  assert.deepEqual(ids("#ideas-list"), ["idea-5"]);
  await type("is:failed");
  assert.deepEqual(ids("#ideas-list"), ["idea-2"]);
  await type("");
  assert.equal($("#pane-find-sections").hidden, true);
}

/** The names list `sel` shows (the find's misses left out), each by its attribute `attr`. */
const shownBy = (sel, attr) => $(sel).children.filter((li) => !classes(li).includes("pane-find-miss"))
  .map((li) => li.getAttribute(attr) ?? li.textContent);

function drawLibrary() {
  sandbox.state.ops = { monitors: MONITORS };
  S.renderMonitors();
  sandbox.state.knowledge = TOPICS;
  S.renderKnowledge();
  sandbox.state.skills = SKILLS;
  S.renderSkills();
  S.renderSchedules(SCHEDULES);
}

async function libraryCases() {
  const win = fakeWindow();
  pane(win, fakeStorage());

  // A few: only the find bar; the counts say them all.
  sandbox.state.ops = { monitors: MONITORS.slice(0, 3) };
  S.renderMonitors();
  assert.equal(host("health").hidden, true);
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["api", "db", "docs"]);

  // More: each section's toolbar, its groups labelled, the rarer under More filters.
  drawLibrary();
  for (const id of ["health", "knowledge", "skills", "schedules"]) assert.equal(host(id).hidden, false, id);
  assert.equal($("#health-filter").getAttribute("aria-label"), "Filter and sort Health's monitors");
  const groups = (id) => $(`#${id}-filter`).querySelectorAll(".pane-filter-chips").map((g) => g.querySelector(".muted").textContent);
  const more = (id) => $(`#${id}-filter-more`).querySelectorAll("[data-group]").map((g) => g.getAttribute("data-group"));
  assert.deepEqual(groups("health"), ["State", "SLO", "Folder"]);
  assert.deepEqual(more("health"), ["slo", "folder"]);
  assert.deepEqual(groups("knowledge"), ["Kind", "Sharing", "TSG status"]);
  assert.deepEqual(groups("skills"), ["Source", "Sharing of yours", "Plugin"]);
  assert.deepEqual(groups("schedules"), ["State", "Last run"]);
  assert.equal($("#kb-count").textContent, "6");
  assert.equal($("#skills-summary").textContent, "Skills (6)");
  assert.equal($("#schedules-count").textContent, "6");

  // Health: a state, kept in the address; the problems first.
  await fire(chip("health", "state", "incident"), "click");
  await fire(chip("health", "state", "up"), "click");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["api", "docs", "queue"]);
  await sortBy("health", "problems");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["queue", "api", "docs"]);
  assert.equal(win.location.hash, "#tasks?health-state=incident&health-state=up&health-sort=problems");
  // A folder none of them has with that state: the placeholder, in the list.
  await fire(chip("health", "slo", "met"), "click");
  await fire(chip("health", "folder", "app"), "click");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["api"]);
  await fire(chip("health", "state", "up"), "click");
  assert.deepEqual($("#monitor-list").children.map((li) => li.textContent),
    ["None shown: the filters hide them. Clear shows them all."]);
  await fire($("#health-filter-clear"), "click");

  // Knowledge: TSGs, the largest first.
  await fire(chip("knowledge", "kind", "tsg"), "click");
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["beta", "delta"]);
  await fire(chip("knowledge", "kind", "tsg"), "click");
  await sortBy("knowledge", "largest");
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["gamma", "epsilon", "beta", "delta", "alpha", "zeta"]);
  // With no topics, the list still says how to get some, not that filters hide them.
  sandbox.state.knowledge = [];
  S.renderKnowledge();
  assert.equal($("#kb-list").children.length, 1);
  assert.match($("#kb-list").children[0].textContent, /^Nothing yet/);
  sandbox.state.knowledge = TOPICS;
  S.renderKnowledge();

  // Skills: from plugins; Schedules: paused, by name.
  await fire(chip("skills", "source", "plugin"), "click");
  assert.deepEqual(shownBy("#skill-list", "data-skill"), ["deploy", "lint"]);
  await fire(chip("schedules", "state", "paused"), "click");
  assert.deepEqual(shownBy("#schedule-list", "data-schedule"), ["backup", "cleanup"]);
  await sortBy("schedules", "next");
  await fire(chip("schedules", "state", "paused"), "click");
  assert.deepEqual(shownBy("#schedule-list", "data-schedule"), ["audit", "nightly", "weekly", "backup", "cleanup", "sync"]);
  assert.equal(win.location.hash, "#tasks?kb-sort=largest&skills-source=plugin&schedules-sort=next",
    "each section keeps its own parameters; Health's Clear took its sort too");
  // A schedule's own buttons redraw it from what the agent answers: the toolbar still applies.
  S.renderSchedules(SCHEDULES.slice(0, 3));
  assert.deepEqual(shownBy("#schedule-list", "data-schedule"), ["nightly", "backup", "sync"]);
  assert.equal(host("schedules").hidden, false, "a sort that isn't the default keeps the toolbar");

  // A link with a section's filters sets them.
  pane(fakeWindow("#tasks?kb-sharing=none&schedules-last=never"), fakeStorage());
  drawLibrary();
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["delta"]);
  assert.deepEqual(shownBy("#schedule-list", "data-schedule"), ["sync", "weekly"]);
}

async function libraryFindCases() {
  const find = pane(fakeWindow(), fakeStorage());
  drawLibrary();
  const input = $("#pane-find-input");
  const type = async (text) => {
    input.value = text;
    await fire(input, "input");
  };
  const folded = (node) => classes(node).includes("pane-find-folded");
  const knowledge = $("#kb-h").closest("section");
  const health = $("#health-h").closest("section");

  // By state: a monitor's, and a schedule's last run (missed: a monitor's SLO, a schedule's run).
  await type("is:incident");
  assert.equal(entry("health").textContent, "Health 1 of 6");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["queue"]);
  await type("is:missed");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["db", "queue"]);
  assert.deepEqual(shownBy("#schedule-list", "data-schedule"), ["audit"]);
  assert.equal(entry("schedules").textContent, "Schedules 1 of 6");
  await type("is:misconfigured");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["search"]);
  // A monitor by its last check.
  await type("since:2h");
  assert.deepEqual(shownBy("#monitor-list", "data-monitor"), ["api"]);

  // Topics: TSGs, a draft, one the import cut. Skills has none: it folds to its summary, but
  // Knowledge, holding the matches, doesn't.
  await type("is:tsg");
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["beta", "delta"]);
  assert.equal(entry("knowledge").textContent, "Knowledge 2 of 6");
  assert.equal(entry("skills").textContent, "Skills 0 of 6");
  assert.equal(folded($("#skills-box")), true);
  assert.equal(folded(knowledge), false);
  assert.equal(folded(health), true);
  await type("is:draft");
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["delta"]);
  await type("is:cut");
  assert.deepEqual(shownBy("#kb-list", "data-topic"), ["gamma"]);

  // Skills by source, and by the plugin their card doesn't show: Knowledge has no topic that
  // matches, but holds Skills, so it doesn't fold.
  await type("is:plugin");
  assert.deepEqual(shownBy("#skill-list", "data-skill"), ["deploy", "lint"]);
  assert.equal(entry("knowledge").textContent, "Knowledge 0 of 6");
  assert.equal(folded(knowledge), false);
  assert.equal(folded($("#skills-box")), false);
  await type("acme-tools");
  assert.deepEqual(shownBy("#skill-list", "data-skill"), ["lint"]);
  // Skills' link opens its list, closed as it starts.
  assert.equal(Boolean($("#skills-box").open), false);
  await fire(entry("skills").querySelector("a"), "click");
  assert.equal($("#skills-box").open, true);

  // The toolbars' filters apply under the find.
  await type("is:built-in");
  assert.equal(entry("skills").textContent, "Skills 2 of 6");
  await fire(chip("skills", "source", "built-in"), "click");
  await fire(chip("skills", "source", "plugin"), "click");
  find.refresh(); // as the page's MutationObserver does
  assert.deepEqual(shownBy("#skill-list", "data-skill"), ["author-plan", "review"]);
  assert.equal(entry("skills").textContent, "Skills 2 of 4");
  await type("");
  assert.equal(folded(knowledge) || folded(health) || folded($("#skills-box")), false);
}

(async () => {
  specCases();
  librarySpecCases();
  await inboxCases();
  await inboxDoneElsewhereCases();
  await otherSectionsCases();
  await libraryCases();
  await libraryFindCases();
  console.log("ok: approvals, Waiting to start, the Inbox, From an idea, Health, Knowledge, Skills and Schedules filter, sort and find");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
