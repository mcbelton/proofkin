// Cases for a plan and the runs that resume it, shown as one family in Tasks (ui/plan-family.js),
// run by tests/ui.rs: the pure helpers, then the cards as the page draws them (app.js's own
// renderTasks, planNode and taskNode, resume.js's resumeOffer and Resume…, on the small fake
// page of tests/fake-page.cjs), with the agent's answers to POST /api/runs/ID/resume played by
// a fake fetch. Clearing by family is in tests/task_clear.test.cjs.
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
let answer = () => assert.fail("no request was expected");
let gate = Promise.resolve();
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body };
    requests.push(request);
    await gate;
    const { status = 200, body } = answer(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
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
  renderMergeCard() {},
});
for (const file of ["resume.js", "plan-family.js", "task-clear.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
// A link to a card goes through task-groups.js's taskGroupsReveal; the list itself is drawn
// newest first, without the groups (tests/task_groups.test.cjs has those).
sandbox.taskGroupsDraw = undefined;
const F = vm.runInContext(`({ planFamilies, planFamilyMembers, planFamilyNewest, planFamilyTitle,
  planFamilySummary, planFamilyResume, planFamilyStatus })`, sandbox);
mount(index, "section", 'aria-labelledby="tasks-h"');
mount(index, "dialog", 'id="cancel-plan-dialog"');

// ---------- a plan, the run that resumed it, and the run that resumed that one ----------
const going = (status) => status === "running" || status === "waiting";
const step = (id, plan, name, status, more = {}) => ({
  id, plan, step: name, status, provider: "copilot", target: "local", prompt: `step ${name}`,
  started_ms: 1000 + id, finished_ms: going(status) ? undefined : 2000 + id, ...more,
});
// Plan 10 stopped with b failed; the boss resumed it as plan 20 (try 1 of 2), which stopped
// too; the owner resumed that as plan 30, still running b.
const first = () => [step(11, 10, "a", "done", { run: "r10" }), step(12, 10, "b", "failed", { run: "r10" })];
const second = (b = "failed") => [
  step(21, 20, "a", "done", { run: "r20", resumes: "r10" }), step(22, 20, "b", b, { run: "r20", resumes: "r10" })];
const third = (b = "running") => [
  step(31, 30, "a", "done", { resumes: "r20", ...(going(b) ? {} : { run: "r30" }) }),
  step(32, 30, "b", b, { resumes: "r20", ...(going(b) ? {} : { run: "r30" }) })];
const automatic = { try_number: 1, tries: 2 };
const oneResume = {
  tasks: [...first(), ...second()],
  runs: [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] }],
  runLinks: [{ id: "r20", resumes: "r10", automatic }, { id: "r10", resumed_by: ["r20"] }],
};
const twoResumes = {
  tasks: [...first(), ...second(), ...third()],
  runs: [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] },
    { id: "r30", resumes: "r20", plan: 30, step_outcomes: {} }],
  runLinks: [{ id: "r30", resumes: "r20" }, { id: "r20", resumes: "r10", resumed_by: ["r30"], automatic },
    { id: "r10", resumed_by: ["r20"] }],
};
const pending = { run: "r20", due_unix: 1700, try_number: 2, tries: 2, reason: "b stopped on worker: the provider is unavailable" };

// ---------- the helpers ----------
function helperCases() {
  const plans = F.planFamilies(twoResumes.tasks, twoResumes.runLinks);
  const shape = (id) => {
    const p = plans.get(id);
    return JSON.parse(JSON.stringify({ run: p.run, resumes: p.resumes, parent: p.parent, children: p.children, root: p.root, how: p.how }));
  };
  assert.deepEqual(shape(10), { run: "r10", resumes: null, parent: null, children: [20], root: 10, how: null });
  assert.deepEqual(shape(20), { run: "r20", resumes: "r10", parent: 10, children: [30], root: 10, how: "automatic" });
  // Still going, it has no saved run on its steps: its link names the run it resumes.
  assert.deepEqual(shape(30), { run: null, resumes: "r20", parent: 20, children: [], root: 10, how: "manual" });
  assert.deepEqual([...F.planFamilyMembers(plans, 10)], [10, 20, 30]);
  assert.equal(F.planFamilyNewest(plans, 10).id, 30);
  assert.equal(F.planFamilyTitle(plans.get(20)), "Resumed automatically · try 1 of 2 · plan 20 · resumes plan 10");
  assert.equal(F.planFamilyTitle(plans.get(30)), "Resumed manually · plan 30 · resumes plan 20");
  assert.equal(F.planFamilyTitle({ ...plans.get(30), how: null }), "Resumed · plan 30 · resumes plan 20");
  assert.equal(F.planFamilySummary(plans, 10), "b running · 1 of 2 steps done in plan 30");
  // A failed step a later run took up shows resumed; the newest run's own failure doesn't.
  assert.equal(F.planFamilyStatus(plans.get(10).steps[1], plans.get(10)), "resumed");
  assert.equal(F.planFamilyStatus(plans.get(10).steps[0], plans.get(10)), "done");
  const ended = F.planFamilies([...first(), ...second()]);
  assert.equal(F.planFamilyStatus(ended.get(20).steps[1], ended.get(20)), "failed");
  // A resume whose plan was cleared starts its own family.
  const alone = F.planFamilies(second(), oneResume.runLinks);
  assert.equal(alone.get(20).root, 20);
  assert.equal(alone.get(20).parent, null);

  // Resume…: an earlier run says where it was resumed, running or done, and offers nothing;
  // the newest offers it once it stopped, with its pending automatic resume.
  const offer = (runId, more = {}) => ({ runId, offer: true, ...more });
  const st = (p, o, waiting = [], on = true) => JSON.parse(JSON.stringify(F.planFamilyResume(p, plans, o, waiting, on)));
  assert.deepEqual(st(plans.get(20), offer("r20", { offer: false })),
    { resumedIn: { plan: 30, run: null, text: "Resumed in plan 30" }, offer: false, pending: null, autoOff: false });
  assert.deepEqual(st(plans.get(10), offer("r10", { offer: false })).resumedIn, { plan: 20, run: "r20", text: "Resumed in plan 20" });
  const newest = F.planFamilies(oneResume.tasks, oneResume.runLinks).get(20);
  assert.deepEqual(st(newest, offer("r20"), [pending]), { resumedIn: null, offer: true, pending, autoOff: false });
  assert.deepEqual(st(newest, offer("r20"), [], false), { resumedIn: null, offer: true, pending: null, autoOff: true });
  // Still going: nothing to say yet.
  assert.deepEqual(st(plans.get(30), offer(null, { offer: false })), { resumedIn: null, offer: false, pending: null, autoOff: false });
}

// ---------- the cards ----------
const list = $("#task-list");
const card = (plan) => list.querySelector(`[data-plan="${plan}"]`);
const head = (plan) => card(plan).children.find((c) => c.className === "plan-head");
const title = (plan) => head(plan).querySelector(".task-title").textContent;
const line = (plan) => card(plan).children.find((c) => c.localName === "p" && c.className === "task-meta").textContent;
const resumeButtons = (plan) => head(plan).querySelectorAll("button").filter((b) => b.textContent === "Resume…");
const resumedLinks = (plan) => head(plan).querySelectorAll("a").filter((a) => a.textContent.startsWith("Resumed in"));
const chip = (plan, name) => card(plan).querySelector(".plan-graph").querySelectorAll(".step-chip")
  .find((b) => b.querySelector(".mono").textContent === name);
/// Text as axe's label-content-name-mismatch check compares a control's name with what it
/// shows (WCAG 2.5.3): lowercase, without the punctuation it leaves out, its spaces single.
const axeWords = (text) => String(text ?? "").toLowerCase()
  .replace(/[\u2000-\u206F\u2E00-\u2E7F\\'!"#$%&£¢¥§€()*+,\-.\/:;<=>?@\[\]^_`{|}~±]/g, "")
  .replace(/\s+/g, " ").trim();

function show(fixture, more = {}) {
  Object.assign(sandbox.state, { autoResumes: [], ...fixture, ...more });
  sandbox.renderTasks();
  // A closed plan's steps are drawn as its Steps list opens (#3184): these cases read them.
  for (const steps of list.querySelectorAll("details.plan-steps")) steps.drawSteps?.();
}

async function cardCases() {
  const why = "Cancelled by you: replaced by plan 1942";
  show({ tasks: [step(11, 10, "build", "cancelled", { output: why }), step(12, 1942, "new", "running")], runs: [], runLinks: [] });
  assert.ok(card(10).children.some((n) => n.textContent === why && n.querySelector('a[href="#plan-1942"]')));
  assert.equal($("#task-11 .task-why").textContent, why);
  const cancel = head(1942).querySelector('button[aria-label="Cancel plan 1942"]');
  await fire(cancel, "click");
  assert.ok($("#cancel-plan-dialog").open);
  assert.match($("#cancel-plan-impact").textContent, /new on local/);
  $("#cancel-plan-dialog").close();
  assert.equal(requests.length, 0);

  // One plan that stopped: its card as before, titled with its plan ID, offering Resume….
  show({ tasks: first(), runs: [{ id: "r10" }], runLinks: [] });
  assert.equal(list.children.length, 1);
  assert.equal(title(10), "Plan 10 · started T1011");
  assert.equal(line(10), "1 failed · 1 done");
  assert.equal(resumeButtons(10).length, 1);
  assert.ok(!resumeButtons(10)[0].disabled);

  // One resume: inside its plan's card, titled with how it started.
  show(oneResume);
  assert.deepEqual(list.children.map((c) => c.getAttribute("data-plan")), ["10"], "one card for the family");
  const children = card(10).children.at(-1);
  assert.equal(children.localName, "ol");
  assert.equal(children.className, "plan-children");
  assert.ok(children.getAttribute("aria-label"));
  assert.equal(children.children[0], card(20));
  assert.equal(title(20), "Resumed automatically · try 1 of 2 · plan 20 · resumes plan 10");
  // The outer card sums up the newest run; its own bar is the newest run's.
  assert.equal(line(10), "b failed · 1 of 2 steps done in plan 20");
  const bar = card(10).querySelector(".plan-bar");
  assert.equal(bar.getAttribute("aria-valuetext"), "b failed · 1 of 2 steps done in plan 20");
  assert.equal(card(20).querySelector(".plan-bar"), null, "a resume has its words, not a second bar");
  assert.equal(line(20), "1 failed · 1 done");
  // The earlier run's failed step shows resumed, linking to the run that took it up.
  assert.match(chip(10, "b").className, /\bresumed\b/);
  assert.doesNotMatch(chip(10, "b").className, /\bfailed\b/);
  // Named with what it shows first, its step, where it ran and the plan it goes on in, then
  // how it stands; it goes to that plan (#2785).
  assert.equal(chip(10, "b").textContent, "b local in plan 20");
  assert.equal(chip(10, "b").getAttribute("aria-label"), "b, local, in plan 20: Resumed in plan 20. Go to plan 20");
  const stepCard = card(10).querySelector('[data-task="12"]');
  assert.equal(stepCard.querySelector(".status").className, "status resumed");
  const link = stepCard.querySelector('a[href="#plan-20"]');
  assert.equal(link.textContent, "plan 20");
  assert.equal(link.parentNode.textContent, "Resumed in plan 20");
  // The earlier run has no Resume…, only where it was resumed; the newest, stopped, offers it.
  assert.equal(resumeButtons(10).length, 0);
  assert.deepEqual(resumedLinks(10).map((a) => [a.textContent, a.getAttribute("href")]), [["Resumed in plan 20", "#plan-20"]]);
  assert.equal(resumeButtons(20).length, 1);
  assert.ok(!resumeButtons(20)[0].disabled);
  assert.equal(resumeButtons(20)[0].getAttribute("aria-label"), "Resume evidence run r20");
  // Automatic resumes off: the stopped card says so; on, with none pending, it says nothing.
  assert.equal(card(20).querySelector(".plan-auto"), null);
  sandbox.autoResumeEnabled = false;
  show(oneResume);
  assert.match(card(20).textContent, /Automatic resumes are turned off/);
  assert.doesNotMatch(card(10).children.filter((c) => c.className !== "plan-children").map((c) => c.textContent).join(""),
    /turned off/, "only the newest run says it");
  sandbox.autoResumeEnabled = true;

  // A pending automatic resume: when, which try and why, with Resume now.
  show(oneResume, { autoResumes: [pending] });
  const auto = card(20).querySelector(".plan-auto");
  assert.equal(auto.querySelector("p").textContent,
    "Resumes automatically at T1700000 (try 2 of 2): b stopped on worker: the provider is unavailable");
  const now = () => card(20).querySelector(".plan-auto button");
  assert.equal(now().textContent, "Resume now");
  assert.equal(now().getAttribute("type"), "button");
  assert.equal(document.getElementById(now().getAttribute("aria-describedby")), auto.querySelector("p"));
  assert.equal(auto.querySelector(".form-error").getAttribute("role"), "alert");
  assert.equal(card(10).querySelector(".plan-children").children.length, 1);

  // Two quick clicks make one request; meanwhile the button says so and is busy: aria-disabled,
  // never disabled, so that it keeps the focus (#2670).
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  answer = (r) => {
    assert.equal(r.method, "POST");
    assert.equal(r.path, "/api/runs/r20/resume");
    assert.deepEqual(JSON.parse(r.body), {});
    return { body: { plan: 30, run: "r30", steps: {} } };
  };
  const clicked = now();
  clicked.focus();
  const firstClick = fire(clicked, "click");
  assert.equal(now().textContent, "Resuming…");
  assert.equal(now().getAttribute("aria-disabled"), "true");
  assert.ok(!now().disabled);
  assert.equal(document.activeElement, now(), "the busy button keeps the focus");
  const again = [fire(clicked, "click"), fire(now(), "click")];
  open();
  await Promise.all([firstClick, ...again]);
  gate = Promise.resolve();
  assert.equal(requests.length, 1, "one resume");
  assert.match(toasts.at(-1), /^Resuming run r20 now in plan 30/);
  // The new run shows inside the family, as the agent's events say.
  show(twoResumes);
  assert.equal(card(20).querySelector(".plan-auto"), null);

  // A refusal shows by the button in the agent's words; it can be pressed again.
  show(oneResume, { autoResumes: [pending] });
  const refusal = "run r20 was already resumed in run r30";
  answer = () => ({ status: 409, body: { error: refusal } });
  await fire(now(), "click");
  assert.equal(requests.length, 2);
  assert.equal(card(20).querySelector(".plan-auto .form-error").textContent, refusal);
  assert.equal(now().textContent, "Resume now");
  assert.ok(!now().disabled);
  assert.equal(now().getAttribute("aria-disabled"), null);
  assert.equal(document.activeElement, now(), "focus stays on the button");

  // Two resumes: the second inside the first.
  show(twoResumes);
  assert.deepEqual(list.children.map((c) => c.getAttribute("data-plan")), ["10"]);
  assert.ok(list.querySelector('[data-plan="10"] .plan-children [data-plan="20"] .plan-children [data-plan="30"]'));
  assert.equal(title(30), "Resumed manually · plan 30 · resumes plan 20");
  assert.equal(line(10), "b running · 1 of 2 steps done in plan 30");
  // The Tab order follows the nesting: a run's own controls, then its resumes'.
  const buttons = list.querySelectorAll("button");
  const evidence = (plan) => buttons.indexOf(head(plan).querySelector('button[aria-label="Open the plan\'s evidence run"]'));
  assert.ok(evidence(10) < evidence(20), "the first run's controls come before its resume's");
  // While the second resume goes, the runs it goes on from link to where they were resumed;
  // none offers Resume…, or shows it disabled.
  assert.deepEqual(resumedLinks(20).map((a) => a.textContent), ["Resumed in plan 30"]);
  assert.deepEqual(resumedLinks(10).map((a) => a.textContent), ["Resumed in plan 20"]);
  assert.equal(resumeButtons(30).length, 0);
  assert.equal(list.querySelectorAll("button").filter((b) => b.textContent === "Resume…").length, 0);
  assert.match(chip(20, "b").className, /\bresumed\b/);
  // The running plan's Cancel plan is named with what it shows first, and its one step left has a
  // Move… of its own rather than the plan's Move to… (#5226); every
  // control of the family, its chips and its steps' actions too, has what it shows in its name
  // (WCAG 2.5.3).
  const renamed = head(30).querySelectorAll("button").filter((b) => ["Move to…", "Cancel plan"].includes(b.textContent));
  assert.deepEqual(renamed.map((b) => [b.textContent, b.getAttribute("aria-label")]), [
    ["Cancel plan", "Cancel plan 30"],
  ]);
  assert.equal(chip(30, "b").nextElementSibling.getAttribute("aria-label"), "Move to another peer or squad: step b");
  for (const b of list.querySelectorAll("button, a").filter((n) => axeWords(n.textContent))) {
    const name = b.getAttribute("aria-label") ?? b.textContent;
    assert.ok(axeWords(name).includes(axeWords(b.textContent)), `"${name}" has what it shows in it, "${b.textContent}"`);
  }

  // The newest run finished: the family says so; nothing is left to resume.
  show({ ...twoResumes, tasks: [...first(), ...second(), ...third("done")],
    runs: [{ id: "r30", resumes: "r20" }, ...twoResumes.runs.slice(0, 2)] });
  assert.equal(line(10), "2 of 2 steps done in plan 30");
  assert.deepEqual(resumedLinks(20).map((a) => a.textContent), ["Resumed in plan 30"]);
  assert.equal(list.querySelectorAll("button").filter((b) => b.textContent === "Resume…").length, 0);

  // A resume whose plan was cleared has its own card: its title names both plans, the one it
  // resumes as the saved runs say.
  show({ tasks: second(), runs: [{ id: "r20", resumes: "r10", plan: 20, resumes_plan: 10 }, { id: "r10", plan: 10 }],
    runLinks: oneResume.runLinks });
  assert.deepEqual(list.children.map((c) => c.getAttribute("data-plan")), ["20"]);
  assert.equal(title(20), "Plan 20 · resumes plan 10 · started T1021");
}

// ---------- #1310: a resumed run says where it goes on once ----------
// Plan 10 stopped and the owner resumed it as plan 20, whose b runs, then ends or stops.
async function resumedOnceCases() {
  const resuming = (b) => [
    step(21, 20, "a", "done", { resumes: "r10", ...(going(b) ? {} : { run: "r20" }) }),
    step(22, 20, "b", b, { resumes: "r10", ...(going(b) ? {} : { run: "r20" }) })];
  const fixture = (b) => ({
    tasks: [...first(), ...resuming(b)],
    runs: going(b) ? [{ id: "r10" }] : [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] }],
    runLinks: [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] }],
  });
  const allResume = () => list.querySelectorAll("button").filter((b) => b.textContent === "Resume…");
  for (const b of ["running", "done"]) {
    show(fixture(b));
    // One link on plan 10's title line, whether plan 20 runs or ended: no Resume…, disabled or
    // not, no "Resuming in", and no note to clear it with that run.
    assert.deepEqual(resumedLinks(10).map((a) => [a.textContent, a.getAttribute("href")]), [["Resumed in plan 20", "#plan-20"]], b);
    assert.equal(head(10).textContent.match(/Resum/g).length, 1, `${b}: "${head(10).textContent}"`);
    assert.doesNotMatch(head(10).textContent, /clear it with that run/i);
    assert.equal(head(10).querySelector(".task-clear-note"), null);
    assert.equal(allResume().length, 0, `${b}: nothing to resume`);
  }
  // The line under the title says the newest run's state.
  show(fixture("running"));
  assert.equal(line(10), "b running · 1 of 2 steps done in plan 20");
  // The link shows plan 20's card.
  const clicked = await fire(resumedLinks(10)[0], "click");
  assert.ok(clicked.defaultPrevented);
  assert.equal(document.activeElement, card(20));

  // Plan 20 stopped: its card offers Resume…, the only one; plan 10 still only links to it.
  show(fixture("failed"));
  assert.equal(line(10), "b failed · 1 of 2 steps done in plan 20");
  assert.deepEqual(allResume(), resumeButtons(20));
  assert.equal(allResume().length, 1);
  assert.ok(!resumeButtons(20)[0].disabled);
  assert.deepEqual(resumedLinks(10).map((a) => a.textContent), ["Resumed in plan 20"]);
  assert.equal(resumeButtons(10).length, 0);

  // Plan 20's card cleared, and the evidence runs not read yet (they are as their section comes
  // into view, #3182): the state's run links still say r10 was resumed, so plan 10 offers no
  // Resume… and its failed step no Try again.
  show({ tasks: first(), runs: [], runLinks: [{ id: "r20", resumes: "r10" }, { id: "r10", resumed_by: ["r20"] }] });
  assert.equal(allResume().length, 0, "a run its links say was resumed offers no Resume…");
  assert.ok(!card(10).querySelectorAll("button").some((b) => b.textContent === "Try again"), "nor Try again");
}

(async () => {
  helperCases();
  await cardCases();
  await resumedOnceCases();
  console.log("ok: a plan's resumes nest in its card, the family sums up its newest run, a resumed run links once to where it goes on, Resume… shows only where it can do something, and Resume now makes one resume");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
