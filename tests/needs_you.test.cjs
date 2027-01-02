// Cases for the Needs you strip (ui/app/27-needs-you.js, #2619), run by tests/ui.rs one section
// at a time in node: the tasks pane, with the strip, the approvals panel and the Inbox panel, and
// the strip's status line load from ui/index.html
// on the small fake page of tests/fake-page.cjs, with app.js's own functions
// (tests/app-loader.cjs), ui/layout.js and ui/inbox.js. Each prints "ok: <section>".
// - `items`: what the strip lists: approvals waiting for you, merge holds, merges left to you or
//   yours to make, pull request steps that need a person, plans whose start waits on you (once
//   each), and Inbox requests waiting for a sign-off or a draft's grade, the others waiting for
//   an answer counted in one item that opens the Inbox's page (#3523); a step's own sign-off
//   isn't listed twice, and what failed, timed out,
//   lost contact, ended, or was done elsewhere, ignored or snoozed isn't listed; sign-offs and
//   merges first, then questions, then grading, each oldest first;
// - `releases`: stage clocks and holds on live release cards, and their Needs you links; one its
//   owner stopped (#4742) keeps its card but needs no one;
// - `strip`: it is headed "N need you" and each row says what, where, why and since when, with
//   the Needs you chip only and no dismiss; past five the rest fold under "N more"; its status
//   line says what entered and left it; a row stays until it is resolved, and the strip hides
//   with the last; each row's button goes to its step or approval, or to its request's address on
//   the Inbox's page, where the request is shown and selected though it waited for "N new –
//   show" or the filters hid it;
// - `announce` (#3142): after a reload, nothing is said until tasks, approvals and the Inbox are
//   read, so 116 requests the agent counts aren't announced, but one more is; one new sign-off
//   is; an announcement names at most three items, then "and N more", for what enters and what
//   leaves;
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
//   expands the pane at the strip (#3142);
// - `line` (#3523): the Tasks pane holds one line for the Inbox, how many requests wait for the
//   owner as the agent counts them and Open the Inbox, and no Inbox list, which it never reads;
// - `lessons` (#3995): a lessons pull request whose repair waits for its owner to pick a worker
//   is listed as the state and its event bring it, unsaid if it waited in the first state, and a
//   repair round's progress reads nothing while Settings is closed; its button goes to its row
//   in Settings, focused once Settings read it; it goes once the wait ends.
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
mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "p", 'class="visually-hidden" id="needs-you-status"');

const lessonsState = ["let lessonsPulls;", "let lessonsPullsLoad", "let lessonsPullsError", "const lessonsActing",
  "const lessonsCheckErrors", "let lessonsRepairLimits"].map(statement);
const sandbox = Object.assign(loadApp({}, statement("const state"), ...lessonsState), {
  document, Node, HTMLElement: Element, console,
});
vm.runInContext(read("layout.js"), sandbox, { filename: "layout.js" });
vm.runInContext(read("markdown.js"), sandbox, { filename: "markdown.js" });
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
const run = (code) => vm.runInContext(code, sandbox);
/// What Needs you shows of the Inbox read again, as a live update reads it, and the strip drawn
/// at the frame that follows (#3184).
const readAsked = async () => {
  await run("loadInboxAsked()");
  run("flushRedraws()");
};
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
    pull: { number: 12 }, progress: { waiting: "merge" }, paused: { merge: { by: "you", at_ms: 300 } } },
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
  // Its merge is held, but not due: a sign-off holds it too (#4575).
  { id: 12, status: "running", state: "waiting", plan: 8, step: "dock", target: "ada", started_ms: 10,
    progress: { waiting: "merge" }, paused: { merge: { by: "you", at_ms: 200 } } },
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
      // Archived (#3523): its sign-off waits on no one.
      { id: "r8", state: "archived", headline: "Archived", asked_ms: 80 },
      { id: "r9", state: "done", headline: "Replied by mail", asked_ms: 90 },
    ],
  },
  runs: [
    { request: "r5", proposals: [{ acted: { status: "asking" } }] },
    { request: "r6", proposals: [{ acted: { status: "practice" } }] },
    { request: "r7", proposals: [{ acted: { status: "practice", graded: true } }, { acted: { status: "done" } }] },
    { request: "r2", proposals: [{ acted: { status: "asking" } }] },
    { request: "r3", proposals: [{ acted: { status: "asking" } }] },
    { request: "r8", proposals: [{ acted: { status: "asking" } }] },
    { request: "r9", proposals: [{ acted: { status: "asking" } }] },
  ],
};
sandbox.fixtures = { tasks, approvals, inbox };

const sections = {
  items() {
    const items = run("needsYouItems(fixtures.tasks, fixtures.approvals, fixtures.inbox)");
    assert.deepEqual([...items.map((i) => i.key)], [
      // Sign-offs and merges, oldest first...
      "approval:41", "approval:40", "task:3", "task:2", "inbox:r5",
      // ...then questions and what needs a person, the Inbox's waiting requests as one item...
      "task:4", "task:1", "inbox:waiting",
      // ...then grading.
      "inbox:r6",
    ]);
    const by = Object.fromEntries(items.map((i) => [i.key, i]));
    assert.deepEqual({ ...by["task:1"], go: { ...by["task:1"].go } }, {
      key: "task:1", rank: 1, what: "Step review of plan 7", where: "On ada:app",
      why: "Waits for a person: 2 unresolved conversations", since_ms: 900, go: { kind: "task", id: 1 },
    });
    assert.equal(by["task:3"].why, "Merge held: pull request #12 is ready to merge. Held by you: release the hold to merge it");
    assert.equal(by["task:3"].since_ms, 300, "a merge hold waits since it was held");
    assert.equal(by["task:2"].why, "The boss left its merge to you");
    assert.equal(by["task:4"].what, "Task 4");
    assert.match(by["task:4"].why, /didn't succeed/);
    assert.equal(by["approval:41"].where, "From bob");
    assert.equal(by["approval:41"].why, "bob asks you to approve its pull request with your GitHub account");
    assert.equal(by["approval:40"].why, "A plan waits for your sign-off");
    // The requests that wait for the owner's answer are listed on the Inbox's page (#3523): the
    // strip counts them in one item, which opens it. Without the agent's count, from the
    // requests read (r1, as r2 is snoozed)...
    assert.deepEqual({ ...by["inbox:waiting"], go: { ...by["inbox:waiting"].go } }, {
      key: "inbox:waiting", rank: 1, count: 1, what: "1 Inbox request", where: "In the Inbox",
      why: "It waits for your answer", since_ms: null, go: { kind: "inbox", id: null },
    });
    // ...and with it (state.inboxCounts.needs_you), as it counts them, less the sign-offs and
    // drafts listed for themselves.
    const counted = JSON.parse(run("JSON.stringify(needsYouItems([], [], fixtures.inbox, { needs_you: 7 }))"));
    assert.deepEqual(counted.map((i) => [i.key, i.what, i.count ?? 1]), [
      ["inbox:r5", "Approve the release", 1], ["inbox:waiting", "5 Inbox requests", 5], ["inbox:r6", "Draft a reply", 1],
    ]);
    assert.deepEqual(JSON.parse(run("JSON.stringify(needsYouItems([], [], fixtures.inbox, { needs_you: 2 }).map((i) => i.key))")),
      ["inbox:r5", "inbox:r6"], "nothing more waits than what is listed");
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
    const releases = [
      { folder: "app", repo: "acme/app", version: "1.2.4", plan_id: 42, held_ms: 90,
        hold: "Workflow windows on commit abc failed: failure" },
      { folder: "web", repo: "acme/web", stage: "checks" },
    ];
    const held = sandbox.needsYouItems([], [], null, null, releases);
    assert.equal(held.length, 1);
    assert.equal(held[0].what, "Release v1.2.4");
    assert.equal(held[0].where, "acme/app");
    assert.equal(held[0].why, releases[0].hold);
    assert.equal(held[0].since_ms, 90);
    assert.deepEqual({ ...held[0].go }, { kind: "release", id: "app" });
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
    ]);
    const work = { plan: 4269, task: 4271, step: "ship", resumes_plan: 4102, peer: "belton-devbox2",
      status: "running check clippy (2 of 3)", stuck: false };
    const overlap = { wait: "#4170", text: "Waiting for #4170 to merge: both change app.rs", files: ["app.rs"] };
    const waiting = (work) => ["a", "b"].map((step, i) => ({
      id: 4118 + i, plan: 4117, step, status: "waiting", ...waits({ ...overlap, work }),
    }));
    assert.equal(sandbox.needsYouItems(waiting(work), [], null).length, 0);
    for (const why of ["The step needs a person", "The step failed with no resume", "The owner needs to merge it", "Waiting for a sign-off"]) {
      const stuck = waiting({ ...work, stuck: true, why, status: why });
      const items = sandbox.needsYouItems(stuck, [], null);
      assert.equal(items.length, 1, "one entry for the waiting plan, not one per step");
      assert.equal(items[0].why, `${overlap.text}. ${why}`);
      assert.deepEqual({ ...items[0].go }, { kind: "plan", id: 4117 });
    }
  },

  // The Rust flow test passes its actual persisted cards after restarting at a failed check.
  async releaseHold() {
    const releases = JSON.parse(process.argv[3]);
    Object.assign(run("state"), { tasks: [], approvals: [], releases });
    run("renderNeedsYou()");
    assert.equal(words($("#needs-you-h")), "1 needs you");
    const row = $("#needs-you").querySelector('[data-needs-you="release:app"]');
    assert.match(words(row), /Release v1\.2\.4.*example\/app.*windows.*failed/);
    row.querySelector("button").click();
    assert.equal(document.activeElement, $("#release-flow-list").querySelector('[data-release="app"]'));
  },

  // The Rust flow test passes the cards of a release whose machine still has agents behind.
  async releaseAgents() {
    const releases = JSON.parse(process.argv[3]);
    Object.assign(run("state"), { tasks: [], approvals: [], releases });
    run("renderNeedsYou()");
    const rows = [...$("#release-flows").querySelectorAll(".release-agents li")].map(words);
    assert.equal(rows.length, 3);
    for (const [i, label] of ["away: Away – ", "busy: Busy – ", "held: On hold – "].entries()) {
      assert.ok(rows[i].startsWith(label) && rows[i].length > label.length, rows[i]);
    }
  },

  async releases() {
    const panel = $("#release-flows");
    assert.ok(panel?.hidden, "no card before setup");
    const app = { folder: "app", repo: "acme/app", version: null, stage: "trigger", entered_ms: 1000 };
    run("inboxState").info = { on: true, requests: [] };
    Object.assign(run("state"), { tasks: [], approvals: [], releases: [app] });
    run("renderNeedsYou()");
    assert.ok(!panel.hidden);
    assert.match(words(panel), /acme\/app.*[Tt]rigger/);
    assert.doesNotMatch(words(panel), /null|undefined/);
    const update = (releases) => {
      sandbox.applyEvent({ type: "release-flows", releases });
      run("flushRedraws()");
    };
    const checking = { ...app, version: "1.2.4", stage: "checks", entered_ms: 3000, plan_id: 42, run: "run-42",
      held_ms: 9000, hold: "Workflow windows on commit abc failed: failure" };
    update([{ ...app, folder: "web", repo: "acme/web" }, checking]);
    const card = panel.querySelector('[data-release="app"]');
    assert.match(words(card), /acme\/app.*v1\.2\.4.*Checks/);
    assert.ok(words(card).includes(checking.hold));
    sandbox.tickTimers(93000);
    assert.match(words(card), /1m 30s/, "stage time, not the shorter hold time");
    sandbox.tickTimers(123000);
    assert.match(words(card), /2m 0s/);
    const strip = $("#needs-you");
    assert.equal(words($("#needs-you-h")), "1 needs you");
    const row = strip.querySelector('[data-needs-you="release:app"]');
    assert.deepEqual([...row.children].map(words),
      ["Needs you", "Release v1.2.4", "acme/app", "Since at 9000", checking.hold]);
    assert.match(words($("#needs-you-status")), /Release v1\.2\.4/);
    run(`paneLayout = layoutToggleCard(paneLayout, "release-flows")`);
    row.querySelector("button").click();
    assert.ok(!run("paneLayout").cards.includes("release-flows"));
    assert.equal(document.activeElement, card);
    card.querySelector("button").click();
    assert.deepEqual(shown.pop(), ["reveal", "plan:42"]);
    card.querySelector("button").focus();
    update([{ ...checking, stage: "ready", entered_ms: 120000, hold: null, held_ms: null }]);
    sandbox.tickTimers(123000);
    assert.match(words(panel), /Ready.*3s/);
    assert.doesNotMatch(words(panel), /failure|acme\/web/);
    assert.ok(strip.hidden);
    assert.equal(document.activeElement, panel.querySelector("li button"), "the bump plan keeps focus");
    sandbox.taskGroupsReveal = (key, gone) => gone();
    sandbox.openRun = (id) => shown.push(["run", id]);
    document.activeElement.click();
    assert.deepEqual(shown.pop(), ["run", "run-42"], "a plan no longer in Tasks opens its evidence");
    // One its owner stopped (#4742) keeps its card, which says so, and waits on no one.
    const stop = "releases of acme/app are protected: its owner took the permission back";
    update([{ ...checking, enabled: false, hold: stop, held_ms: 130000 }]);
    assert.ok(words(panel).includes("Checks · stopped at 130000"), words(panel));
    assert.ok(words(panel).includes(stop));
    assert.doesNotMatch(words(panel), /Needs you|On hold|so far/);
    assert.ok(strip.hidden);
    // Released, it names the machine's agents still to upgrade, and why each waits.
    const agent = (name, state, why = null) => ({ name, state, why });
    const released = (list, more) => ({ ...app, version: "1.2.4", stage: "deployed", hold: null, held_ms: null,
      agents: { version: "1.2.4", list }, ...more });
    const list = [agent("ada", "busy", "it upgrades once it is idle"), agent("bob", "away", "not connected to the boss"),
      agent("cy", "on_hold", "it doesn't let the boss upgrade it"), agent("dee", "upgraded")];
    update([released(list)]);
    assert.deepEqual([...panel.querySelectorAll(".release-agents li")].map(words), [
      "ada: Busy – it upgrades once it is idle", "bob: Away – not connected to the boss",
      "cy: On hold – it doesn't let the boss upgrade it"]);
    assert.match(words(panel), /still to upgrade to v1\.2\.4.*Upgraded to v1\.2\.4: dee/);
    assert.ok(strip.hidden, "they wait on no one");
    update([released(list.map(({ name }) => agent(name, "upgraded")))]);
    assert.equal(panel.querySelectorAll(".release-agents li").length, 0);
    assert.match(words(panel), /Released.*Upgraded to v1\.2\.4: ada, bob, cy, dee/);
    // Turned off with one still behind, nothing was stopped, so there is no time to show.
    const off = "automatic releases are off, so the boss doesn't ask it";
    update([released([agent("ada", "not_asked", off)], { enabled: false })]);
    assert.ok(words(panel).includes("Released · automatic releases are off"), words(panel));
    assert.ok(words(panel).includes(`ada: Not asked yet – ${off}`));
    assert.doesNotMatch(words(panel), /stopped|null|undefined/);
    update([]);
    assert.ok(panel.hidden);
  },

  async strip() {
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
    assert.equal(status.textContent, "Needs you now: Approve the release; 1 Inbox request; Draft a reply.");
    // Its request opens on the Inbox's page (#3523), selected and shown, though it waited for
    // "N new – show" or the toolbar's filters hid it.
    run(`inboxState.seen = new Set(["r1", "r5"])`);
    let filtered = true;
    Object.assign(sandbox, {
      paneSectionShow: (name, requests) => run("inboxSorted")(filtered ? requests.filter((r) => r.id !== "r6") : requests),
      paneSectionsBars: new Map([["inbox", { clear: () => { filtered = false; } }]]),
    });
    sandbox.location = { hash: "" };
    more.querySelector('[data-needs-you="inbox:r6"] button').click();
    assert.equal(sandbox.location.hash, "#inbox/r6", "it goes to the request's address");
    run("inboxPageApply()");
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal($("#inbox-page").hidden, false, "the Inbox's page opens");
    assert.equal(run("inboxState.selected"), "r6");
    assert.ok(!filtered, "the filters that hid it are cleared");
    assert.ok($('#inbox-list [data-request="r6"]'), "its row is drawn");
    assert.equal(sandbox.document.activeElement, $('#inbox-panel [data-row="r6"]'), "its row is focused");
    // The item for the waiting requests opens the page with none selected.
    run("inboxSelect(null)");
    strip.querySelector('[data-needs-you="inbox:waiting"] button').click();
    assert.equal(sandbox.location.hash, "#inbox");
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
    // A reload: the tasks and approvals are read first, with the agent's count of the Inbox's
    // waiting requests (state.inboxCounts, #3523); what the handlers did not yet. Nothing is said.
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    run("state").inboxCounts = { needs_you: 116 };
    run("renderNeedsYou()");
    assert.equal(words($("#needs-you-h")), "117 need you");
    assert.equal(status.textContent, "", "nothing is said before the Inbox is read");
    // What the Inbox's handlers did is read after the tasks, the Inbox's page closed: its 116
    // requests waited already, so none is said, and its list isn't read.
    Object.assign(answers, { "/api/inbox/runs": { runs: [] } });
    await readAsked();
    assert.equal(run("inboxState.askedRead"), true);
    assert.equal(words($("#needs-you-h")), "117 need you");
    assert.equal(status.textContent, "", "what waited when the page loaded isn't announced");
    // One more waiting request is said, by the count.
    run("state").inboxCounts = { needs_you: 117 };
    run("renderNeedsYou()");
    assert.equal(status.textContent, "Needs you now: 117 Inbox requests.");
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
    sandbox.api = async (url) => {
      if (inboxFails) throw Object.assign(new Error("agent busy"), { status: 500 });
      if (url === "/api/inbox/runs") return { runs: [] };
      throw new Error(`unexpected request ${url}`);
    };
    // Before GET /api/state, nothing is read: no baseline, though the Inbox failed.
    await readAsked();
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
    run("state").inboxCounts = { needs_you: 4 };
    await readAsked();
    assert.equal(words($("#needs-you-h")), "6 need you");
    assert.equal(status.textContent, "", "the Inbox's requests read late aren't announced");
    // And a new request after it is.
    run("state").inboxCounts = { needs_you: 5 };
    await readAsked();
    assert.equal(status.textContent, "Needs you now: 5 Inbox requests.");
  },

  async unavailable() {
    const status = $("#needs-you-status");
    sandbox.api = async () => {
      throw Object.assign(new Error("no Inbox here"), { status: 403 });
    };
    // A digital worker's agent has no Inbox: once it says so and the tasks are read, that draw
    // sets the baseline and says nothing.
    await readAsked();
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
    // Tasks' own drawing draws the strip; the rest of it, and the peers' cards that Resume draws
    // too, aren't what is tested here.
    Object.assign(sandbox, { renderTasks: () => run("renderNeedsYou()"), renderPeers: () => {}, syncAskTurns: () => {} });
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
    run("flushRedraws()");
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
    const requests = {
      s1: { id: "s1", state: "triaged", headline: "Approve the release", asked_ms: 600, items: [], runs: [], follows: [] },
      s2: { id: "s2", state: "triaged", headline: "Draft a reply", asked_ms: 700, items: [], runs: [], follows: [] },
    };
    const runs = [{ request: "s1", proposals: [{ acted: { status: "asking", at: 1 } }] }];
    sandbox.api = async (url) => {
      if (url === "/api/inbox/runs") {
        if (runsFail) throw Object.assign(new Error("agent busy"), { status: 500 });
        return { runs };
      }
      const asked = /^\/api\/inbox\/requests\/(s\d)$/.exec(url);
      if (asked) return requests[asked[1]];
      throw new Error(`unexpected request ${url}`);
    };
    // The handlers' runs can't be read: the request's sign-off isn't known yet.
    run("state").tasks = [tasks[0]];
    run("state").approvals = [];
    await readAsked();
    assert.equal(words($("#needs-you-h")), "1 needs you");
    assert.equal(status.textContent, "");
    // The runs read at last: the sign-off waited already, so it joins unsaid, its request read
    // whole though the Inbox's page, closed, reads no list (#3523).
    runsFail = false;
    await readAsked();
    assert.equal(words($("#needs-you-h")), "2 need you");
    assert.equal(status.textContent, "", "a sign-off read late with its runs isn't announced");
    // A practice draft new after it is.
    runs.push({ request: "s2", proposals: [{ acted: { status: "practice", at: 2 } }] });
    await readAsked();
    assert.equal(status.textContent, "Needs you now: Draft a reply.");
  },

  async missing() {
    const requests = {
      s1: { id: "s1", state: "triaged", headline: "Approve the release", asked_ms: 600, items: [], runs: [], follows: [] },
      s2: { id: "s2", state: "triaged", headline: "Draft a reply", asked_ms: 700, items: [], runs: [], follows: [] },
    };
    const runs = [
      { request: "s1", proposals: [{ acted: { status: "asking", at: 1 } }] },
      { request: "s2", proposals: [{ acted: { status: "practice", at: 2 } }] },
    ];
    const missing = new Set();
    const busy = new Set();
    const asked = [];
    sandbox.api = async (url) => {
      if (url === "/api/inbox/runs") return { runs };
      const read = /^\/api\/inbox\/requests\/(s\d)$/.exec(url);
      if (!read) throw new Error(`unexpected request ${url}`);
      asked.push(read[1]);
      if (missing.has(read[1])) throw Object.assign(new Error("no such request"), { status: 404 });
      if (busy.has(read[1])) throw Object.assign(new Error("agent busy"), { status: 500 });
      return requests[read[1]];
    };
    const shown = () => [...run("needsYouInbox(inboxState, state.inboxCounts)")].filter((x) => x.r).map((x) => x.r.id);
    run("state").tasks = [];
    run("state").approvals = [];
    // The Inbox's page, open before and closed now, still holds both requests' summaries.
    run("inboxState").info = { on: true, requests: [requests.s1, requests.s2] };
    run("state").inboxCounts = { needs_you: 2 };
    await readAsked();
    assert.deepEqual(shown(), ["s1", "s2"]);
    // Deleted elsewhere (#3523): its read finds it gone, and it leaves Needs you, though the
    // page's summary of it stays.
    missing.add("s2");
    run("state").inboxCounts = { needs_you: 1 };
    await readAsked();
    assert.deepEqual(shown(), ["s1"]);
    // Brought back elsewhere: the count moves, it is read again, and shows again.
    missing.delete("s2");
    run("state").inboxCounts = { needs_you: 2 };
    await readAsked();
    assert.deepEqual(shown(), ["s1", "s2"]);
    // A read that fails for another reason is tried again at the next look, though nothing
    // changed; once all are read, none is read again until something changes.
    run("inboxState").info = { on: true, requests: [] };
    busy.add("s1");
    run("state").inboxCounts = { needs_you: 3 };
    await readAsked();
    assert.deepEqual(shown(), ["s2"]);
    busy.delete("s1");
    await readAsked();
    assert.deepEqual(shown(), ["s1", "s2"]);
    asked.length = 0;
    await readAsked();
    assert.deepEqual(asked, []);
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

  // The Tasks pane's one line for the Inbox (#3523): how many requests wait for the owner, as
  // the agent counts them (state.inboxCounts), and Open the Inbox. The pane holds no Inbox list,
  // and reads none: only what the handlers did, for the sign-offs Needs you lists.
  async line() {
    const line = $("#inbox-line");
    const visibleLine = () => [...line.children].filter((child) => !child.hidden).map(words).join(" ");
    const pane = $("#tasks-pane");
    const asked = [];
    sandbox.api = async (url) => {
      asked.push(url);
      if (url === "/api/inbox/runs") return { runs: [] };
      throw new Error(`unexpected request ${url}`);
    };
    assert.ok(pane.contains(line), "the line is in the Tasks pane");
    for (const id of ["inbox-panel", "inbox-list", "inbox-filter-host", "inbox-bulk", "inbox-ignored", "inbox-tallies"]) {
      assert.equal(pane.querySelector(`#${id}`), null, `the Tasks pane has no #${id}: the Inbox's page has it`);
    }
    const link = $("#inbox-line-open");
    assert.equal(words(link), "Open the Inbox");
    assert.equal(link.getAttribute("href"), "#inbox");
    assert.equal($("#tasks-pane-inbox").getAttribute("href"), "#inbox", "the pane's head opens it too");

    run("state").tasks = [];
    run("state").approvals = [];
    // Until the agent has counted, the line says nothing.
    run("renderNeedsYou()");
    assert.ok(line.hidden);
    // The agent's count: the line says it, and Needs you counts the same requests in one item.
    run("state").inboxCounts = { needs_you: 3 };
    await readAsked();
    assert.ok(!line.hidden);
    assert.equal(visibleLine(), "3 requests wait for you in the Inbox Open the Inbox");
    assert.equal(words($("#needs-you-h")), "3 need you");
    assert.deepEqual(asked, ["/api/inbox/runs"], "the pane reads no Inbox list for its line");
    // An Inbox event's counts change it; nothing more is read for it.
    run("state").inboxCounts = { needs_you: 1 };
    run("renderNeedsYou()");
    assert.equal(visibleLine(), "1 request waits for you in the Inbox Open the Inbox");
    // Off, even when nothing waits, is not an all clear (#3565). Past requests still count.
    run("state").inboxCounts = { on: false, needs_you: 0, last_checked_ms: 42000 };
    run("renderNeedsYou()");
    assert.ok(!line.hidden);
    assert.equal(visibleLine(), "The Inbox is off · Last checked at 42000 Turn it on for a repository Open the Inbox");
    assert.equal($("#inbox-line-enable").getAttribute("href"), "#settings/github");
    run("state").inboxCounts = { on: false, needs_you: 1, last_checked_ms: null };
    run("renderNeedsYou()");
    assert.equal(visibleLine(), "The Inbox is off · 1 request waits for you in the Inbox Turn it on for a repository Open the Inbox");
    run("state").inboxCounts = { on: true, needs_you: 0 };
    run("renderNeedsYou()");
    assert.equal(visibleLine(), "Nothing in the Inbox waits for you Open the Inbox");
    run("state").inboxCounts = { needs_you: 0, status_error: "settings unreadable" };
    run("renderNeedsYou()");
    assert.equal(visibleLine(), "Couldn't tell whether the Inbox is on: settings unreadable Open the Inbox");
    run("state").inboxCounts = { needs_you: null, inbox_error: "the store is busy" };
    run("renderNeedsYou()");
    assert.equal(visibleLine(), "The Inbox couldn't be counted: the store is busy Open the Inbox");
    assert.deepEqual(asked, ["/api/inbox/runs"]);
    // An agent with no Inbox (a digital worker's) shows no line.
    run("state").inboxCounts = { needs_you: 2 };
    run("inboxState").available = false;
    run("renderNeedsYou()");
    assert.ok(line.hidden);
  },

  async lessons() {
    const strip = $("#needs-you");
    const status = $("#needs-you-status");
    const entry = () => strip.querySelector('[data-needs-you="lessons:app#40"]');
    const confirmable = { name: "bo", folder: "app", eligible: false, confirm: true, said: "isn't yours" };
    const pull = {
      number: 40, url: "https://github.com/acme/app/pull/40", asking: false, repair_needed: true, waits_for_worker: true,
      waiting: "3 review threads open: none of your own workers can repair it by itself. Address now… runs one round on a worker you pick, such as bo, after you confirm",
    };
    const reads = [];
    sandbox.CSS = { escape: (s) => s };
    sandbox.api = async (url) => {
      reads.push(url);
      assert.equal(url, "/api/lessons/pulls");
      return {
        pulls: [{ name: "app", repository: "acme/app", merge: "ask", repairs: "automatic", workers: [confirmable], pull_request: pull }],
        repair: { rounds: 5, tries: 3 },
      };
    };
    const waits = [{ name: "app", repository: "acme/app", number: 40 }];
    const changed = (next) => {
      sandbox.applyEvent({ type: "lessons-need-you", lessons_need_you: next });
      run("flushRedraws()");
    };

    // What waited in the first state is in the strip unsaid.
    run("inboxState").info = { on: true, requests: [] };
    Object.assign(run("state"), { tasks: [], approvals: [], lessonsNeedYou: waits });
    run("renderNeedsYou()");
    assert.equal(words($("#needs-you-h")), "1 needs you");
    assert.deepEqual([...entry().children].map(words), ["Needs you", "Lessons pull request #40", "acme/app",
      "Its repair waits for you: Address now… runs one round on a worker you pick"]);
    assert.equal(status.textContent, "");

    // Its button goes to its row on Settings, which reads the list as its section shows: the
    // list's heading has the focus until the row is there.
    const listeners = [];
    sandbox.location = { hash: "" };
    sandbox.window = { addEventListener: (type, act, options) => listeners.push([type, act, options]) };
    let reading;
    sandbox.settingsRead = (key) => {
      assert.equal(key, "lessons");
      return (reading ??= run("loadLessonsPulls()"));
    };
    entry().querySelector("button").click();
    assert.equal(sandbox.location.hash, "#settings/github");
    assert.equal(listeners.length, 1);
    const [type, arrive, options] = listeners.pop();
    assert.deepEqual([type, options.once], ["hashchange", true]);
    mount(index, "section", 'class="card setting" aria-labelledby="setting-merge-h" data-setting="merge"');
    const row = () => $("#lessons-pulls").querySelector('[data-lessons-row="app"]');
    const arrived = arrive();
    assert.equal(document.activeElement, $("#lessons-pulls-h"));
    await arrived;
    assert.ok(row().querySelector("[data-repair-lessons]"), "the row has Address now…");
    assert.equal(document.activeElement, row());
    // The row keeps the focus as the list is drawn again; from Settings, the button goes at once.
    run("renderLessonsPulls()");
    assert.equal(document.activeElement, row());
    entry().querySelector("button").focus();
    entry().querySelector("button").click();
    assert.equal(document.activeElement, row());
    assert.equal(listeners.length, 0);
    // Focus moved on while Settings reads the list stays where it went.
    $("#lessons-pulls").replaceChildren();
    entry().querySelector("button").click();
    entry().querySelector("button").focus();
    run("renderLessonsPulls()");
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(document.activeElement, entry().querySelector("button"));

    // A round started: it no longer waits. With Settings closed, its progress reads nothing.
    reads.length = 0;
    changed([]);
    assert.ok(strip.hidden);
    assert.equal(status.textContent, "No longer needs you: Lessons pull request #40.");
    for (let i = 0; i < 3; i++) sandbox.applyEvent({ type: "lessons" });
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(reads, []);
    // The round left it as it was: it waits again, and is said now.
    changed(waits);
    assert.equal(status.textContent, "Needs you now: Lessons pull request #40.");
    // It merged or closed: the wait ended.
    changed([]);
    assert.ok(strip.hidden);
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
