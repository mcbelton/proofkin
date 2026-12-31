// The plan check's info notes, and a wait that names its files (#2034), run by tests/ui.rs in
// node on the fake page of tests/fake-page.cjs with app.js's own checkPlan and planWaitParts
// (tests/app-loader.cjs) and ui/plan-summary.js:
// - the overlaps only in shared docs, folded into one info note at the end of the check, show
//   under the plan as an info line after the warnings, collapsed to what it says until opened
//   to say why, with no fix; a check with only info notes says the plan is ready to run;
// - an overlap warning counts the files it shares, which fold under it, collapsed (#2739);
// - a wait's text, which names the files that make the plan wait, is what its card says and
//   what the tooltip of its wait: line's chip says.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
mount(read("index.html"), "textarea", 'id="composer-input"');
mount(read("index.html"), "div", 'id="plan-problems"');

let answer = null;
const sandbox = Object.assign(loadApp({
  document, Node, HTMLElement: Element, console, setTimeout, clearTimeout,
  Event: function Event(type) {
    return newEvent(type);
  },
}, "const waitRequests = new Map();", "const openOverlaps = new Set();"), {
  api: async (url) => {
    assert.equal(url, "/api/plans/check");
    return JSON.parse(JSON.stringify(answer));
  },
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
vm.runInContext(read("plan-summary.js"), sandbox, { filename: "plan-summary.js" });
const checkPlan = vm.runInContext("checkPlan", sandbox);
const planWaitParts = vm.runInContext("planWaitParts", sandbox);
const planSummary = vm.runInContext("planSummary", sandbox);

const warning = {
  step: null, code: "plan_overlap", error: false,
  message: "Shares 2 files with plan 1381 (Track runs in Azure Boards), 1 of them a shared doc, which "
    + "makes no wait: the plan conventions of proofkin (mcbelton/proofkin) make a plan "
    + "wait for the running plans and open pull requests that change the same files (wait: overlapping)",
  details: ["ui/app/70-live.js", "README.md (shared doc: makes no wait)"],
  fixes: [{ label: "Run after it", edits: [{ do: "add_header", header: "wait", value: "plan 1381" }] }],
};
const gist = "Like plans 1396, 1406, 1340, 1346 and 1411, it changes README.md, which is shared docs and "
  + "makes no plan wait";
const why = "updating a pull request's branch resolves conflicts there, as the plan conventions of "
  + "proofkin (mcbelton/proofkin) say (shared: README.md, CHANGELOG.md)";
const note = { step: null, code: "plan_overlap", error: false, info: true, message: `${gist}: ${why}` };

(async () => {
  const box = $("#plan-problems");
  const text = "fix @w1:proofkin Change ui/app/70-live.js and README.md";

  // The warning, then the one info note, collapsed, at the end of the list.
  answer = { ok: true, problems: [warning, note], steps: 1, claims: 0 };
  assert.equal(await checkPlan(text), true);
  assert.equal(box.hidden, false);
  assert.equal(box.querySelector("p").textContent, "Ready to run, with warnings:");
  const items = box.querySelectorAll("li").filter((li) => li.className !== "mono");
  assert.equal(items.length, 2, box.textContent);
  assert.equal(items[0].className, "warn");
  assert.ok(items[0].textContent.startsWith(`Warning: ${warning.message}`), items[0].textContent);
  // The warning counts the files it shares; they fold under it, collapsed (#2739).
  const shared = items[0].querySelector("details");
  assert.equal(shared.open, false, "the shared files are collapsed until opened");
  assert.equal(shared.querySelector("summary").textContent, "Shared files (2)");
  assert.deepEqual(shared.querySelectorAll("li").map((li) => li.textContent), warning.details);
  assert.equal(items[1].className, "info");
  const details = items[1].querySelector("details");
  assert.ok(details, "the info line folds");
  assert.equal(details.open, false, "collapsed until opened");
  assert.equal(details.querySelector("summary").textContent, `Info: ${gist}`);
  const said = details.querySelector("p");
  assert.equal(said.className, "muted small");
  assert.equal(said.textContent, why);
  assert.equal(items[1].querySelectorAll("button").length, 0, "an info note has no fix");
  assert.equal(items[1].parentNode, items[0].parentNode, "one list");

  // Only info notes: the plan is ready to run, and the note still shows.
  answer = { ok: true, problems: [note], steps: 1, claims: 0 };
  await checkPlan(text);
  assert.equal(box.querySelector("p").className, "ok");
  assert.equal(box.querySelector("p").textContent, "✓ Ready to run: 1 step, 0 claims");
  assert.equal(box.querySelectorAll("li.info").length, 1);

  // The wait's text names the files that make it wait: its card says it, and so does its
  // wait: line's chip as its tooltip.
  const waitText = "Waiting for plan 1381 (Track runs in Azure Boards) to finish and merge its pull "
    + "requests: both change ui/app/70-live.js";
  const parts = planWaitParts(1416, [{
    id: 10, step: "fix", plan: 1416, status: "waiting",
    paused: { waits: [{ wait: "plan 1381", text: waitText, files: ["ui/app/70-live.js"] }] },
  }]);
  assert.equal(parts.length, 1);
  assert.ok(parts[0].textContent.includes(`${waitText}.`), parts[0].textContent);
  const chips = planSummary.of([], { waits: [{ wait: "plan 1381", state: "waiting", text: waitText }] }).waits;
  assert.equal(chips.length, 1);
  assert.equal(chips[0].title, waitText);

  // The other screens that show the plan check, the Develop screen's plan request and the
  // first stage's plan of New from an idea, show its info notes the same way.
  const developBox = document.createElement("div");
  vm.runInContext(read("develop.js"), sandbox, { filename: "develop.js" });
  vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
  vm.runInContext("developState", sandbox).checks.set("req-1", { ok: true, problems: [warning, note] });
  await vm.runInContext("developCheckNode", sandbox)("req-1", text, developBox);
  assert.equal(developBox.querySelector("p").textContent, "Its check found warnings:");
  assert.deepEqual(developBox.querySelectorAll("li").map((li) => li.className), ["warn", "mono", "mono", "info"]);
  assert.equal(developBox.querySelector("li.info summary").textContent, `Info: ${gist}`);
  mount(read("index.html"), "div", 'class="plan-problems" id="idea-preview-check"');
  vm.runInContext("ideaShowPlanCheck", sandbox)({ ok: true, problems: [note] });
  const ideaBox = $("#idea-preview-check");
  assert.equal(ideaBox.querySelector("p").textContent, "✓ Its check found no problems.");
  assert.equal(ideaBox.querySelectorAll("li.info").length, 1);
  assert.equal(ideaBox.querySelector("details").open, false);

  console.log("ok: shared-docs overlaps fold into one collapsed info line; a wait names the files that make it wait");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
