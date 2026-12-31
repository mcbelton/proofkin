// What a plan's model steps run on and cost before it starts (#2269), run by tests/ui.rs in
// node on the fake page of tests/fake-page.cjs with app.js's own checkPlan
// (tests/app-loader.cjs): under the plan, after what the check found, the plan's total, then
// each model step's model, reasoning effort and premium requests, as the check says them. The
// Develop screen's plan request and the first stage's plan of New from an idea show them the
// same way, and a plan without model steps shows none.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount, newEvent } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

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
}), {
  api: async (url) => {
    assert.equal(url, "/api/plans/check");
    return JSON.parse(JSON.stringify(answer));
  },
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
const checkPlan = vm.runInContext("checkPlan", sandbox);

const estimate = {
  steps: [
    {
      step: "fix", provider: "copilot", model: "claude-opus-5.5", effort: "high", premium_requests: 15, attempts: 3,
      text: "fix: claude-opus-5.5, high reasoning: 15 premium requests, up to 45 in 3 attempts",
    },
    {
      step: "docs", provider: "copilot", model: "claude-sonnet-5.5", effort: "high", premium_requests: 1, attempts: 1,
      text: "docs: claude-sonnet-5.5, high reasoning: 1 premium request",
    },
  ],
  premium_requests: 16,
  most_premium_requests: 46,
  text: "In all: about 16 premium requests, up to 46 with every attempt",
};
const none = { steps: [], premium_requests: 0, most_premium_requests: 0, text: "" };
const warning = { step: "docs", error: false, message: "w2 is not connected" };
const lines = (box) => box.querySelectorAll("ul.plan-estimate li").map((li) => li.textContent);

(async () => {
  const box = $("#plan-problems");
  const text = "fix @w1:app model=claude-opus-5.5 verify=test attempts=3 Fix it\n"
    + "docs after fix @w2:app model=claude-sonnet-5.5 Update the docs";

  // Ready to run: the total, then a line per model step, after it.
  answer = { ok: true, problems: [], steps: 2, claims: 0, estimate };
  assert.equal(await checkPlan(text), true);
  assert.deepEqual(box.children.map((n) => `${n.localName}.${n.className}`),
    ["p.ok", "p.plan-estimate", "ul.plan-estimate"]);
  assert.equal(box.querySelector("p.plan-estimate").textContent, estimate.text);
  assert.deepEqual(lines(box), estimate.steps.map((s) => s.text));

  // With a warning: after the check's list, which keeps only what the check found.
  answer = { ok: true, problems: [warning], steps: 2, claims: 0, estimate };
  await checkPlan(text);
  assert.equal(box.querySelector("p").textContent, "Ready to run, with warnings:");
  assert.deepEqual(box.children.map((n) => n.localName), ["p", "ul", "p", "ul"]);
  assert.deepEqual(box.children[1].querySelectorAll("li").map((li) => li.className), ["warn"]);
  assert.deepEqual(lines(box), estimate.steps.map((s) => s.text));

  // A plan without model steps, or a check that says nothing of them, shows none.
  for (const est of [none, undefined]) {
    answer = { ok: true, problems: [], steps: 1, claims: 0, estimate: est };
    await checkPlan("ok approve @me Approve it");
    assert.equal(box.querySelectorAll(".plan-estimate").length, 0, box.textContent);
  }

  // The Develop screen's plan request, and the first stage's plan of New from an idea.
  vm.runInContext(read("develop.js"), sandbox, { filename: "develop.js" });
  vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
  const developBox = document.createElement("div");
  vm.runInContext("developState", sandbox).checks.set("req-1", { ok: true, problems: [warning], estimate });
  await vm.runInContext("developCheckNode", sandbox)("req-1", text, developBox);
  assert.equal(developBox.querySelector("p").textContent, "Its check found warnings:");
  assert.equal(developBox.querySelector("p.plan-estimate").textContent, estimate.text);
  assert.deepEqual(lines(developBox), estimate.steps.map((s) => s.text));
  mount(read("index.html"), "div", 'class="plan-problems" id="idea-preview-check"');
  vm.runInContext("ideaShowPlanCheck", sandbox)({ ok: true, problems: [], estimate });
  const ideaBox = $("#idea-preview-check");
  assert.equal(ideaBox.querySelector("p").textContent, "✓ Its check found no problems.");
  assert.equal(ideaBox.querySelector("p.plan-estimate").textContent, estimate.text);
  assert.deepEqual(lines(ideaBox), estimate.steps.map((s) => s.text));
  vm.runInContext("ideaShowPlanCheck", sandbox)({ error: "the agent can't be reached", estimate });
  assert.equal(ideaBox.querySelectorAll(".plan-estimate").length, 0);

  console.log("ok: the plan check shows each model step's model, effort and premium requests, and the plan's total");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
