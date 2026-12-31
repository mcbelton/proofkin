// The factory agents a plan's steps are recommended (#3048), run by tests/ui.rs in node on the
// fake page of tests/fake-page.cjs with app.js's own checkPlan (tests/app-loader.cjs): under
// the plan, after what the check found, each recommendation on its step with why it suits the
// step and what it needs; Accept writes agent=name@version on the step, Change agent… writes
// another agent that suits it, Decline writes nothing and the plan is checked again; a refusal
// shows in the agent's words and keeps the plan as it was. A step the check recommends nothing
// shows nothing, and a step with its own agent= gets no actions: the release it runs, pinned or
// its agent's active one, shows, or why that release is unavailable. The plan builder shows the
// same on the step's card, and New from an idea's preview shows the releases.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount, newEvent, fire } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
mount(index, "textarea", 'id="composer-input"');
mount(index, "div", 'id="plan-problems"');
mount(index, "section", 'class="plan-editor-page" id="plan-editor-page"');

/// The answer to each request, by its address: a function of its body.
let answers = {};
const requests = [];
const toasts = [];
const stored = new Map();
const sandbox = Object.assign(loadApp({}, statement("const undoOffers =")), {
  document, Node, HTMLElement: Element, console, setTimeout, clearTimeout,
  Event: function Event(type) {
    return newEvent(type);
  },
  CSS: { escape: (s) => s },
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
  state: { peers: [], squads: [], trusted: [], agents: [], skills: [], knowledge: [], builtinChecks: [] },
  api: async (url, options = {}) => {
    const body = options.body ? JSON.parse(options.body) : null;
    requests.push({ url, body });
    assert.ok(answers[url], `no request to ${url} was expected`);
    return JSON.parse(JSON.stringify(await answers[url](body)));
  },
  toast: (text) => toasts.push(text),
  icon: () => null, ICONS: {},
});
for (const file of ["plan-text.js", "models.js", "plan-builder.js"]) {
  vm.runInContext(read(file), sandbox, { filename: file });
}
const checkPlan = vm.runInContext("checkPlan", sandbox);
const planBuilder = vm.runInContext("planBuilder", sandbox);

const PLAN = "a @w1:app Extract the operating margin from the quarterly reports and flag risks\n"
  + "b after a @w1:app Rename the build script\n";
const pinned = (pin) => PLAN.replace("a @w1:app ", `a @w1:app agent=${pin} `);
const match = (agent, version, title) => ({
  agent, version, pin: `${agent}@${version}`, title,
  why: [
    "Its purpose shares the task's words extract, margin and quarterly",
    `Release ${version} passed its evaluation: 12 of 12 cases`,
    "Folder app gives the read-only access it needs",
  ],
  needs: { access: "read-only", mcp: [], checks: [], m365: [], delegate: false, text: "read-only access" },
});
const fin = match("fin-analyst", "1.0.0", "Financial analyst");
const risk = match("risk-reviewer", "2.1.0", "Risk reviewer");

/// The check of `text` as the agent answers it: step a is recommended fin-analyst, with
/// risk-reviewer to change to, until it names an agent; `declined` drops the recommendation.
let declined = false;
function checkOf({ text }) {
  const named = /^a @w1:app agent=(\S+) /m.exec(text)?.[1];
  const kept = named ? [{ step: "a", agent: named, release: named.split("@")[1] }] : [];
  const recommendations = named || declined ? [] : [{ step: "a", ...fin, others: [risk] }];
  return { ok: true, problems: [], steps: 2, claims: 0, agents: { recommendations, kept } };
}

/// A request that answers only once the case lets it: { promise, resolve, reject }.
function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
async function settle() {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
}

const composer = $("#composer-input");
const box = $("#plan-problems");
let selected = null;
composer.setSelectionRange = (from, to) => {
  selected = composer.value.slice(from, to);
};
const pick = (where = box) => where.querySelector(".plan-agent");
const action = (name, where = box) => where.querySelector(`[data-action="${name}"]`);
const kept = (where = box) => where.querySelectorAll(".plan-agent-kept").map((p) => [p.className, p.textContent]);

/// Checks `text` in the composer, as the composer's plan check does.
async function checked(text) {
  composer.value = text;
  requests.length = 0;
  toasts.length = 0;
  await checkPlan(text, box, composer);
}

(async () => {
  answers = { "/api/plans/check": checkOf };

  // The recommendation, on its step, after the check's ready line; step b gets nothing.
  await checked(PLAN);
  const rec = pick();
  assert.ok(rec, box.textContent);
  assert.equal(box.querySelectorAll(".plan-agent").length, 1, "only the step it suits");
  assert.equal(rec.getAttribute("data-step"), "a");
  assert.equal(box.querySelector(".plan-agents-h").textContent, "Factory agents");
  assert.equal(rec.querySelector(".plan-agent-h").textContent, "Step a: recommended agent fin-analyst@1.0.0 (Financial analyst)");
  assert.deepEqual(rec.querySelectorAll(".plan-agent-why li").map((li) => li.textContent), fin.why);
  assert.ok(rec.textContent.includes("It needs read-only access."), rec.textContent);
  assert.deepEqual(rec.querySelectorAll("button").filter((b) => !b.closest(".plan-agent-change")).map((b) => b.textContent),
    ["Decline", "Change agent…", "Accept fin-analyst@1.0.0"]);
  assert.equal(action("accept").className, "btn small primary", "Accept is the one primary action, on the right");
  assert.ok(rec.querySelector(".plan-agent-change").hidden, "Change agent… opens its choices when asked");

  // Accept: busy while it runs, then the plan's text has agent= on the step, which the check
  // shows as the pinned release, and the focus is on what was written.
  const accepting = deferred();
  answers["/api/plans/agents/accept"] = () => accepting.promise;
  const clicked = fire(action("accept"), "click");
  await settle();
  assert.equal(action("accept").textContent, "Accepting…");
  assert.equal(action("accept").getAttribute("aria-disabled"), "true");
  assert.equal(action("decline").getAttribute("aria-disabled"), "true", "the others wait too");
  accepting.resolve({ text: pinned("fin-analyst@1.0.0"), recommendations: [], kept: [{ step: "a", agent: "fin-analyst@1.0.0" }] });
  await clicked;
  assert.deepEqual(requests.find((r) => r.url === "/api/plans/agents/accept").body,
    { text: PLAN, step: "a", agent: "fin-analyst@1.0.0" });
  assert.equal(composer.value, pinned("fin-analyst@1.0.0"));
  assert.equal(pick(), null, "a step with agent= is offered nothing");
  assert.deepEqual(kept(), [["plan-agent-kept", "Step a acts as fin-analyst, release 1.0.0, as pinned."]]);
  assert.deepEqual(toasts, ["Step a now acts as fin-analyst@1.0.0."]);
  assert.equal(document.activeElement, composer);
  assert.equal(selected, "agent=fin-analyst@1.0.0");

  // Change agent…: the other agents that suit the step, with why; Escape goes back; Use this
  // agent writes the one chosen.
  await checked(PLAN);
  await fire(action("change"), "click");
  const changing = pick().querySelector(".plan-agent-change");
  assert.equal(changing.hidden, false);
  assert.equal(pick().querySelector(".form-actions").hidden, true, "its own buttons replace Accept's while it is open");
  assert.equal(action("change").getAttribute("aria-expanded"), "true");
  const other = changing.querySelector("select");
  assert.equal(document.activeElement, other);
  assert.deepEqual(other.querySelectorAll("option").map((o) => o.textContent), ["risk-reviewer@2.1.0: Risk reviewer"]);
  assert.ok(changing.querySelector(".muted.small").textContent.includes("Release 2.1.0 passed its evaluation"));
  await fire(other, "keydown", { key: "Escape" });
  assert.equal(changing.hidden, true);
  assert.equal(document.activeElement, action("change"));
  await fire(action("change"), "click");
  answers["/api/plans/agents/change"] = ({ agent }) => ({ text: pinned(agent), recommendations: [], kept: [] });
  await fire(action("use"), "click");
  assert.deepEqual(requests.find((r) => r.url === "/api/plans/agents/change").body,
    { text: PLAN, step: "a", agent: "risk-reviewer@2.1.0" });
  assert.equal(composer.value, pinned("risk-reviewer@2.1.0"));
  assert.deepEqual(kept(), [["plan-agent-kept", "Step a acts as risk-reviewer, release 2.1.0, as pinned."]]);

  // Decline: nothing is written, and the check no longer recommends it.
  await checked(PLAN);
  answers["/api/plans/agents/decline"] = (body) => {
    declined = true;
    return { recommendations: [], kept: [], body };
  };
  await fire(action("decline"), "click");
  assert.deepEqual(requests.find((r) => r.url === "/api/plans/agents/decline").body, { text: PLAN, step: "a", agent: "fin-analyst" });
  assert.equal(composer.value, PLAN, "the plan is as it was");
  assert.equal(box.querySelectorAll(".plan-agents").length, 0, box.textContent);
  assert.deepEqual(toasts, ["fin-analyst won't be recommended for step a's words again."]);
  declined = false;

  // A refusal shows under it in the agent's words, and the plan stays as it was.
  await checked(PLAN);
  const refusal = "fin-analyst@1.0.0 isn't an agent recommended for step a (no proven agent suits it now): check the plan again.";
  answers["/api/plans/agents/accept"] = () => {
    throw new Error(refusal);
  };
  await fire(action("accept"), "click");
  assert.equal(pick().querySelector(".form-error").textContent, refusal);
  assert.equal(pick().querySelector(".form-error").getAttribute("role"), "alert");
  assert.equal(composer.value, PLAN);
  assert.equal(action("accept").textContent, "Accept fin-analyst@1.0.0");
  assert.equal(action("accept").hasAttribute("aria-disabled"), false);
  assert.equal(document.activeElement, action("accept"));
  // The plan changed while it was asked: what was typed is kept, and nothing is written.
  const late = deferred();
  answers["/api/plans/agents/accept"] = () => late.promise;
  const asked = fire(action("accept"), "click");
  await settle();
  composer.value = `${PLAN}// typed meanwhile\n`;
  late.resolve({ text: pinned("fin-analyst@1.0.0"), recommendations: [], kept: [] });
  await asked;
  assert.equal(composer.value, `${PLAN}// typed meanwhile\n`);
  assert.ok(pick().querySelector(".form-error").textContent.startsWith("The plan changed while step a was being given fin-analyst@1.0.0"));

  // No match: the check recommends nothing (or an older agent says nothing of agents), and
  // the plan's check shows no agents at all; an agent of your own in agent= shows nothing.
  for (const agents of [{ recommendations: [], kept: [] }, undefined, { recommendations: [], kept: [{ step: "a", agent: "sec" }] }]) {
    answers = { "/api/plans/check": () => ({ ok: true, problems: [], steps: 2, claims: 0, agents }) };
    await checked(PLAN);
    assert.equal(box.querySelectorAll(".plan-agents").length, 0, box.textContent);
    assert.equal(box.querySelectorAll("button").length, 0);
    assert.deepEqual(requests.map((r) => r.url), ["/api/plans/check"]);
  }

  // A step's own agent= gets no actions: the release it runs as the run will, or why that
  // release is unavailable, which the run won't swap for another.
  const unavailable = "fin-analyst has no release 9.9.9 (it has 1.0.1, 1.0.0)";
  const releases = {
    recommendations: [],
    kept: [
      { step: "a", agent: "fin-analyst@1.0.0", release: "1.0.0" },
      { step: "b", agent: "fin-analyst", release: "1.0.1" },
      { step: "c", agent: "fin-analyst@9.9.9", unavailable },
    ],
  };
  answers = { "/api/plans/check": () => ({ ok: false, problems: [{ step: "c", error: true, message: unavailable }], steps: 3, claims: 0, agents: releases }) };
  await checked(PLAN);
  assert.deepEqual(kept(), [
    ["plan-agent-kept", "Step a acts as fin-analyst, release 1.0.0, as pinned."],
    ["plan-agent-kept", "Step b acts as fin-analyst's active release when the run starts: 1.0.1 now."],
    ["plan-agent-kept bad", `Step c: agent=fin-analyst@9.9.9 is unavailable: ${unavailable}. The run won't use another release instead: pin a release it has, or remove agent=.`],
  ]);
  assert.equal(box.querySelectorAll(".plan-agents button").length, 0);

  // New from an idea's preview shows the releases its first stage's plan runs, without actions.
  vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
  mount(index, "div", 'class="plan-problems" id="idea-preview-check"');
  vm.runInContext("ideaShowPlanCheck", sandbox)({ ok: true, problems: [], agents: releases });
  const idea = $("#idea-preview-check");
  assert.equal(idea.querySelector(".plan-agents-h").textContent, "Factory agent releases");
  assert.deepEqual(kept(idea).map(([c]) => c), ["plan-agent-kept", "plan-agent-kept", "plan-agent-kept bad"]);
  assert.equal(idea.querySelectorAll(".plan-agents button").length, 0);

  // The plan builder: the recommendation on step a's card, which Accept pins there too. Its
  // cards use a select's options and toggleAttribute, as the browser has them, which the fake
  // page doesn't.
  Object.defineProperty(Element.prototype, "options", { configurable: true, get() { return this.querySelectorAll("option"); } });
  Element.prototype.toggleAttribute ??= function toggleAttribute(name, force) {
    const on = force === undefined ? !this.hasAttribute(name) : Boolean(force);
    if (on) this.setAttribute(name, "");
    else this.removeAttribute(name);
    return on;
  };
  const editor = $("#plan-editor-text");
  const summary = $("#plan-editor-check");
  $("#plan-editor-body").dataset.view = "builder";
  answers = { "/api/plans/check": checkOf };
  editor.value = PLAN;
  planBuilder.load(PLAN);
  await checkPlan(PLAN, summary, editor);
  const card = (i) => $(`#plan-builder [data-card="s${i}"]`);
  assert.ok(pick(card(0)), card(0).textContent);
  assert.equal(pick(card(1)), null, "nothing for the step it doesn't suit");
  answers["/api/plans/agents/accept"] = () => ({ text: pinned("fin-analyst@1.0.0"), recommendations: [], kept: [] });
  await fire(action("accept", card(0)), "click");
  assert.equal(editor.value, pinned("fin-analyst@1.0.0"));
  assert.equal(pick(card(0)), null);
  assert.deepEqual(kept(card(0)), [["plan-agent-kept", "Step a acts as fin-analyst, release 1.0.0, as pinned."]]);
  assert.equal(document.activeElement.getAttribute("data-key"), "s0-agent", "the step's Agent field has the focus");
  assert.equal(document.activeElement.value, "fin-analyst@1.0.0");

  console.log("ok: plan steps show their recommended factory agents to accept, change or decline, and their releases");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
