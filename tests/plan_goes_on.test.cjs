// Cases for a stopped plan's card when its work goes on in another plan (#2785), run by
// tests/ui.rs: the cards as the page draws them (app.js's renderTasks and planNode, with
// ui/plan-family.js) on the small fake page of tests/fake-page.cjs. The section to run is the
// first argument: "goes-on", a stopped plan that a later plan resumed or superseded leads with
// that plan, and how it stopped is history under it; "nowhere", a stopped plan whose work goes
// on nowhere says how it stopped, as before; "unneeded", a failed plan whose issue a later
// plan fixed says it is no longer needed, leaves Needs you, and Resume… asks first, while one
// with an issue still to do says which and stays in Needs you.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  fetch: async () => assert.fail("no request was expected"),
  toast: () => {},
  state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [], runSuperseded: [], mergeFreeze: null },
  autoResumeEnabled: true,
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  icon: () => null, ICONS: {}, openRun: () => {},
  stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  renderSquads: () => {}, loadBadge: () => null, setTimeout, clearTimeout, console,
  renderMergeCard() {},
});
for (const file of ["resume.js", "plan-family.js", "task-clear.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
sandbox.taskGroupsDraw = undefined;
mount(index, "section", 'aria-labelledby="tasks-h"');
mount(index, "dialog", 'id="confirm-dialog"');

const going = (status) => status === "running" || status === "waiting";
const step = (id, plan, name, status, more = {}) => ({
  id, plan, step: name, status, provider: "copilot", target: "local", prompt: `step ${name}`,
  started_ms: 1000 + id, finished_ms: going(status) ? undefined : 2000 + id, ...more,
});
const CANCELLED = "Cancelled by you.";
const PULL = "https://github.com/acme/app/pull/9";

const list = $("#task-list");
const card = (plan) => list.querySelector(`[data-plan="${plan}"]`);
/** The card's own lines, in the order it shows them (not those of the runs nested in it). */
const lines = (plan) => card(plan).children.filter((c) => c.localName === "p");
const lead = (plan) => card(plan).children.find((c) => c.localName === "p" && /\bplan-goes-on\b/.test(c.className));
const summary = (plan) => card(plan).children.find((c) => c.localName === "p" && c.className === "task-meta");
const why = (plan) => card(plan).children.find((c) => c.localName === "p" && /\btask-why\b/.test(c.className));

function show(fixture) {
  Object.assign(sandbox.state, { runs: [], runLinks: [], autoResumes: [], runSuperseded: [], ...fixture });
  sandbox.renderTasks();
}

/** Its work goes on elsewhere: the card leads with where, linked, and "Cancelled by you." is
 * only history under it. */
function goesOnCases() {
  // Plan 10's step b was cancelled, and its run resumed as plan 20, where b runs now.
  show({
    tasks: [
      step(11, 10, "a", "done", { run: "r10" }), step(12, 10, "b", "cancelled", { run: "r10", output: CANCELLED }),
      step(21, 20, "a", "done", { resumes: "r10" }), step(22, 20, "b", "running", { resumes: "r10" }),
    ],
    runs: [{ id: "r10", resumed_by: ["r20"] }],
    runLinks: [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] }],
  });
  const resumed = lead(10);
  assert.ok(resumed, "the card says where its work goes on");
  assert.equal(lines(10)[0], resumed, "it leads the card");
  assert.ok(lines(10).indexOf(summary(10)) > 0);
  assert.equal(resumed.textContent, "Its work goes on in plan 20 · b runs there on local");
  assert.equal(resumed.querySelector("a").textContent, "Its work goes on in plan 20");
  assert.equal(resumed.querySelector("a").getAttribute("href"), "#plan-20");
  assert.equal(why(10).textContent, "Earlier, b was cancelled by you at T2012.");
  assert.ok(!lines(10).some((p) => p.textContent.includes(CANCELLED)), "no Cancelled by you. line");
  // Its chip says where the step goes on, with no dot of its own, and goes there.
  const chip = card(10).querySelector(".plan-graph").querySelectorAll(".step-chip").find((c) => c.textContent.startsWith("b "));
  assert.match(chip.className, /\bresumed\b/);
  assert.equal(chip.textContent, "b local in plan 20");
  assert.equal(chip.getAttribute("aria-label"), "b, local, in plan 20: Resumed in plan 20. Go to plan 20");

  // Checks needn't mention the pull request. Both the outer card and the resumed
  // plan's own chip still name it, even with the steps closed.
  const ship = step(4271, 4269, "ship", "running", {
    pull_request: true, card: { continuing_pull: { number: 4170, url: "https://github.com/acme/app/pull/4170" } },
    target: "belton-devbox2:app", peer: "belton-devbox2", progress: { text: "running check clippy (2 of 3)" },
  });
  sandbox.openPlans.set(4269, false);
  show({
    tasks: [step(4104, 4102, "ship", "failed", { run: "original" }),
      step(4270, 4269, "docs", "running", { resumes: "original" }), { ...ship, resumes: "original" }],
    runs: [{ id: "original" }],
    runLinks: [{ id: "again", resumes: "original", automatic: { try_number: 1, tries: 3 } }],
  });
  assert.equal(lead(4102).textContent, "Its work goes on in plan 4269 · ship (#4170) runs there on belton-devbox2");
  assert.ok(card(4269).querySelectorAll(".step-chip").some((chip) => chip.textContent.startsWith("ship (#4170) ")));
  // While ship itself waits, here for the peer holding its branch, its pull request is still named.
  const resumedWith = (...steps) => show({
    tasks: [step(4104, 4102, "ship", "failed", { run: "original" }), ...steps],
    runs: [{ id: "original" }],
    runLinks: [{ id: "again", resumes: "original", automatic: { try_number: 1, tries: 3 } }],
  });
  const docs = step(4270, 4269, "docs", "running", { resumes: "original" });
  const waitingShip = { ...ship, resumes: "original", status: "waiting", progress: { waiting: "holder", text: "waiting" } };
  resumedWith(docs, waitingShip);
  assert.equal(lead(4102).textContent, "Its work goes on in plan 4269 · docs runs there on local · pull request #4170");
  resumedWith(waitingShip);
  assert.equal(lead(4102).textContent, "Its work goes on in plan 4269 · pull request #4170");
  // Two steps on one pull request name it once.
  resumedWith({ ...ship, resumes: "original" }, { ...waitingShip, id: 4272, step: "again" });
  assert.equal(lead(4102).textContent, "Its work goes on in plan 4269 · ship (#4170) runs there on belton-devbox2");
  show({ tasks: [{ ...ship, pull: { number: 4171, url: "https://github.com/acme/app/pull/4171" } }] });
  const standalone = card(4269).querySelector(".step-chip");
  assert.match(standalone.textContent, /^ship \(#4171\) /);
  assert.match(standalone.getAttribute("aria-label"), /^ship \(#4171\),/);

  // Plan 40's step was cancelled, and plan 41, a new plan on its issue, did the work and
  // merged pull request #9: the tracker says plan 41 superseded plan 40's run.
  const superseded = [{ id: "r40", by: { run: "r41", plan: 41, pulls: [{ number: 9, url: PULL }] } }];
  const plan40 = [step(41, 40, "fix", "cancelled", { run: "r40", output: "Cancelled by you: a new plan does it" })];
  show({
    tasks: [...plan40, step(51, 41, "fix", "done", { run: "r41" }), step(52, 41, "ship", "done", { run: "r41" })],
    runs: [{ id: "r40" }, { id: "r41" }],
    runSuperseded: superseded,
  });
  const done = lead(40);
  assert.equal(lines(40)[0], done);
  assert.equal(done.textContent, "Its work was done in plan 41 · pull request #9");
  const [to, pull] = done.querySelectorAll("a");
  assert.equal(to.getAttribute("href"), "#plan-41");
  assert.equal(pull.getAttribute("href"), PULL);
  assert.equal(why(40).textContent, "Earlier, fix was cancelled by you at T2041: a new plan does it");
  assert.ok(!lines(40).some((p) => p.textContent.startsWith("Cancelled by you")));
  assert.equal(lead(41), undefined, "the plan that did the work goes on nowhere else");

  // Plan 41 was cleared from Tasks: the link opens its run.
  show({ tasks: plan40, runs: [{ id: "r40" }], runSuperseded: superseded });
  assert.equal(lead(40).querySelector("a").getAttribute("href"), "#run-r41");
}

/** Its work goes on nowhere: the card says how it stopped, and nothing leads it. */
function nowhereCases() {
  show({
    tasks: [step(61, 60, "a", "done", { run: "r60" }), step(62, 60, "b", "cancelled", { run: "r60", output: CANCELLED })],
    runs: [{ id: "r60" }],
    runSuperseded: [{ id: "r99", by: { run: "r98", plan: 98, pulls: [] } }],
  });
  assert.equal(lead(60), undefined);
  assert.equal(lines(60)[0], summary(60));
  assert.equal(why(60).textContent, CANCELLED);

  // A plan that failed, with no plan after it, says nothing of one either.
  show({ tasks: [step(71, 70, "a", "failed", { run: "r70" })], runs: [{ id: "r70" }] });
  assert.equal(lead(70), undefined);
  assert.equal(why(70), undefined);
}

/** A failed run whose issue a later plan's pull request fixed is no longer needed: its card
 * says so with the issue, the plan and its pull request, it leaves Needs you, and Resume…
 * asks first. */
async function unneededCases() {
  const ISSUE = "https://github.com/acme/app/issues/2698";
  const FIX = "https://github.com/acme/app/pull/2707";
  const failed = [step(81, 80, "fix", "failed", { run: "r80" })];
  const fixed = [step(91, 90, "fix", "done", { run: "r90" }), step(92, 90, "ship", "done", { run: "r90" })];
  const superseded = [{
    id: "r80", by: { run: "r90", plan: 90, pulls: [{ number: 2707, url: FIX }] }, issues: [{ number: 2698, url: ISSUE }],
  }];
  // With no later plan, it needs its owner.
  show({ tasks: failed, runs: [{ id: "r80" }] });
  assert.equal(lead(80), undefined);
  assert.equal(sandbox.taskGroupOf(failed), "needs");

  show({ tasks: [...failed, ...fixed], runs: [{ id: "r80" }, { id: "r90" }], runSuperseded: superseded });
  const line = lead(80);
  assert.equal(lines(80)[0], line, "it leads the card");
  assert.equal(line.textContent, "No longer needed: #2698 fixed by plan 90 (#2707)");
  assert.deepEqual(line.querySelectorAll("a").map((a) => a.getAttribute("href")), [ISSUE, "#plan-90", FIX]);
  assert.equal(sandbox.taskGroupOf(failed), "failed", "it leaves Needs you for Failed (#4602)");

  // Resume… asks first, naming the plan that did the work; Cancel resumes nothing.
  const resume = card(80).querySelectorAll("button").find((b) => b.textContent === "Resume…");
  const dialog = $("#confirm-dialog");
  const clicking = fire(resume, "click");
  assert.ok(dialog.open, "it asks first");
  assert.equal($("#confirm-h").textContent, "Resume run r80?");
  assert.match($("#confirm-body").textContent,
    /^It is no longer needed: Plan 90 did its work on #2698, merging pull request #2707\. Resuming run r80 does/);
  dialog.returnValue = "";
  dialog.close();
  await clicking;

  // Plan 90 finished #2698 but not #2699, which run r80 also worked on (#2975): the card says
  // which issue it finished and which is still to do, the run still needs its owner, and
  // Resume… doesn't ask first.
  const ISSUE2 = "https://github.com/acme/app/issues/2699";
  const partly = [{ ...superseded[0], left: [{ number: 2699, url: ISSUE2 }] }];
  show({ tasks: [...failed, ...fixed], runs: [{ id: "r80" }, { id: "r90" }], runSuperseded: partly });
  const partial = lead(80);
  assert.equal(lines(80)[0], partial, "it leads the card");
  assert.equal(partial.textContent, "#2698 finished by plan 90 (#2707); still to do: #2699");
  assert.deepEqual(partial.querySelectorAll("a").map((a) => a.getAttribute("href")), [ISSUE, "#plan-90", FIX, ISSUE2]);
  assert.equal(sandbox.taskGroupOf(failed), "needs", "it still needs you");
  assert.equal(sandbox.planSupersededBy("r80"), null, "Resume… doesn't ask first");

  // Plan 90 finished #2698 and another plan #2697 (#2975): each issue is said with who
  // finished it, plan 90's pull request linked only with its own.
  const ISSUE0 = "https://github.com/acme/app/issues/2697";
  const shared = [{ ...partly[0], others: [{ number: 2697, url: ISSUE0 }] }];
  show({ tasks: [...failed, ...fixed], runs: [{ id: "r80" }, { id: "r90" }], runSuperseded: shared });
  assert.equal(lead(80).textContent,
    "#2698 finished by plan 90 (#2707); #2697 by another plan; still to do: #2699");
  const whole = [{ ...shared[0], left: [] }];
  show({ tasks: [...failed, ...fixed], runs: [{ id: "r80" }, { id: "r90" }], runSuperseded: whole });
  assert.equal(lead(80).textContent, "No longer needed: #2698 fixed by plan 90 (#2707); #2697 by another plan");
  assert.deepEqual(lead(80).querySelectorAll("a").map((a) => a.getAttribute("href")), [ISSUE, "#plan-90", FIX, ISSUE0]);
  const again = card(80).querySelectorAll("button").find((b) => b.textContent === "Resume…");
  const asking = fire(again, "click");
  assert.match($("#confirm-body").textContent,
    /^It is no longer needed: Plan 90 did its work on #2698, merging pull request #2707, and another plan on #2697\. /);
  dialog.returnValue = "";
  dialog.close();
  await asking;
}

const section = process.argv[2];
const sections = { "goes-on": goesOnCases, nowhere: nowhereCases, unneeded: unneededCases };
assert.ok(sections[section], `a section: ${Object.keys(sections).join(", ")}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
