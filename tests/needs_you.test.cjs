// Cases for the Needs you strip (ui/app/27-needs-you.js, #2619), run by tests/ui.rs one section
// at a time in node: the tasks pane, with the strip, the approvals panel and the Inbox panel, and
// the strip's status line load from ui/index.html
// on the small fake page of tests/fake-page.cjs, with app.js's own functions
// (tests/app-loader.cjs), ui/layout.js and ui/inbox.js. Each prints "ok: <section>".
// - `items`: what the strip lists: approvals waiting for you, merge holds, merges left to you or
//   yours to make, pull request steps that need a person, plans whose start waits on you (once
//   each), and Inbox requests waiting for an answer, a sign-off
//   or a draft's grade; a step's own sign-off isn't listed twice, and what failed, timed out,
//   lost contact, ended, or was done elsewhere, ignored or snoozed isn't listed; sign-offs and
//   merges first, then questions, then grading, each oldest first;
// - `strip`: it is headed "N need you" and each row says what, where, why and since when, with
//   the Needs you chip only and no dismiss; past five the rest fold under "N more"; its status
//   line says what entered and left it; a row stays until it is resolved, and the strip hides
//   with the last; each row's button goes to its step, approval or request, a request shown and
//   selected though it waited for "N new – show" or the filters hid it;
// - `announce` (#3142): after a reload, nothing is said until tasks, approvals and the Inbox are
//   read, so 116 requests read after the tasks aren't announced; one new sign-off is; an
//   announcement names at most three items, then "and N more", for what enters and what leaves;
// - `unread` (#3142): with the Inbox unreadable at load, the tasks' first draw sets the baseline,
//   and the Inbox's requests read later join it unsaid;
// - `unavailable` (#3142): on an agent with no Inbox, the first draw once the tasks are read sets
//   the baseline unsaid, and what enters after it is said;
// - `paused` (#3142): with live updates paused before the first state, the tasks held for Resume
//   join the baseline unsaid once drawn, and what enters after them is said;
// - `runs` (#3142): with the Inbox read but its handlers' runs not, the sign-offs and drafts the
//   runs bring join the baseline unsaid once read, and a new one after them is said;
// - `collapsed`: with the tasks pane collapsed, the status line, outside the panes, still says
//   what entered and left the strip, and the pane's head shows how many need you, a button that
//   expands the pane at the strip (#3142).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mount(index, "p", 'class="visually-hidden" id="needs-you-status"');

const sandbox = Object.assign(loadApp({}, statement("const state"), statement("const dayWords")), {
  document, Node, HTMLElement: Element, console,
});
vm.runInContext(read("layout.js"), sandbox, { filename: "layout.js" });
vm.runInContext(read("markdown.js"), sandbox, { filename: "markdown.js" });
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
const run = (code) => vm.runInContext(code, sandbox);
const shown = [];
Object.assign(sandbox, {
  stamp: (ms) => `at ${ms}`,
  showStep: (id) => shown.push(["step", id]),
  taskGroupsReveal: (key) => shown.push(["reveal", key]),
});

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

// ---------- what waits on the owner ----------
const tasks = [
  // A pull request step that needs a person.
  { id: 1, status: "running", state: "needs_you", plan: 7, step: "review", target: "ada:app", started_ms: 10,
    progress: { waiting: "person", text: "2 unresolved conversations", since_ms: 900 } },
  // The boss left its merge to you.
  { id: 2, status: "running", state: "needs_you", plan: 7, step: "ship", target: "ada:app", started_ms: 10,
    progress: { merge_left: true }, waiting_since_ms: 500 },
  // Its merge is held.
  { id: 3, status: "running", state: "needs_you", plan: 8, step: "land", target: "bob:web", started_ms: 10,
    progress: { waiting: "merge" }, paused: { merge: { by: "you", at_ms: 300 } } },
  // A maintenance round didn't succeed.
  { id: 4, status: "running", state: "needs_you", target: "bob:web", started_ms: 700, progress: { retry: true } },
  // A sign-off: its approval is listed (state.approvals), not the step again.
  { id: 5, status: "waiting", state: "needs_you", plan: 9, step: "approve", target: "you", started_ms: 10,
    approval_wait: { kind: "answer", owner: true } },
  { id: 6, status: "waiting", state: "needs_you", plan: 9, step: "share", target: "ada", started_ms: 10,
    progress: { waiting: "signoff" } },
  // Neither failed, timed out, lost contact nor ended work waits on you here.
  { id: 7, status: "failed", state: "failed", target: "ada", started_ms: 10, progress: { retry: true } },
  { id: 8, status: "failed", state: "timed_out", target: "ada", started_ms: 10 },
  { id: 9, status: "running", state: "lost_contact", target: "ada", started_ms: 10, progress: { phase: "reconnecting" } },
  { id: 10, status: "done", state: "done", target: "ada", started_ms: 10, progress: { merge_left: true } },
  // Merged by the boss as soon as it may: nothing waits on you.
  { id: 11, status: "running", state: "waiting", target: "ada", started_ms: 10, progress: { waiting: "merge" } },
];
const approvals = [
  { id: 40, from: "ada", title: "Sign off plan 9", text: "", plan_signoff: true, asked_ms: 200 },
  { id: 41, from: "bob", title: "Approve acme/app#7 for bob?", text: "", pull_request: "https://github.com/acme/app/pull/7", asked_ms: 100 },
];
const place = (where, at) => ({ source: "github", source_name: "GitHub", where, at_ms: at });
const inbox = {
  available: true,
  info: {
    on: true,
    requests: [
      { id: "r1", state: "waiting", ask: "review_request", headline: "Passkey review", asked_ms: 50, places: [place("acme/app", 50)] },
      { id: "r2", state: "waiting", ask: "mention", headline: "Snoozed", asked_ms: 40, snoozed: { until_ms: null } },
      { id: "r3", state: "done_elsewhere", headline: "Merged", asked_ms: 30 },
      { id: "r4", state: "ignored", headline: "Newsletter", asked_ms: 20 },
      { id: "r5", state: "triaged", headline: "Approve the release", asked_ms: 600, places: [place("acme/app", 600)] },
      { id: "r6", state: "triaged", headline: "Draft a reply", asked_ms: 60, places: [place("acme/web", 60)] },
      { id: "r7", state: "triaged", headline: "Graded already", asked_ms: 70 },
    ],
  },
  runs: [
    { request: "r5", proposals: [{ acted: { status: "asking" } }] },
    { request: "r6", proposals: [{ acted: { status: "practice" } }] },
    { request: "r7", proposals: [{ acted: { status: "practice", graded: true } }, { acted: { status: "done" } }] },
    { request: "r2", proposals: [{ acted: { status: "asking" } }] },
    { request: "r3", proposals: [{ acted: { status: "asking" } }] },
  ],
};
sandbox.fixtures = { tasks, approvals, inbox };

const sections = {
  items() {
    const items = run("needsYouItems(fixtures.tasks, fixtures.approvals, fixtures.inbox)");
    assert.deepEqual([...items.map((i) => i.key)], [
      // Sign-offs and merges, oldest first...
      "approval:41", "approval:40", "task:3", "task:2", "inbox:r5",
      // ...then questions and what needs a person...
      "inbox:r1", "task:4", "task:1",
      // ...then grading.
      "inbox:r6",
    ]);
    const by = Object.fromEntries(items.map((i) => [i.key, i]));
    assert.deepEqual({ ...by["task:1"], go: { ...by["task:1"].go } }, {
      key: "task:1", rank: 1, what: "Step review of plan 7", where: "On ada:app",
      why: "Waits for a person: 2 unresolved conversations", since_ms: 900, go: { kind: "task", id: 1 },
    });
    assert.equal(by["task:3"].why, "Its merge is held by you: release the hold to merge it");
    assert.equal(by["task:3"].since_ms, 300, "a merge hold waits since it was held");
    assert.equal(by["task:2"].why, "The boss left its merge to you");
    assert.equal(by["task:4"].what, "Task 4");
    assert.match(by["task:4"].why, /didn't succeed/);
    assert.equal(by["approval:41"].where, "From bob");
    assert.equal(by["approval:41"].why, "bob asks you to approve its pull request with your GitHub account");
    assert.equal(by["approval:40"].why, "A plan waits for your sign-off");
    assert.deepEqual([by["inbox:r1"].what, by["inbox:r1"].where, by["inbox:r1"].why, by["inbox:r1"].since_ms],
      ["Passkey review", "GitHub in acme/app", "Review requested: it waits for your answer", 50]);
    assert.equal(by["inbox:r5"].why, "An Inbox action's change waits for your sign-off");
    assert.equal(by["inbox:r6"].why, "A practice draft waits for your grade");
    // A sign-off or a grade waits since its first change was proposed, not since the request
    // was asked.
    sandbox.later = {
      info: { requests: [{ id: "q1", state: "triaged", headline: "Old request", asked_ms: 1000 }, { id: "q2", state: "triaged", headline: "Graded", asked_ms: 1000 }] },
      runs: [
        { request: "q1", proposals: [{ acted: { status: "asking", at: 9 } }, { acted: { status: "asking", at: 5 } }] },
        { request: "q2", proposals: [{ acted: { status: "practice", at: 7 } }] },
      ],
    };
    assert.deepEqual(JSON.parse(run("JSON.stringify(needsYouItems([], [], later))")).map((i) => [i.key, i.since_ms, i.why]), [
      ["inbox:q1", 5000, "2 Inbox action changes wait for your sign-off"],
      ["inbox:q2", 7000, "A practice draft waits for your grade"],
    ]);
    // No Inbox when this profile has none (a digital worker's).
    assert.deepEqual(run("needsYouItems([], [], null)").length, 0);
    // A ready pull request whose merge is the owner's waits on them; one the boss merges (task
    // 11) doesn't. Each says Needs you, even from a boss that sends no state (#2620).
    sandbox.ownerMerge = { id: 12, status: "running", target: "ada:app", started_ms: 10,
      progress: { waiting: "merge", merge_owner: true }, waiting_since_ms: 20 };
    assert.deepEqual({ ...run("needsYouTaskWhy(ownerMerge)") },
      { rank: 0, why: "Its pull request is ready for you to merge", since_ms: 20 });
    assert.equal(run("statusOfTask(ownerMerge)"), "needs_you");
    sandbox.held = { ...tasks[2], state: undefined };
    assert.equal(run("statusOfTask(held)"), "needs_you", "a held merge waits on whoever holds it");
    sandbox.boss = { ...tasks[10], state: undefined };
    assert.equal(run("statusOfTask(boss)"), "waiting");
    // A plan whose start waits on the owner is listed once, not for each of its steps.
    const waits = (w) => ({ paused: { waits: [w] } });
    sandbox.planWaits = [
      { id: 20, status: "waiting", plan: 12, step: "a", target: "ada", started_ms: 30, ...waits({ wait: "plan 3", text: "Waiting for plan 3", blocked: true }) },
      { id: 21, status: "waiting", plan: 12, step: "b", target: "bob", started_ms: 30, ...waits({ wait: "plan 3", text: "Waiting for plan 3", blocked: true }) },
      { id: 22, status: "waiting", plan: 13, step: "a", target: "ada", started_ms: 40, ...waits({ wait: "plan 4", text: "Waiting for plan 4, which changes app.rs", files: ["app.rs"] }) },
      { id: 23, status: "waiting", plan: 14, step: "a", target: "ada", started_ms: 50, ...waits({ wait: "plan 5", text: "Waiting for plan 5" }) },
    ];
    assert.deepEqual(JSON.parse(run("JSON.stringify(needsYouItems(planWaits, [], null))")).map((i) => [i.key, i.where, i.why, i.go.kind, i.go.id]), [
      ["plan:12", "Waiting to start", "Its start waits for you: Waiting for plan 3", "plan", 12],
      ["plan:13", "Waiting to start", "Its start waits on an overlap with other work: Waiting for plan 4, which changes app.rs", "plan", 13],
    ]);
  },

  strip() {
    const strip = $("#needs-you");
    const status = $("#needs-you-status");
    const draw = (t, a) => {
      run("state").tasks = t;
      run("state").approvals = a;
      run("renderNeedsYou()");
    };
    assert.ok(strip.hidden, "hidden until something waits on you");
    // The Inbox has been read, with nothing waiting: this draw sets what the strip had.
    run("inboxState").info = { on: true, requests: [] };
    draw(tasks, []);
    assert.ok(!strip.hidden);
    assert.equal(words($("#needs-you-h")), "4 need you");
    assert.equal(status.textContent, "", "the first draw announces nothing");
    const rows = strip.querySelectorAll("li.needs-you-item");
    assert.equal(rows.length, 4);
    assert.equal($("#needs-you-fold").children.length, 0, "nothing to fold");
    for (const chip of strip.querySelectorAll(".status")) assert.equal(chip.getAttribute("data-status"), "needs_you");
    assert.equal(strip.querySelectorAll(".status").length, 4, "each row has its Needs you chip");
    assert.ok(!words(strip).includes("Failed"), "nothing in it reads as failed");
    const step = strip.querySelector('[data-needs-you="task:1"]');
    assert.deepEqual([...step.children].map(words),
      ["Needs you", "Step review of plan 7", "On ada:app", "Since at 900", "Waits for a person: 2 unresolved conversations"]);
    // No dismiss: its only buttons go to what waits.
    for (const button of strip.querySelectorAll("button")) assert.ok(button.matches(".needs-you-what"), words(button));
    assert.equal(strip.querySelector(".card-head"), null, "no card head: layout.js gives it no collapse button");

    // Its button goes to the step in Tasks, the approval's card, or the request in the Inbox.
    run(`paneLayout = layoutToggleCard(paneLayout, "tasks")`);
    step.querySelector("button").click();
    assert.deepEqual(shown.pop(), ["step", 1]);
    assert.ok(!run("paneLayout").cards.includes("tasks"), "a collapsed Tasks card is opened");
    run("needsYouGo({ kind: 'plan', id: 12 })");
    assert.deepEqual(shown.pop(), ["reveal", "plan:12"]);
    draw(tasks, approvals);
    assert.equal(words($("#needs-you-h")), "6 need you");
    assert.equal(status.textContent, "Needs you now: Approve acme/app#7 for bob?; Sign off plan 9.");
    const card = run(`el("li", { class: "task approval", "data-approval": "41", tabindex: "-1" }, "Approve")`);
    $("#approvals-list").append(card);
    run(`paneLayout = layoutToggleCard(paneLayout, "approvals")`);
    strip.querySelector('[data-needs-you="approval:41"] button').click();
    assert.equal(sandbox.document.activeElement, card, "the approval's card is focused");
    assert.ok(!run("paneLayout").cards.includes("approvals"), "its card is opened");

    // Past five, the rest fold under "N more".
    run("inboxState").available = true;
    run("inboxState").info = inbox.info;
    run("inboxState").runs = inbox.runs;
    draw(tasks, approvals);
    assert.equal(words($("#needs-you-h")), "9 need you");
    assert.equal($("#needs-you-list").children.length, 5);
    const more = $("#needs-you-fold").querySelector("details.needs-you-more");
    assert.equal(words(more.querySelector("summary")), "4 more");
    assert.equal(more.querySelectorAll("li.needs-you-item").length, 4);
    assert.equal(status.textContent, "Needs you now: Approve the release; Passkey review; Draft a reply.");
    // Its request is selected and shown, though it waited for "N new – show" or the toolbar's
    // filters hid it.
    run(`inboxState.seen = new Set(["r1", "r5"])`);
    let filtered = true;
    Object.assign(sandbox, {
      paneSectionShow: (name, requests) => run("inboxSorted")(filtered ? requests.filter((r) => r.id !== "r6") : requests),
      paneSectionsBars: new Map([["inbox", { clear: () => { filtered = false; } }]]),
    });
    more.querySelector('[data-needs-you="inbox:r6"] button').click();
    assert.equal(run("inboxState.selected"), "r6");
    assert.ok(!filtered, "the filters that hid it are cleared");
    assert.ok($('#inbox-list [data-request="r6"]'), "its row is drawn");
    assert.equal(sandbox.document.activeElement, $('#inbox-panel [data-row="r6"]'), "its row is focused");
    delete sandbox.paneSectionShow;
    delete sandbox.paneSectionsBars;
    run("inboxSelect(null)");

    // A row stays until it is resolved: drawn again, nothing changes and nothing is said again.
    status.textContent = "";
    draw(tasks, approvals);
    assert.equal(words($("#needs-you-h")), "9 need you");
    assert.equal(status.textContent, "");

    // Answered, the approvals leave it, through the approvals panel's own drawing.
    run("state").approvals = [];
    run("renderApprovals()");
    assert.equal(words($("#needs-you-h")), "7 need you");
    assert.equal(status.textContent, "No longer needs you: Approve acme/app#7 for bob?; Sign off plan 9.");
    assert.equal(strip.querySelector('[data-needs-you="approval:41"]'), null);

    // With the last resolved, the strip hides, and its status says so.
    run("inboxState").info = { on: true, requests: [] };
    run("inboxState").runs = [];
    draw([], []);
    assert.ok(strip.hidden);
    assert.match(status.textContent, /^No longer needs you: /);
    assert.ok(!status.closest("[hidden]"), "the status line is outside the hidden strip, so it is heard");
  },

  async announce() {
    const status = $("#needs-you-status");
    const answers = {};
    // The approvals' cards' note boxes (ui/md-preview.js) aren't what is tested here.
    sandbox.mdPreview = { attach: (note) => ({ box: note }) };
    sandbox.api = async (url) => {
      if (!(url in answers)) throw new Error(`unexpected request ${url}`);
      return answers[url];
    };
    // A reload: the tasks and approvals are read first, the Inbox not yet. Nothing is said.
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    run("renderNeedsYou()");
    assert.equal(words($("#needs-you-h")), "1 needs you");
    assert.equal(status.textContent, "", "nothing is said before the Inbox is read");
    // The Inbox is read after the tasks: its 116 requests waited already, so none is said.
    const waiting = Array.from({ length: 116 }, (_, i) => ({
      id: `w${i}`, state: "waiting", ask: "review_request", headline: `Review ${i}`, asked_ms: 1000 + i,
    }));
    Object.assign(answers, {
      "/api/inbox": { on: true, requests: waiting },
      "/api/inbox/runs": { runs: [] },
      "/api/inbox/follows": { follows: [] },
    });
    await run("loadInbox({ live: true })");
    assert.equal(words($("#needs-you-h")), "117 need you");
    assert.equal(status.textContent, "", "what waited when the page loaded isn't announced");
    // One new sign-off is said alone.
    const signOff = { id: 50, from: "ada", title: "Sign off plan 21", text: "", plan_signoff: true, asked_ms: 5000 };
    run("state").approvals = [signOff];
    run("renderApprovals()");
    assert.equal(status.textContent, "Needs you now: Sign off plan 21.");
    // Ten arriving together: three named, the rest counted.
    const ten = Array.from({ length: 10 }, (_, i) => ({
      id: 60 + i, from: "bob", title: `Approve ${i}`, text: "", asked_ms: 6000 + i,
    }));
    run("state").approvals = [signOff, ...ten];
    run("renderApprovals()");
    assert.equal(status.textContent, "Needs you now: Approve 0; Approve 1; Approve 2; and 7 more.");
    // The same for what leaves.
    run("state").approvals = [];
    run("renderApprovals()");
    assert.equal(status.textContent, "No longer needs you: Sign off plan 21; Approve 0; Approve 1; and 8 more.");
    // Four entering and four leaving at once: each names three and counts one.
    run("state").approvals = ten.slice(0, 4);
    run("renderApprovals()");
    run("state").approvals = ten.slice(4, 8);
    run("renderApprovals()");
    assert.equal(status.textContent,
      "Needs you now: Approve 4; Approve 5; Approve 6; and 1 more. No longer needs you: Approve 0; Approve 1; Approve 2; and 1 more.");
  },

  async unread() {
    const status = $("#needs-you-status");
    let inboxFails = true;
    const waiting = Array.from({ length: 4 }, (_, i) => ({
      id: `w${i}`, state: "waiting", ask: "mention", headline: `Mention ${i}`, asked_ms: 1000 + i,
    }));
    sandbox.api = async (url) => {
      if (inboxFails) throw Object.assign(new Error("agent busy"), { status: 500 });
      if (url === "/api/inbox") return { on: true, requests: waiting };
      if (url === "/api/inbox/runs") return { runs: [] };
      return { follows: [] };
    };
    // Before GET /api/state, nothing is read: no baseline, though the Inbox failed.
    await run("loadInbox({ live: true })");
    assert.equal(status.textContent, "");
    // The tasks and approvals read while the Inbox can't be: that draw sets the baseline.
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    run("renderNeedsYou()");
    assert.equal(status.textContent, "", "the first draw with everything readable read says nothing");
    // From then on, what enters is said...
    run("state").tasks = [tasks[0], tasks[1]];
    run("renderNeedsYou()");
    assert.equal(status.textContent, "Needs you now: Step ship of plan 7.");
    // ...but the Inbox read at last joins it unsaid: its requests waited already.
    inboxFails = false;
    await run("loadInbox({ live: true })");
    assert.equal(words($("#needs-you-h")), "6 need you");
    assert.equal(status.textContent, "", "the Inbox's requests read late aren't announced");
    // And a new request after it is.
    waiting.push({ id: "w9", state: "waiting", ask: "mention", headline: "Mention 9", asked_ms: 2000 });
    await run("loadInbox({ live: true })");
    assert.equal(status.textContent, "Needs you now: Mention 9.");
  },

  async unavailable() {
    const status = $("#needs-you-status");
    sandbox.api = async () => {
      throw Object.assign(new Error("no Inbox here"), { status: 403 });
    };
    // A digital worker's agent has no Inbox: once it says so and the tasks are read, that draw
    // sets the baseline and says nothing.
    await run("loadInbox({ live: true })");
    assert.equal(run("inboxState").available, false);
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    run("renderNeedsYou()");
    assert.equal(status.textContent, "", "the first draw says nothing");
    run("state").tasks = [tasks[0], tasks[1]];
    run("renderNeedsYou()");
    assert.equal(status.textContent, "Needs you now: Step ship of plan 7.");
  },

  async paused() {
    const status = $("#needs-you-status");
    // Tasks' own drawing draws the strip; the rest of it isn't what is tested here.
    Object.assign(sandbox, { renderTasks: () => run("renderNeedsYou()"), syncAskTurns: () => {} });
    sandbox.mdPreview = { attach: (note) => ({ box: note }) };
    run("inboxState").info = { on: true, requests: [] };
    run("inboxState").runsRead = true;
    // Live updates paused before GET /api/state answers: as loadState takes it, its tasks wait
    // for Resume and its approvals are drawn. Nothing is said, and the Inbox read sets nothing.
    run("setLivePaused(true)");
    run("liveHold({ part: 'tasks', snapshot: true, tasks: [fixtures.tasks[0], fixtures.tasks[1]], count: 2 })");
    run("state").approvals = [];
    run("renderApprovals()");
    run("renderNeedsYou()");
    assert.equal(status.textContent, "");
    // Resumed, the tasks that waited when the page loaded are drawn, not announced.
    run("setLivePaused(false)");
    assert.equal(words($("#needs-you-h")), "2 need you");
    assert.equal(status.textContent, "", "what waited before Resume isn't announced as new");
    // What enters after it is.
    run("state").tasks = [tasks[0], tasks[1], tasks[3]];
    run("renderNeedsYou()");
    assert.equal(status.textContent, "Needs you now: Task 4.");
  },

  async runs() {
    const status = $("#needs-you-status");
    let runsFail = true;
    const requests = [{ id: "s1", state: "triaged", headline: "Approve the release", asked_ms: 600 }];
    const runs = [{ request: "s1", proposals: [{ acted: { status: "asking", at: 1 } }] }];
    sandbox.api = async (url) => {
      if (url === "/api/inbox") return { on: true, requests };
      if (url === "/api/inbox/runs") {
        if (runsFail) throw Object.assign(new Error("agent busy"), { status: 500 });
        return { runs };
      }
      return { follows: [] };
    };
    // The Inbox is read but its handlers' runs aren't: the request's sign-off isn't known yet.
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    await run("loadInbox({ live: true })");
    assert.equal(words($("#needs-you-h")), "1 needs you");
    assert.equal(status.textContent, "");
    // The runs read at last: the sign-off waited already, so it joins unsaid.
    runsFail = false;
    await run("loadInbox({ live: true })");
    assert.equal(words($("#needs-you-h")), "2 need you");
    assert.equal(status.textContent, "", "a sign-off read late with its runs isn't announced");
    // A practice draft new after it is.
    requests.push({ id: "s2", state: "triaged", headline: "Draft a reply", asked_ms: 700 });
    runs.push({ request: "s2", proposals: [{ acted: { status: "practice", at: 2 } }] });
    await run("loadInbox({ live: true })");
    assert.equal(status.textContent, "Needs you now: Draft a reply.");
  },

  collapsed() {
    const strip = $("#needs-you");
    const status = $("#needs-you-status");
    const count = $("#tasks-pane-needs-you");
    const draw = (t, a) => {
      run("state").tasks = t;
      run("state").approvals = a;
      run("renderNeedsYou()");
    };
    // Whether `node` shows and is heard as ui/app.css lays the page out: nothing that holds it
    // is hidden, and of a collapsed pane only its head shows.
    const shows = (node) => {
      for (let n = node; n instanceof Element; n = n.parentNode) {
        if (n.hasAttribute("hidden")) return false;
        const pane = n.parentNode;
        if (pane instanceof Element && pane.hasAttribute("data-collapsed") && pane.matches(".pane") && !n.matches(".pane-head")) return false;
      }
      return true;
    };
    // The tasks pane collapsed, as ui/layout.js's applyLayout marks it, and its count's button
    // wired as init() wires it.
    run(`paneLayout = layoutToggle(paneLayout, "right")`);
    $("#tasks-pane").setAttribute("data-collapsed", "");
    count.addEventListener("click", sandbox.needsYouShowPane);
    assert.ok(count.hidden, "no count while nothing waits on you");

    run("inboxState").info = { on: true, requests: [] };
    draw(tasks, []);
    assert.equal(status.textContent, "", "the first draw announces nothing");
    assert.ok(!shows(strip), "the strip is hidden with the pane's content");
    assert.ok(count.closest(".pane-head") && shows(count), "the pane's head shows the count");
    assert.equal(words($("#tasks-pane-needs-you-count")), "4 need you");

    // A new item, the pane still collapsed: its status line says so, and is heard.
    draw(tasks, [approvals[1]]);
    assert.equal(status.textContent, "Needs you now: Approve acme/app#7 for bob?.");
    assert.ok(shows(status), "the status line isn't hidden with the collapsed pane");
    assert.equal(status.closest(".pane"), null, "it is outside the panes, heard whichever pane's tab shows");
    assert.equal(status.getAttribute("role"), "status");
    assert.equal(words($("#tasks-pane-needs-you-count")), "5 need you");

    // The count is a button the keyboard reaches, named by all it says and what it does.
    assert.equal(count.localName, "button");
    assert.equal(count.getAttribute("type"), "button");
    assert.equal(count.getAttribute("tabindex"), null);
    assert.equal(count.getAttribute("aria-label"), null, "its name is its words");
    assert.equal(words(count), "5 need you: show them");
    count.click();
    assert.ok(!run("paneLayout").right.collapsed, "it expands the pane");
    assert.equal(sandbox.document.activeElement, $("#needs-you-h"), "the strip's heading is focused");
    assert.equal($("#needs-you-h").getAttribute("tabindex"), "-1");

    // With the last resolved, the count goes too, and its leaving is said.
    draw([], []);
    assert.ok(count.hidden);
    assert.match(status.textContent, /^No longer needs you: /);
  },
};

const section = process.argv[2];
if (!sections[section]) {
  console.error(`unknown section ${section}: one of ${Object.keys(sections).join(", ")}`);
  process.exit(2);
}
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
