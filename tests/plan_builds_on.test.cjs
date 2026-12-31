// Cases for a plan that builds on an earlier run's work (base=RUN:STEP, typed or written by
// Build on it…) in Tasks (#2534), run by tests/ui.rs: the run's card says "Continued in plan N"
// with that plan's state and a link, the plan's card says which run it builds on, linked back,
// and while it goes on, Resume… and Try again on the run's card ask first. The cards are drawn
// by app.js's own renderTasks with resume.js and plan-family.js, on the small fake page of
// tests/fake-page.cjs (as tests/plan_family.test.cjs has them); each step's `shape.base` is
// what GET /api/state answers for it (src/ui/kept_tasks.rs tests it).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    requests.push({ method: options.method ?? "GET", path: p, body: options.body });
    return { ok: true, status: 200, statusText: "", json: async () => ({ plan: 50, run: "r50", steps: {} }) };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [] },
  autoResumeEnabled: true,
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  icon: () => null, ICONS: {}, openRun: () => {},
  stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  renderSquads: () => {}, loadBadge: () => null, setTimeout, clearTimeout, console,
  renderMergeCard() {}, loadRuns: async () => {}, renderPlanExplain() {}, schedulePlanCheck() {},
});
for (const file of ["resume.js", "plan-family.js", "task-clear.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
sandbox.taskGroupsDraw = undefined;
const F = vm.runInContext("({ planFamilies, planFamilyContinued, planFamilyBuildsOn, planContinuedBy, planGoesOn })", sandbox);
mount(index, "section", 'aria-labelledby="tasks-h"');
mount(index, "dialog", 'id="confirm-dialog"');
mount(index, "dialog", 'id="run-dialog"');
mount(index, "textarea", 'id="composer-input"');
$("#composer-input").setSelectionRange = () => {};

// ---------- plans ----------
const going = (status) => status === "running" || status === "waiting";
const step = (id, plan, name, status, more = {}) => ({
  id, plan, step: name, status, provider: "copilot", target: "local", prompt: `step ${name}`,
  started_ms: 1000 + id, finished_ms: going(status) ? undefined : 2000 + id, ...more,
});
// Plan 10 stopped with its review b failed; its run is r10.
const stopped = () => [step(11, 10, "a", "done", { run: "r10" }), step(12, 10, "b", "failed", { run: "r10" })];

const list = $("#task-list");
const card = (plan) => list.querySelector(`[data-plan="${plan}"]`);
const head = (plan) => card(plan).children.find((c) => c.className === "plan-head");
const links = (plan, start) => head(plan).querySelectorAll("a").filter((a) => a.textContent.startsWith(start))
  .map((a) => [a.textContent, a.getAttribute("href")]);
const buildsOn = (plan) => card(plan).children.find((c) => c.className === "task-meta plan-builds-on");
const resumeButton = (plan) => head(plan).querySelectorAll("button").find((b) => b.textContent === "Resume…");
const tryAgain = (task) => list.querySelector(`[data-task="${task}"]`).querySelectorAll("button")
  .find((b) => b.textContent === "Try again");

function show(tasks, runs = [{ id: "r10" }]) {
  Object.assign(sandbox.state, { tasks, runs, runLinks: [], autoResumes: [] });
  sandbox.renderTasks();
  // A closed plan's steps are drawn as its Steps list opens (#3184): these cases read them.
  for (const steps of list.querySelectorAll("details.plan-steps")) steps.drawSteps?.();
}

/** Clicks `button` while plan `plan` builds on run r10: the confirm dialog asks first; `ok`
 * answers it. Returns the requests the click made. */
async function clickAsked(button, plan, ok) {
  const before = requests.length;
  const dialog = $("#confirm-dialog");
  const clicking = fire(button, "click");
  assert.ok(dialog.open, "it asks first");
  assert.equal($("#confirm-h").textContent, "Resume run r10?");
  assert.match($("#confirm-body").textContent, new RegExp(`^Plan ${plan} is running from run r10's work\\..*Plan ${plan} and what it has done stay as they are\\.$`));
  dialog.returnValue = ok ? "ok" : "";
  dialog.close();
  await clicking;
  return requests.slice(before);
}

/** A plan `plan` with one step "fix" that starts from `base`, as its task's shape says. */
const building = (plan, base, status = "running", more = {}) =>
  [step(plan + 1, plan, "fix", status, { shape: { base }, ...(going(status) ? {} : { run: `r${plan}` }), ...more })];

// ---------- a plan started with base= ----------
async function baseCases() {
  show([...stopped(), ...building(40, "r10:b")]);
  assert.deepEqual(list.children.map((c) => c.getAttribute("data-plan")).sort(), ["10", "40"], "each has its card");
  // The run's card: where its work goes on, with that plan's state, linked.
  assert.deepEqual(links(10, "Continued in"), [["Continued in plan 40 · running", "#plan-40"]]);
  // The plan's card: the run it builds on, linked back.
  assert.deepEqual(buildsOn(40).querySelectorAll("a").map((a) => [a.textContent, a.getAttribute("href")]),
    [["Builds on plan 10's run", "#plan-10"]]);
  assert.equal(buildsOn(10), undefined, "plan 10 builds on nothing");
  let clicked = await fire(head(10).querySelector('a[href="#plan-40"]'), "click");
  assert.ok(clicked.defaultPrevented);
  assert.equal(document.activeElement, card(40));
  clicked = await fire(buildsOn(40).querySelector("a"), "click");
  assert.equal(document.activeElement, card(10));

  // While plan 40 runs, Resume… and Try again ask first; refused, nothing is sent.
  assert.deepEqual(await clickAsked(resumeButton(10), 40, false), []);
  assert.deepEqual(await clickAsked(tryAgain(12), 40, false), []);
  // Accepted, Try again resumes the run as before.
  assert.deepEqual((await clickAsked(tryAgain(12), 40, true)).map((r) => `${r.method} ${r.path}`),
    ["POST /api/runs/r10/resume"]);

  // Plan 40 ended: the run's card says so, and Try again no longer asks.
  show([...stopped(), ...building(40, "r10:b", "done")], [{ id: "r10" }, { id: "r40" }]);
  assert.deepEqual(links(10, "Continued in"), [["Continued in plan 40 · done", "#plan-40"]]);
  const before = requests.length;
  await fire(tryAgain(12), "click");
  assert.ok(!$("#confirm-dialog").open, "nothing to ask");
  assert.equal(requests.length, before + 1);

  // A run inside a family (plan 10 resumed as plan 20): plan 20's card, inside plan 10's, says
  // where it goes on; a resume of plan 40 (plan 50) is the same continuation, named once, with
  // its family's newest run's state.
  const resumed = [
    step(21, 20, "a", "done", { run: "r20", resumes: "r10" }), step(22, 20, "b", "failed", { run: "r20", resumes: "r10" })];
  const tasks = [...stopped(), ...resumed, ...building(40, "r20:b", "failed"),
    ...building(50, "r20:b", "running", { resumes: "r40" })];
  const plans = F.planFamilies(tasks, [{ id: "r20", resumes: "r10" }]);
  assert.deepEqual(JSON.parse(JSON.stringify(F.planFamilyContinued(plans.get(20), plans))),
    [{ plan: 40, run: null, text: "Continued in plan 40 · running", going: true }]);
  assert.deepEqual([...plans.get(10).continuedIn], []);
  assert.deepEqual(JSON.parse(JSON.stringify(F.planFamilyBuildsOn(plans.get(40)))),
    [{ plan: 20, run: null, text: "Builds on plan 20's run" }]);
  assert.deepEqual([...F.planFamilyBuildsOn(plans.get(50))], [], "its resume goes on from plan 40");
  // Plans 40 and 60 both build on stopped run r10, and 40 ended: its work goes on in plan 60,
  // which runs.
  const two = F.planFamilies([...stopped(), ...building(40, "r10:b", "failed"), ...building(60, "r10:b")], []);
  assert.equal(F.planGoesOn(two.get(10), two, {}).text, "Its work goes on in plan 60");
  assert.equal(F.planContinuedBy(tasks, "r20"), 50);
  assert.equal(F.planContinuedBy(tasks, "r10"), null);
  show(tasks, [{ id: "r10", resumed_by: ["r20"] }, { id: "r20", resumes: "r10" }, { id: "r40", resumed_by: ["r50"] }]);
  assert.ok(card(10).querySelector('.plan-children [data-plan="20"]'));
  assert.deepEqual(links(20, "Continued in"), [["Continued in plan 40 · running", "#plan-40"]]);
  assert.deepEqual(links(10, "Continued in"), []);

  // The run's plan was cleared: the plan's card names the run itself, opening it.
  show(building(40, "r10:b"), []);
  assert.deepEqual(buildsOn(40).querySelectorAll("a").map((a) => [a.textContent, a.getAttribute("href")]),
    [["Builds on run r10", "#run-r10"]]);
}

// ---------- a plan started with Build on it… ----------
async function buildOnItCases() {
  // The run's dialog offers Build on it… for step b's work; it writes the plan's line.
  sandbox.renderRunPulls("r10", [{ step: "b", peer: "local", folder: "app", branch: "proofkin/b", commit: "abc", title: "b" }]);
  const build = $("#run-pulls").querySelectorAll("button").find((b) => b.textContent === "Build on it…");
  await fire(build, "click");
  const line = $("#composer-input").value;
  assert.equal(line, "next @local:app base=r10:b What to do");
  // Run, its step's task has the base the agent parsed from that line (plan.rs's base=).
  const base = /(?:^|\s)base=(\S+)/.exec(line)[1];
  show([...stopped(), ...building(60, base)]);
  assert.deepEqual(links(10, "Continued in"), [["Continued in plan 60 · running", "#plan-60"]]);
  assert.deepEqual(buildsOn(60).querySelectorAll("a").map((a) => a.textContent), ["Builds on plan 10's run"]);
  assert.deepEqual(await clickAsked(resumeButton(10), 60, false), []);
}

// ---------- Clear finished ----------
function clearCases() {
  // Plan 10's family ended cancelled, and plan 40 builds on its run: Clear finished keeps the
  // family, and the bar says why; once plan 40 ends, the family goes with it.
  const C = vm.runInContext("({ taskClearFinished, taskClearKept })", sandbox);
  const ended = [step(11, 10, "a", "done", { run: "r10" }), step(12, 10, "b", "cancelled", { run: "r10" }),
    step(71, 70, "x", "done", { run: "r70" })];
  const running = [...ended, ...building(40, "r10:b")];
  assert.deepEqual([...C.taskClearFinished(running).map((i) => i.key)], ["plan:70"]);
  assert.deepEqual([...C.taskClearKept(running)], ["Plan 10 is continued in plan 40: it stays while that plan runs."]);
  const done = [...ended, ...building(40, "r10:b", "done")];
  assert.deepEqual([...C.taskClearFinished(done).map((i) => i.key)], ["plan:10", "plan:70", "plan:40"]);
  assert.deepEqual([...C.taskClearKept(done)], []);
}

(async () => {
  await baseCases();
  await buildOnItCases();
  clearCases();
  assert.deepEqual(toasts.filter((t) => t.startsWith("error")), []);
  console.log("ok: a plan built on a run's work, with base= or Build on it…, shows on the run's card as Continued in plan N, links back to it, Resume… and Try again ask first while it runs, and Clear finished keeps the run's family until it ends");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
