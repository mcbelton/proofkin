// The plan check as you type (#3690), with the page's own colors, caret note and builder.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const read = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
const index = read("index.html");
mount(index, "form", 'class="composer" id="composer"');
mount(index, "section", 'class="plan-editor-page" id="plan-editor-page"');

// The parts of the DOM the colors and the builder use beyond the fake page.
const classes = Object.getOwnPropertyDescriptor(Element.prototype, "classList").get;
Object.defineProperty(Element.prototype, "classList", { get() {
  const list = classes.call(this);
  return { ...list, add: (name) => list.toggle(name, true), remove: (name) => list.toggle(name, false) };
} });
Object.defineProperty(Element.prototype, "options", { get() { return this.querySelectorAll("option"); } });
Element.prototype.toggleAttribute = function (name, on) {
  if (on) this.setAttribute(name, "");
  else this.removeAttribute(name);
};

let timer;
const sandbox = Object.assign(loadApp({
  document, Node, HTMLElement: Element, console, CSS: { escape: (s) => s },
  Event: function Event(type) { return newEvent(type); },
  getComputedStyle: () => ({}),
  setTimeout: (fn) => (timer = fn), clearTimeout: () => { timer = null; },
  state: { mode: "plan", peers: [], squads: [], trusted: [], agents: [], skills: [], knowledge: [], builtinChecks: [] },
}, statement("let editorTimer"), statement("const undoOffers =")), {
  syncEditorModels() {}, renderPalette() {}, renderTaskOptions() {}, icon: () => null, ICONS: {},
});
for (const file of ["plan-text.js", "plan-colors.js", "models.js", "plan-builder.js"]) {
  vm.runInContext(read(file), sandbox, { filename: file });
}
const tick = () => new Promise((resolve) => setImmediate(resolve));

async function check(view) {
  const composer = view === "composer";
  const building = view === "builder";
  const input = $(composer ? "#composer-input" : "#plan-editor-text");
  const box = $(composer ? "#plan-problems" : "#plan-editor-check");
  if (composer) {
    assert.ok($(".composer-card").contains(input));
    assert.ok($(".composer-footer").contains($("#send-btn")));
    assert.ok($("#chat-help").contains($("#composer-plan-hint")));
    assert.ok(!box.closest("[popover]"), "problems stay in view with help closed");
  }
  $("#plan-editor-body").dataset.view = view;
  input.addEventListener("input", composer ? sandbox.schedulePlanCheck : sandbox.onPlanEditorInput);
  if (building) {
    input.value = "fix @w1:app Fix the typo";
    vm.runInContext("planBuilder", sandbox).load(input.value);
  } else {
    input.hidden = false;
    input.before = (node) => input.replaceWith(node, input);
    input.getClientRects = () => [input.getBoundingClientRect()];
    sandbox.planLayer().on(input, true);
    input.focus();
  }
  const edit = (words) => {
    const field = building ? $("#pb-s0-todo") : input;
    field.value = building ? words : `fix @w1:app ${words}`;
    field.selectionStart = field.value.indexOf("banana");
    field.dispatchEvent(newEvent("input"));
  };
  const pending = () => {
    assert.equal(box.hidden, false);
    assert.equal(box.getAttribute("aria-busy"), "true");
    assert.equal(box.textContent, "Checking the plan…");
  };
  const sent = [];
  let release;
  const slow = new Promise((resolve) => { release = resolve; });
  const message = "effort= needs a reasoning effort, got banana";
  sandbox.api = async (url, options) => {
    assert.equal(url, "/api/plans/check");
    sent.push(JSON.parse(options.body).text);
    if (sent.length === 1) return slow;
    if (sent.length === 2) return { ok: false, problems: [
      { error: true, message: `line 1: ${message}`, fixes: [{ label: "Use medium" }] },
    ] };
    throw new Error("Could not check this plan");
  };

  edit("Fix the typo");
  timer();
  pending();
  edit("effort=banana Fix the typo");
  timer();
  await tick();
  assert.equal(sent.length, 2);
  assert.doesNotMatch(sent[0], /banana/);
  assert.match(sent[1], /effort=banana/);
  const result = building ? $("#plan-builder [data-marks='s0']") : box;
  const current = () => {
    assert.equal(box.hasAttribute("aria-busy"), false);
    assert.match(box.textContent, /^Can't run yet:/);
    assert.ok(result.textContent.includes(message), result.textContent);
    assert.deepEqual(result.querySelectorAll("button").map((b) => b.textContent), ["Use medium"]);
    if (!building) {
      const marked = input.previousElementSibling.querySelectorAll(".pc-error");
      assert.match(marked.map((part) => part.textContent).join(""), /effort=banana/);
      assert.equal($(`#${input.id}-note`).textContent, `Error: ${message}`);
    }
  };
  current();
  const fix = result.querySelector("button");
  release({ ok: true, steps: 1, claims: 0, problems: [
    { step: "fix", error: false, message: "Missing checks", fixes: [{ label: "Set checks: ci" }] },
  ] });
  await tick();
  current();
  assert.equal(result.querySelector("button"), fix);

  // The checked line stays in place, but the plan has changed.
  edit(building ? "Another edit" : "effort=banana Fix the typo\nnext @w1:app Another edit");
  pending();
  if (building) assert.equal(result.textContent, "");
  else {
    assert.equal(input.previousElementSibling.querySelectorAll(".pc-error").length, 0);
    assert.equal($(`#${input.id}-note`).textContent, "");
  }
  timer();
  pending();
  await tick();
  assert.equal(box.hasAttribute("aria-busy"), false);
  assert.equal(box.textContent, "Could not check this plan");
  if (building) {
    vm.runInContext("planBuilder", sandbox).load(input.value);
    assert.equal(box.textContent, "Could not check this plan");
  }

  // An older failure during the typing pause must not end the next check's busy state.
  let fail;
  sandbox.api = () => new Promise((_, reject) => { fail = reject; });
  edit("Slow check");
  timer();
  edit("Newer text");
  fail(new Error("Old failure"));
  await tick();
  pending();

  // Starting a plan can clear the box without an input event, before or after the
  // typing pause ends. Neither the timer nor a dropped reply may leave it busy.
  const cleared = () => {
    assert.equal(box.hasAttribute("aria-busy"), false);
    assert.equal(box.hidden, true);
    assert.equal(box.textContent, "");
  };
  sandbox.api = () => new Promise((resolve) => { release = resolve; });
  edit("About to run");
  input.value = "";
  timer();
  cleared();
  edit("Running");
  timer();
  pending();
  input.value = "";
  release({ ok: true, steps: 1, claims: 0, problems: [] });
  await tick();
  cleared();

  if (composer) {
    edit("Switch away");
    sandbox.setComposerMode("task");
    cleared();
    sandbox.setComposerMode("plan");
    pending();
    input.value = "";
    input.dispatchEvent(newEvent("input"));
    cleared();
  }
}

async function runPlan() {
  const input = $("#composer-input");
  const box = $("#plan-problems");
  $("#send-btn").disabled = false;
  const requests = [];
  let release;
  Object.assign(sandbox, {
    composerBusy: false, authLost: false, chat: {}, planTrack: { ready: () => true },
    updateComposer() {}, toast() {}, planDraftDone() {},
    api: (url, options) => {
      requests.push([url, JSON.parse(options.body).text]);
      if (url === "/api/plans") return { plan: 7, steps: { fix: 1 } };
      return new Promise((resolve) => { release = resolve; });
    },
  });
  const text = "fix @w1:app Fix the typo";
  input.value = `  ${text}\n`;
  const ready = { ok: true, steps: 1, claims: 0, problems: [] };
  const error = { ok: false, problems: [{ error: true, message: "Bad plan" }] };
  // A ready preview can't authorize a run whose own check refused it, even if the
  // preview now owns the panel. Conversely a later preview can't veto a good check.
  for (const allowed of [false, true]) {
    requests.length = 0;
    const run = sandbox.submitComposer();
    const answerRun = release;
    const preview = sandbox.checkPlan(input.value);
    release(allowed ? error : ready);
    await preview;
    answerRun(allowed ? ready : error);
    const started = await run;
    const checks = [["/api/plans/check", text], ["/api/plans/check", `  ${text}\n`]];
    assert.deepEqual(requests, allowed ? [...checks, ["/api/plans", text]] : checks);
    assert.equal(started?.plan, allowed ? 7 : undefined);
    assert.equal(box.hasAttribute("aria-busy"), false);
    assert.equal(input.value, allowed ? "" : `  ${text}\n`);
  }
}

const section = process.argv[2];
(section === "run" ? runPlan() : check(section)).then(() => console.log(`ok: ${section}`)).catch((error) => {
  console.error(error);
  process.exit(1);
});
