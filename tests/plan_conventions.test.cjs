// The plan check's warnings where a plan written by hand departs from its folder's plan
// conventions, run by tests/ui.rs in node with the plan's text and what POST /api/plans/check
// answered for it on stdin ({ text, check }). On the fake page of tests/fake-page.cjs, with
// app.js's own checkPlan (tests/app-loader.cjs) and ui/plan-text.js, each shows under the
// plan's text box as a warning that ends with the convention it is about, with its fixes as
// buttons that change the plan and check it again.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
const { text, check } = JSON.parse(fs.readFileSync(0, "utf8"));

mount(index, "textarea", 'id="composer-input"');
mount(index, "div", 'id="plan-problems"');

// The plans checked, by their text; each check answers as the agent did.
const checked = [];
const sandbox = Object.assign(loadApp({
  document, Node, HTMLElement: Element, console,
  Event: function Event(type) {
    return newEvent(type);
  },
}), {
  api: async (url, options) => {
    assert.equal(url, "/api/plans/check");
    assert.equal(options.method, "POST");
    checked.push(JSON.parse(options.body).text);
    return JSON.parse(JSON.stringify(check));
  },
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
const checkPlan = vm.runInContext("checkPlan", sandbox);
const tick = () => new Promise((resolve) => setImmediate(resolve));

(async () => {
  const input = $("#composer-input");
  const box = $("#plan-problems");
  input.value = text;
  await checkPlan(text);
  assert.deepEqual(checked, [text]);
  assert.equal(box.hidden, false);

  // Each warning shows under the plan, ending with the convention it is about, with its fixes.
  const warnings = check.problems.filter((p) => p.code === "plan_conventions");
  assert.equal(warnings.length, 5, JSON.stringify(check.problems));
  const items = box.querySelectorAll("li");
  for (const p of warnings) {
    assert.equal(p.error, false);
    assert.match(p.message, /\((squad|checks|verify|steps): [^)]+\)$/);
    const head = `Warning${p.step ? ` (step ${p.step})` : ""}: ${p.message}`;
    const item = items.find((li) => li.textContent.startsWith(head));
    assert.ok(item, `${head} shows in ${box.textContent}`);
    assert.equal(item.className, "warn");
    assert.deepEqual(item.querySelectorAll("button").map((b) => b.textContent),
      (p.fixes ?? []).map((f) => f.label));
  }

  // Its fixes add the checks the step lacks and the checks: line, and check the plan again.
  const fix = async (label) => {
    const button = box.querySelectorAll("button").find((b) => b.textContent === label);
    assert.ok(button, `${label} in ${box.textContent}`);
    await fire(button, "click");
    await tick();
  };
  await fix("Add verify=lint");
  const added = "fix @w1:app verify=test,lint Change src/parser.rs\nship after fix pr @w1:app";
  assert.equal(input.value, added);
  assert.deepEqual(checked, [text, added]);
  await fix("Set checks: ci");
  assert.equal(input.value, `checks: ci\n${added}`);
  assert.deepEqual(checked, [text, added, `checks: ci\n${added}`]);

  // Run on #squad:folder moves the folder's steps to the conventions' squad; Apply the
  // conventions gives the plan the check made of them all at once (#2890).
  input.value = text;
  await fix("Run on #any:app");
  assert.equal(input.value, "fix #any:app verify=test Change src/parser.rs\nship after fix pr #any:app");
  input.value = text;
  await fix("Apply the conventions");
  const all = warnings[0].fixes.at(-1);
  assert.equal(all.label, "Apply the conventions");
  assert.equal(input.value, all.edits[0].text);
  assert.match(input.value, /^checks: ci$/m);
  assert.match(input.value, /^fix #any:app .*\bverify=lint\b/m);
  assert.equal(checked.at(-1), all.edits[0].text);

  console.log("ok: the plan check's warnings about plan conventions show under the plan, and their fixes change it");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
