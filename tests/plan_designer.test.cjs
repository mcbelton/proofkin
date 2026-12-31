// Cases for the workflow designer (ui/plan-designer.js), run by tests/ui.rs, one section at
// a time: `edits`: each graph edit gives the expected plan text and keeps its comments;
// `roundtrip`: a plan goes from text to graph to text unchanged; `editor`: the designer on
// the small fake page of tests/fake-page.cjs, from the keyboard, with undo and redo;
// `break`: prints an edit that breaks a plan, for tests/ui.rs to check; `marks`: given that
// text and its check (JSON on stdin), the check's problem shows on its node and in the
// panel; `describe`, `improve` and `save`: the workflow forms (Describe a workflow, Improve
// this workflow, Save as a playbook) with the server's answers on stdin. Each prints
// "ok: <section>" (`break` and `save` print what they made first).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, document, fire } = require("./fake-page.cjs");

const root = path.join(__dirname, "..");
const ui = path.join(root, "ui");
const sandbox = { document, setTimeout, clearTimeout, console };
vm.createContext(sandbox);
for (const file of ["plan-text.js", "plan-layout.js", "plan-graph.js", "plan-designer.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const D = vm.runInContext("planDesigner", sandbox);
const G = vm.runInContext("planGraph", sandbox);
const T = vm.runInContext("planText", sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));
const lines = (...l) => l.join("\n");
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/// What `result` changed `text` to, or fails with its error.
const ok = (result) => {
  assert.equal(result.error, undefined, result.error);
  return result.text;
};

function editCases() {
  const plan = lines(
    "// The release, start to end.",
    "model: gpt-5.1",
    "claim: C-1 It works",
    "",
    "// Design it first.",
    "design @alice:app Write the design",
    "  with the API in it",
    "",
    "// Then build it.",
    "impl after design @bob:app verify=test attempts=2 Build it",
    "review after impl approve @me Check it",
    "// The end.",
  );
  const swap = (from, to) => plan.replace(from, to);

  // Add a step of each kind: after the chosen one, its line at the end of the steps.
  assert.equal(ok(D.addStep(plan, { kind: "model", after: "review" })),
    `${plan.replace("Check it", "Check it\nstep4 after review #any What to do")}`);
  assert.equal(ok(D.addStep(plan, { kind: "approval", target: "@me:app" })),
    plan.replace("Check it", "Check it\nstep4 approve @me What to do"));
  assert.equal(ok(D.addStep(plan, { kind: "pr", after: "impl" })), plan.replace("Check it", "Check it\nstep4 after impl pr"));
  assert.equal(ok(D.addStep(plan, { kind: "team", target: "#qa" })), plan.replace("Check it", "Check it\nstep4 team #qa What to do"));
  assert.equal(ok(D.addStep(plan, { kind: "workiq" })), plan.replace("Check it", "Check it\nstep4 @workiq What to do"));
  assert.equal(ok(D.addStep(plan, { kind: "availability", target: "@bob" })), plan.replace("Check it", "Check it\nstep4 online @bob"));
  assert.equal(D.addStep(plan, { kind: "squad" }).select, "step4");
  // A plan with no steps gets its first at its end.
  assert.equal(ok(D.addStep("// Nothing yet.\n", {})), "// Nothing yet.\nstep1 #any What to do");

  // Delete one: its line and its text go, and the steps after it no longer wait for it;
  // every comment stays.
  assert.equal(ok(D.removeStep(plan, "design")), lines(
    "// The release, start to end.", "model: gpt-5.1", "claim: C-1 It works", "",
    "// Design it first.", "",
    "// Then build it.",
    "impl @bob:app verify=test attempts=2 Build it",
    "review after impl approve @me Check it",
    "// The end.",
  ));
  assert.equal(ok(D.removeStep(plan, "review")), plan.replace("review after impl approve @me Check it\n", ""));

  // Connect two steps, and remove the arrow.
  assert.equal(ok(D.connect(plan, "design", "review")), swap("review after impl approve", "review after impl,design approve"));
  assert.match(D.connect(plan, "review", "design").error, /review already runs after design/);
  assert.match(D.connect(plan, "design", "impl").error, /impl already runs after design/);
  assert.match(D.connect(plan, "impl", "impl").error, /itself|own/);
  assert.equal(ok(D.disconnect(plan, "impl", "review")), swap("review after impl approve", "review approve"));
  assert.match(D.disconnect(plan, "design", "review").error, /doesn't run after/);

  // What a step applies: it runs after it, too, and removing the arrow removes both.
  const applied = swap("verify=test attempts=2 Build it", "verify=test attempts=2 apply=design Build it");
  assert.equal(ok(D.setApply(plan, "impl", "design")), applied);
  assert.equal(ok(D.setApply(applied, "impl", null)), plan);
  assert.equal(ok(D.disconnect(applied, "design", "impl")), plan.replace("impl after design ", "impl "));
  const three = `${plan}\nlast @bob:app Wrap up`;
  assert.equal(ok(D.setApply(three, "last", "impl")), three.replace("last @bob:app Wrap up", "last after impl @bob:app apply=impl Wrap up"));
  assert.match(D.setApply(plan, "design", "impl").error, /neither could start/);

  // A fan-in (apply=a,b, #2309): removing its arrow from one step it applies, or that step,
  // takes it out of the fan-in's apply= too and keeps the others; renaming one renames it there.
  const fan = lines(
    "core @w1:app Change the code",
    "docs @w2:app Change the docs",
    "join after core,docs @w1:app apply=core,docs Join them",
  );
  assert.equal(ok(D.disconnect(fan, "docs", "join")), fan.replace("after core,docs @w1:app apply=core,docs", "after core @w1:app apply=core"));
  // Its list isn't one step: setting what it applies would drop the others, so it is refused.
  for (const from of ["docs", null]) assert.match(D.setApply(fan, "join", from).error, /join joins the work of core, docs/);
  assert.equal(ok(D.removeStep(fan, "core")), lines("docs @w2:app Change the docs", "join after docs @w1:app apply=docs Join them"));
  assert.equal(ok(D.renameStep(fan, "docs", "guide")),
    fan.replace("docs @w2:app", "guide @w2:app").replace("after core,docs @w1:app apply=core,docs", "after core,guide @w1:app apply=core,guide"));
  // The plan builder's own (planText's) do the same.
  const parsed = T.parsePlan(fan);
  T.renameStep(parsed, "core", "code");
  T.removeStep(parsed, "docs");
  assert.deepEqual(plain(parsed.steps.map((s) => [s.id, s.after, T.valuesOf(s, "apply")])), [["code", [], []], ["join", ["code"], ["code"]]]);

  // Its options, from the side panel.
  assert.equal(ok(D.setTarget(plan, "impl", "#qa:app")), swap("impl after design @bob:app", "impl after design #qa:app"));
  assert.equal(ok(D.setTarget(plan, "review", "@carol:app")), swap("approve @me Check", "approve @carol Check"));
  assert.equal(ok(D.setOption(plan, "impl", "model", "claude-sonnet-5.5")), swap("attempts=2 Build", "attempts=2 model=claude-sonnet-5.5 Build"));
  assert.equal(ok(D.setOption(plan, "impl", "effort", "high")), swap("attempts=2 Build", "attempts=2 effort=high Build"));
  assert.equal(ok(D.setOption(plan, "impl", "verify", ["test", "lint"])), swap("verify=test attempts", "verify=test,lint attempts"));
  // No checks: no attempts either.
  assert.equal(ok(D.setOption(plan, "impl", "verify", [])), swap("@bob:app verify=test attempts=2 Build", "@bob:app Build"));
  assert.equal(ok(D.setOption(plan, "impl", "timeout", "1h")), swap("attempts=2 Build", "attempts=2 timeout=1h Build"));
  assert.equal(ok(D.setOption(plan, "impl", "issue", "#12")), swap("attempts=2 Build", "attempts=2 issue=#12 Build"));
  assert.equal(ok(D.setOption(plan, "design", "skill", ["adr", "tdd"])), swap("@alice:app Write", "@alice:app skill=adr,tdd Write"));
  assert.equal(ok(D.setOption(plan, "design", "context", ["all"])), swap("@alice:app Write", "@alice:app context=all Write"));
  assert.equal(ok(D.setUsing(plan, "design", "claude")), swap("@alice:app Write", "@alice:app using claude Write"));
  assert.equal(ok(D.setUsing(swap("@alice:app Write", "@alice:app using claude Write"), "design", "copilot")), plan);
  // Its instructions, in Markdown: the first line on its line, the rest under it.
  assert.equal(ok(D.setTask(plan, "design", "Write the design\n\n- the API\n- the **data**")),
    swap("Write the design\n  with the API in it", "Write the design\n\n  - the API\n  - the **data**"));
  assert.equal(ok(D.setTask(plan, "impl", "Build it\nwell")), swap("Build it", "Build it\n  well"));
  // Renamed: where others run after it and apply its work follow.
  assert.equal(ok(D.renameStep(applied, "design", "spec")),
    applied.replace("design @alice", "spec @alice").replace("after design", "after spec").replace("apply=design", "apply=spec"));
  assert.match(D.renameStep(plan, "design", "impl").error, /already a step called impl/);
  assert.match(D.renameStep(plan, "design", "no spaces").error, /letters, digits/i);
  assert.equal(ok(D.setAvailability("up online @bob", "up", "offline")), "up offline @bob");

  // A step written without a name gets it when another step comes to run after it.
  const unnamed = lines("// Two steps.", "@alice:app One", "b @bob:app Two");
  assert.equal(ok(D.connect(unnamed, "step1", "b")), lines("// Two steps.", "step1 @alice:app One", "b after step1 @bob:app Two"));
  // An indented plan keeps its indentation on the lines an edit writes.
  assert.equal(ok(D.connect("  a @w:x One\n  b @w:x Two", "a", "b")), "  a @w:x One\n  b after a @w:x Two");
  // A step that isn't there is an error, the text unchanged.
  assert.match(D.removeStep(plan, "nope").error, /no step nope/);

  // The plan check's problems, on their steps: by the step they name, or the line they
  // are about (a line of a step's text counts as its own), one per line.
  const problems = D.problemsOn(plan, { problems: [
    { step: "impl", error: true, message: "impl: no peer bob" },
    { step: null, error: true, message: "line 7: a\nline 11: b" },
    { step: null, error: false, message: "the plan has no reviewers" },
  ] });
  assert.deepEqual(plain(problems), [
    { step: "impl", error: true, message: "impl: no peer bob" },
    { step: "design", error: true, message: "line 7: a" },
    { step: "review", error: true, message: "line 11: b" },
    { step: null, error: false, message: "the plan has no reviewers" },
  ]);

  // Undo and redo: back and forth through the texts, a new edit drops what was undone.
  const h = D.history();
  h.record("one", "add");
  h.record("two", "move");
  assert.equal(h.undo("three").text, "two");
  assert.equal(h.undo("two").text, "one");
  assert.equal(h.undo("one"), null);
  assert.equal(h.redo("one").text, "two");
  assert.ok(h.canRedo());
  h.record("two", "again");
  assert.ok(!h.canRedo());
  assert.equal(h.undo("four").text, "two");
}

function roundtripCases() {
  const dir = path.join(root, "playbooks");
  const plans = fs.readdirSync(dir).filter((f) => f.endsWith(".plan"));
  assert.ok(plans.length >= 5, "the playbooks");
  const texts = plans.map((f) => [f, fs.readFileSync(path.join(dir, f), "utf8").replace(/\r\n/g, "\n").replace(/\{\{\s*([\w-]+)\s*\}\}/g, "$1")]);
  texts.push(["commented", lines(
    "// A plan with comments everywhere.",
    "track: owner/repo#1",
    "",
    "claim: C-1 It works  // a claim",
    "",
    "  // An indented comment.",
    "@alice:app Unnamed, written as it was",
    "b after step1   @bob:app    verify=test   Spaced out",
    "  its text",
    "",
    "  and more of it",
    "// Between steps.",
    "c after b approve @me Sign it",
    "",
    "// At the end.",
    "",
  )]);
  for (const [name, text] of texts) {
    const { steps } = D.model(text);
    assert.ok(steps.length, `${name} has steps`);
    // Text to graph to text: the same text, byte for byte.
    assert.equal(D.write(text, steps), text, name);
    const graph = G.fromText(text);
    assert.deepEqual(plain(G.fromText(D.write(text, steps))), plain(graph), name);
    // An edit made and undone (its arrow drawn and removed) comes back to the same text,
    // and the graph has the arrow while it is there.
    const [first, second] = graph.nodes;
    if (second && !second.after?.includes(first.id) && !T.dependents({ steps }, second.id).has(first.id)) {
      const joined = ok(D.connect(text, first.id, second.id));
      assert.ok(G.fromText(joined).edges.some((e) => e.from === first.id && e.to === second.id), name);
      const parted = ok(D.disconnect(joined, first.id, second.id));
      assert.deepEqual(plain(G.fromText(parted)), plain(graph), name);
    }
  }
}

/// The designer on the fake page, on plan `text`: what it shows, and the text as it edits it.
function designer(text, extra = {}) {
  const box = new Element("div");
  document.body.append(box);
  const page = { text, sets: 0, box };
  page.handle = D.mount(box, {
    getText: () => page.text,
    setText: (t) => {
      page.text = t;
      page.sets++;
      page.handle.draw([]);
    },
    choices: () => ({ targets: [["@w:app", "w, in app"]], models: ["gpt-5.1"], checks: ["test"], skills: [], topics: ["all"], defaultTarget: () => null }),
    ...extra,
  });
  page.handle.draw([]);
  page.node = (id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id);
  page.field = (key) => box.querySelector(`.pd-panel [data-key="${key}"]`);
  page.button = (key) => box.querySelector(`.pd-tools [data-key="${key}"]`);
  return page;
}

/// The answer a step must give (#4569) is written as typed, commas and all; a space is refused.
async function expectCases() {
  const page = designer("a @w:app One");
  const set = async (value) => {
    page.field("expect").value = value;
    await fire(page.field("expect"), "change");
    await tick();
  };
  page.handle.focusFirst();
  await fire(document.activeElement, "keydown", { key: "Enter" });
  await set("^OK,\\d$");
  assert.equal(page.text, "a @w:app expect=^OK,\\d$ One");
  assert.equal(page.field("expect").value, "^OK,\\d$");
  await set("all done");
  assert.match(page.box.querySelector('.pd-panel [data-error="expect"]').textContent, /no spaces/);
  assert.equal(page.text, "a @w:app expect=^OK,\\d$ One");
  await set("");
  assert.equal(page.text, "a @w:app One");
}

async function editorCases() {
  await expectCases();
  const text = lines("// Our plan.", "a @w:app One", "// b next", "b after a @w:app Two");
  const page = designer(text);
  const { box, node, field, button } = page;
  const press = (key, more = {}) => fire(document.activeElement, "keydown", { key, ...more });
  // The toolbar: a kind to add, Add step, Delete step, Undo and Redo; nothing to undo yet.
  assert.deepEqual(box.querySelector(".pd-tools").querySelectorAll("button").map((b) => b.textContent),
    ["Add step", "Delete step", "Undo", "Redo"]);
  assert.equal(button("undo").getAttribute("aria-disabled"), "true");
  assert.match(box.querySelector(".pd-panel").textContent, /Choose a step to edit it here/);

  // Tab to a step and press Enter: the panel edits it, its name field focused.
  assert.ok(page.handle.focusFirst());
  assert.equal(document.activeElement, node("a"));
  await press("Enter");
  assert.equal(node("a").getAttribute("data-selected"), "true");
  assert.equal(node("a").getAttribute("aria-current"), "true");
  assert.equal(document.activeElement, field("name"));
  assert.equal(box.querySelector(".pd-h").textContent, "Step a");
  assert.equal(button("delete").textContent, "Delete step a");
  // Each of its options has a field, labelled.
  for (const key of ["name", "target", "using", "model", "effort", "verify", "expect", "timeout", "issue", "skill", "context", "task"]) {
    const f = field(key);
    assert.ok(f, `a ${key} field`);
    assert.ok(box.querySelector(`.pd-panel label[for="${f.id}"]`), `${key} has a label`);
  }
  assert.equal(field("attempts"), null, "attempts only with checks");

  // Edit where it runs: the line changes, the comments stay.
  field("target").value = "@w:lib";
  await fire(field("target"), "change");
  assert.equal(page.text, lines("// Our plan.", "a @w:lib One", "// b next", "b after a @w:app Two"));
  // A target it can't have: the error under the field, in its words, the text unchanged.
  field("target").value = "nobody";
  await fire(field("target"), "change");
  assert.match(box.querySelector('.pd-panel [data-error="target"]').textContent, /Start with @/);
  assert.equal(field("target").getAttribute("aria-invalid"), "true");
  assert.equal(field("target").value, "nobody", "what was typed stays");
  assert.equal(page.text, lines("// Our plan.", "a @w:lib One", "// b next", "b after a @w:app Two"));
  // Checks: the attempts field appears.
  field("verify").value = "test, lint";
  await fire(field("verify"), "change");
  await tick();
  assert.equal(page.text.split("\n")[1], "a @w:lib verify=test,lint One");
  assert.ok(field("attempts"), "attempts with checks");
  // Its instructions, in Markdown.
  field("task").value = "One\n\n- first\n- second";
  await fire(field("task"), "change");
  await tick();
  assert.equal(page.text, lines("// Our plan.", "a @w:lib verify=test,lint One", "", "  - first", "  - second", "// b next", "b after a @w:app Two"));
  // Escape in the panel goes back to the step, and doesn't close the editor.
  field("task").focus();
  const esc = await press("Escape");
  assert.ok(esc.defaultPrevented);
  assert.equal(document.activeElement, node("a"));

  // Add a sign-off after it, from the keyboard: the new step is chosen, after a.
  box.querySelector(".pd-tools select").value = "approval";
  button("add").focus();
  await fire(button("add"), "click");
  assert.equal(page.text.split("\n").at(-1), "step3 after a approve @me What to do");
  assert.equal(box.querySelector(".pd-h").textContent, "Step step3");
  assert.equal(button("undo").getAttribute("aria-disabled"), "false");
  assert.match(box.querySelector('[role="status"]').textContent, /Added step step3/);

  // Ctrl+Z undoes it, Ctrl+Y redoes it, Ctrl+Shift+Z too.
  const before = page.text;
  node("b").focus();
  await press("z", { ctrlKey: true });
  assert.ok(!page.text.includes("step3"));
  await press("y", { ctrlKey: true });
  assert.equal(page.text, before);
  await press("z", { ctrlKey: true });
  await press("Z", { ctrlKey: true, shiftKey: true });
  assert.equal(page.text, before);
  // Undo goes back over each edit, to the text as it was.
  for (let i = 0; i < 4; i++) await fire(button("undo"), "click");
  assert.equal(page.text, text);
  assert.equal(button("undo").getAttribute("aria-disabled"), "true");
  for (let i = 0; i < 4; i++) await fire(button("redo"), "click");
  assert.equal(page.text, before);

  // Runs after, from the panel's checkboxes: an arrow from b into step3; unchecked, gone.
  page.handle.select("step3");
  const after = field("after-b");
  assert.ok(after && !after.checked);
  assert.equal(field("after-step3"), null, "not after itself");
  after.checked = true;
  await fire(after, "change");
  await tick();
  assert.equal(page.text.split("\n").at(-1), "step3 after a,b approve @me What to do");
  field("after-a").checked = false;
  await fire(field("after-a"), "change");
  await tick();
  assert.equal(page.text.split("\n").at(-1), "step3 after b approve @me What to do");
  // b can't run after step3 now: step3 runs after it.
  page.handle.select("b");
  assert.equal(field("after-step3"), null, "a step that runs after it isn't offered");

  // Dragging from a step's handle to another is a shortcut for the same arrow.
  const svgEl = box.querySelector(".pg-svg");
  const port = node("a").querySelector(".pg-port");
  assert.equal(port.getAttribute("aria-hidden"), "true");
  await fire(svgEl, "pointerdown", { button: 0, target: port, clientX: 0, clientY: 0 });
  await fire(svgEl, "pointerup", { button: 0, target: node("step3").querySelector(".pg-box"), clientX: 50, clientY: 0 });
  assert.equal(page.text.split("\n").at(-1), "step3 after b,a approve @me What to do");
  // One that would make a loop is refused, said where the toolbar is.
  await fire(svgEl, "pointerdown", { button: 0, target: node("step3").querySelector(".pg-port"), clientX: 0, clientY: 0 });
  await fire(svgEl, "pointerup", { button: 0, target: node("a"), clientX: 50, clientY: 0 });
  const error = box.querySelector(".pd-error");
  assert.match(error.textContent, /neither could start/);
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(page.text.split("\n").at(-1), "step3 after b,a approve @me What to do", "the text unchanged");

  // Delete on a step deletes it; focus moves to the next, the arrows into it go.
  node("b").focus();
  await press("Delete");
  assert.ok(!page.text.includes("Two"));
  assert.ok(page.text.includes("// b next"), "its comment stays");
  assert.equal(page.text.split("\n").at(-1), "step3 after a approve @me What to do");
  assert.equal(document.activeElement, node("step3"));
  await press("z", { ctrlKey: true });
  assert.ok(page.text.includes("b after a @w:app Two"));

  // Problems from the plan check show on their nodes and in the panel.
  page.handle.select("a");
  page.handle.draw([{ step: "a", error: true, message: "line 2: w is not connected" }]);
  assert.equal(node("a").getAttribute("data-problem"), "error");
  assert.match(box.querySelector(".pd-problems").textContent, /Error: w is not connected/);
  // Text typed in the editor draws the graph again.
  page.text = `${page.text}\nc after a @w:app Three`;
  page.handle.draw([]);
  assert.ok(node("c"));
  assert.equal(box.querySelector(".pd-problems"), null);
  box.remove();
}

/// An edit that breaks a working plan: a step on a peer that isn't connected.
function breakCase() {
  const text = "ok approve @me Approve it";
  const added = D.addStep(text, { kind: "model", after: "ok", target: "@ghost:app" });
  const broken = ok(D.setTask(added.text, added.select, "Build it"));
  assert.equal(broken, "ok approve @me Approve it\nstep2 after ok @ghost:app Build it");
  console.log(JSON.stringify({ before: text, after: broken }));
}

async function marksCase() {
  const { text, check } = JSON.parse(fs.readFileSync(0, "utf8"));
  assert.ok(!check.ok, "the check refuses the broken plan");
  const page = designer(text);
  page.handle.select("step2");
  page.handle.draw(D.problemsOn(text, check));
  const node = page.node("step2");
  assert.equal(node.getAttribute("data-problem"), "error");
  assert.match(node.getAttribute("aria-label"), /ghost is not connected/);
  assert.notEqual(page.node("ok").getAttribute("data-problem"), "error", "only the step it broke");
  assert.match(page.box.querySelector(".pd-problems").textContent, /ghost is not connected/);
  page.box.remove();
}

/// The workflow form `key` of `page`'s designer: its toolbar button, and the form once open.
function flow(page, key) {
  const button = page.box.querySelector(`.pd-flows [data-flow="${key}"]`);
  return { button, form: () => page.box.querySelector(".pd-form form"), section: page.box.querySelector(".pd-form") };
}

/// Describe a workflow (stdin: {drafted}, as POST /api/plans/draft answered): what the owner
/// says goes to the model, and its plan replaces this one on the graph, undoably; a failed
/// draft keeps what was typed and says why.
async function describeCase() {
  const { drafted } = JSON.parse(fs.readFileSync(0, "utf8"));
  const text = "a @w:app One";
  const asked = [];
  let fail = null;
  // An error as the page's api() throws it, with the agent's answer.
  let failWith = null;
  const page = designer(text, {
    describe: async (goal) => {
      asked.push(goal);
      if (failWith) throw failWith;
      if (fail) throw new Error(fail);
      return drafted;
    },
  });
  const { button, form, section } = flow(page, "describe");
  assert.deepEqual(page.box.querySelector(".pd-flows").querySelectorAll("button").map((b) => b.textContent), ["Describe a workflow…"]);
  assert.equal(section.hidden, true);
  button.focus();
  await fire(button, "click");
  assert.equal(section.hidden, false);
  assert.equal(button.getAttribute("aria-expanded"), "true");
  assert.equal(button.getAttribute("aria-controls"), section.id);
  const goal = form().querySelector("textarea");
  assert.equal(document.activeElement, goal, "the description takes the focus");
  assert.ok(form().querySelector(`label[for="${goal.id}"]`), "it has a label");
  const go = form().querySelector(".btn.primary");
  assert.equal(go.textContent, "Draft the workflow");

  // Nothing said: the error, inline, on the field.
  await fire(form(), "submit");
  const error = form().querySelector(".form-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(error.textContent, "Say what the workflow should do.");
  assert.equal(goal.getAttribute("aria-invalid"), "true");
  assert.deepEqual(asked, []);

  // The model fails: its words, what was typed kept, the form open.
  goal.value = "Fix the login bug, then let me sign it off";
  fail = "copilot's model is busy";
  await fire(form(), "submit");
  assert.equal(error.textContent, fail);
  assert.equal(goal.value, "Fix the login bug, then let me sign it off");
  assert.equal(go.disabled, false);
  assert.equal(go.textContent, "Draft the workflow");
  assert.equal(page.text, text, "the plan unchanged");

  // The agent turns the draft away because it restarts in a moment to finish its upgrade
  // (#1800): its words as a notice to ask again once it's back, not an error on what was typed.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
  goal.removeAttribute("aria-invalid");
  fail = null;
  failWith = Object.assign(new Error(restarting), { status: 503, body: { error: restarting, restarting: true } });
  await fire(form(), "submit");
  failWith = null;
  const notice = error.querySelector(".restarting-notice");
  assert.ok(notice, "a notice, not an error");
  assert.equal(notice.textContent, restarting);
  assert.equal(goal.getAttribute("aria-invalid"), null, "nothing wrong with what was typed");
  assert.equal(goal.value, "Fix the login bug, then let me sign it off");
  assert.equal(go.disabled, false);
  assert.equal(page.text, text, "the plan unchanged");

  // Drafted: the plan replaces this one, shown as its graph, the first step focused.
  fail = null;
  await fire(form(), "submit");
  assert.deepEqual(asked, ["Fix the login bug, then let me sign it off", "Fix the login bug, then let me sign it off", "Fix the login bug, then let me sign it off"]);
  assert.equal(page.text, drafted.plan);
  assert.equal(section.hidden, true, "the form closes");
  assert.equal(button.getAttribute("aria-expanded"), "false");
  const ids = page.box.querySelectorAll(".pd-graph .pg-node").map((g) => g.getAttribute("data-step"));
  assert.deepEqual(ids, plain(G.fromText(drafted.plan).nodes.map((n) => n.id)));
  assert.ok(ids.length > 0, "the drafted plan has steps");
  assert.equal(document.activeElement, page.node(ids[0]));
  assert.match(page.box.querySelector('[role="status"]').textContent, /Drafted the workflow in 2 tries/);
  // Undo brings the plan back.
  await fire(document.activeElement, "keydown", { key: "z", ctrlKey: true });
  assert.equal(page.text, text);

  // Read as a plan for a schedule, which loses its sign-offs (#4486): said with the draft.
  drafted.problems = [{ code: "read_as_for_schedule", error: false, message: "Drafted as a plan for a schedule" }];
  await fire(button, "click");
  form().querySelector("textarea").value = "Triage the issues, for a schedule";
  await fire(form(), "submit");
  assert.match(page.box.querySelector('[role="status"]').textContent, /Drafted the workflow .*\. Drafted as a plan for a schedule\.$/);
  await fire(document.activeElement, "keydown", { key: "z", ctrlKey: true });
  assert.equal(page.text, text);

  // Escape closes the form; its button takes the focus.
  await fire(button, "click");
  const esc = await fire(form().querySelector("textarea"), "keydown", { key: "Escape" });
  assert.ok(esc.defaultPrevented, "not the dialog the editor is in");
  assert.equal(section.hidden, true);
  assert.equal(document.activeElement, button);
  page.box.remove();
}

/// Improve this workflow (stdin: {text, improved}, as POST /api/plans/improve answered for
/// that plan): the suggestions show on a graph, marked, and as a list; nothing changes
/// until one is accepted, and only accepted ones change the plan, each undoable.
async function improveCase() {
  const { text, improved } = JSON.parse(fs.readFileSync(0, "utf8"));
  const [change, add, remove] = ["change", "add", "remove"].map((k) => improved.suggestions.find((s) => s.kind === k));
  assert.ok(change && add && remove, "a change, an addition and a removal");

  // The pure part: the preview has all of them, marked; one made at a time.
  const preview = D.previewSuggestions(text, improved.suggestions);
  assert.deepEqual(plain(preview.marks), { [change.step]: "changed", [add.step]: "added", [remove.step]: "removed" });
  assert.ok(preview.text.includes(change.line) && preview.text.includes(add.line));
  assert.ok(T.parsePlan(preview.text).steps.some((s) => s.id === remove.step), "a step to remove stays, marked");
  assert.equal(ok(D.applySuggestion(text, add)), `${text.replace(/\n$/, "")}\n${add.line}${text.endsWith("\n") ? "\n" : ""}`);
  assert.ok(!T.parsePlan(ok(D.applySuggestion(text, remove))).steps.some((s) => s.id === remove.step));
  assert.match(D.applySuggestion(text, { ...change, step: "ghost", line: "ghost @w:app Boo" }).error, /no step|ghost/i);
  assert.match(D.applySuggestion(text, { ...add, step: change.step, line: change.line }).error, /already a step/);

  const asked = [];
  const page = designer(text, { improve: async (t) => (asked.push(t), improved) });
  const { button, form, section } = flow(page, "improve");
  await fire(button, "click");
  assert.equal(form().querySelector(".btn.primary").textContent, "Suggest changes");
  await fire(form(), "submit");
  assert.deepEqual(asked, [text]);
  assert.equal(page.text, text, "nothing changes until a suggestion is accepted");
  assert.equal(page.sets, 0);
  const items = () => section.querySelectorAll(".pd-suggestion");
  assert.deepEqual(items().map((li) => li.getAttribute("data-mark")), improved.suggestions.map((s) => ({ add: "added", remove: "removed", change: "changed" })[s.kind]));
  assert.match(section.textContent, /suggests 3 changes/);
  // The graph of the plan with all of them: each suggested step marked, in its name too.
  const marked = section.querySelectorAll(".pd-preview .pg-node[data-mark]");
  assert.deepEqual(Object.fromEntries(marked.map((g) => [g.getAttribute("data-step"), g.getAttribute("data-mark")])), plain(preview.marks));
  assert.match(marked.find((g) => g.getAttribute("data-step") === add.step).getAttribute("aria-label"), /Suggested: add it/);
  assert.ok(section.querySelectorAll(".pd-preview .pg-swatch[data-mark]").length === 3, "the legend says what each mark is");
  const actions = (step) => items().find((li) => li.textContent.includes(` step ${step}`)).querySelectorAll("button");

  // Reject the removal: the plan unchanged, the suggestion gone, focus on the next.
  const [, rejectRemove] = actions(remove.step);
  assert.equal(rejectRemove.getAttribute("aria-label"), `Reject: Remove step ${remove.step}`);
  await fire(rejectRemove, "click");
  assert.equal(page.text, text);
  assert.equal(items().length, 2);
  // Accept the change: only it is made.
  const [acceptChange] = actions(change.step);
  assert.equal(acceptChange.getAttribute("aria-label"), `Accept: Change step ${change.step}`);
  await fire(acceptChange, "click");
  const changed = ok(D.applySuggestion(text, change));
  assert.equal(page.text, changed);
  assert.equal(items().length, 1);
  assert.equal(document.activeElement, actions(add.step)[0], "focus on the next suggestion's Accept");
  // Reject the addition: the plan has the change alone.
  await fire(actions(add.step)[1], "click");
  assert.equal(page.text, changed);
  assert.ok(!T.parsePlan(page.text).steps.some((s) => s.id === add.step), "a rejected step isn't added");
  assert.ok(T.parsePlan(page.text).steps.some((s) => s.id === remove.step), "a rejected removal keeps its step");
  assert.match(section.textContent, /You accepted or rejected every suggestion/);
  // The accepted one is undone like any edit.
  await fire(page.button("undo"), "click");
  assert.equal(page.text, text);
  page.box.remove();
}

/// Save as a playbook (stdin: {text}): the plan's {{variables}} said, the name and
/// description asked for; a name already saved (409) offers to replace it. Prints what it
/// saved, for tests/ui.rs to send.
async function saveCase() {
  const { text } = JSON.parse(fs.readFileSync(0, "utf8"));
  const sent = [];
  const page = designer(text, {
    savePlaybook: async (playbook) => {
      sent.push(playbook);
      if (!playbook.replace) {
        const err = new Error("there is already a playbook 'fix-and-ship'; replace it, or choose another name");
        err.status = 409;
        throw err;
      }
      return { name: playbook.name, replaced: true };
    },
  });
  const { button, form, section } = flow(page, "save");
  await fire(button, "click");
  assert.match(section.textContent, /Its variables, asked for when you start a plan from it: \{\{peer\}\}, \{\{change\}\}\./);
  const [name, about] = form().querySelectorAll('input[type="text"]');
  assert.equal(document.activeElement, name);
  assert.ok(form().querySelector(`label[for="${name.id}"]`) && form().querySelector(`label[for="${about.id}"]`));
  const go = form().querySelector(".btn.primary");
  assert.equal(go.textContent, "Save playbook");
  await fire(form(), "submit");
  assert.equal(form().querySelector(".form-error").textContent, "Give the playbook a name.");
  assert.equal(document.activeElement, name);
  name.value = "fix-and-ship";
  about.value = "Fix a bug and ship it";
  const again = form().querySelector(".pd-check");
  assert.equal(again.hidden, true);
  await fire(form(), "submit");
  // Already saved: the server's words, and a box to replace it, focused.
  assert.match(form().querySelector(".form-error").textContent, /already a playbook 'fix-and-ship'/);
  assert.equal(again.hidden, false);
  const replace = again.querySelector('input[type="checkbox"]');
  assert.equal(document.activeElement, replace);
  assert.equal(name.value, "fix-and-ship", "what was typed stays");
  replace.checked = true;
  await fire(form(), "submit");
  assert.equal(section.hidden, true);
  assert.equal(document.activeElement, button);
  assert.match(page.box.querySelector('[role="status"]').textContent, /Replaced the playbook fix-and-ship/);
  assert.equal(page.text, text, "saving changes no plan");
  assert.deepEqual(plain(D.variablesOf(text)), ["peer", "change"]);
  console.log(JSON.stringify({ ...sent[0], replace: false }));
  page.box.remove();
}

const sections = {
  edits: editCases, roundtrip: roundtripCases, editor: editorCases, break: breakCase, marks: marksCase,
  describe: describeCase, improve: improveCase, save: saveCase,
};
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
