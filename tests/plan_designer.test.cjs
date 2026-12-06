// Cases for the workflow designer (ui/plan-designer.js), run by tests/ui.rs, one section at
// a time: `edits`: each graph edit gives the expected plan text and keeps its comments;
// `roundtrip`: a plan goes from text to graph to text unchanged; `editor`: the designer on
// the small fake page of tests/fake-page.cjs, from the keyboard, with undo and redo;
// `break`: prints an edit that breaks a plan, for tests/ui.rs to check; `marks`: given that
// text and its check (JSON on stdin), the check's problem shows on its node and in the
// panel. Each prints "ok: <section>" (`break` prints the text first).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, document, fire } = require("./fake-page.cjs");

const root = path.join(__dirname, "..");
const ui = path.join(root, "ui");
const sandbox = { document, setTimeout, clearTimeout, console };
vm.createContext(sandbox);
for (const file of ["plan-text.js", "plan-graph.js", "plan-designer.js"]) {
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

async function editorCases() {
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
  for (const key of ["name", "target", "using", "model", "effort", "verify", "timeout", "issue", "skill", "context", "task"]) {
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

const sections = { edits: editCases, roundtrip: roundtripCases, editor: editorCases, break: breakCase, marks: marksCase };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
