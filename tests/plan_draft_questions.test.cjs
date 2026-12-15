// Plan › Draft with a model… (the plan editor's Describe view) and the questions a draft leaves
// open for the owner (#2277: POST /api/plans/draft answers `questions` beside the plan, and
// takes the owner's `answers` with the next draft), run in node: `node
// tests/plan_draft_questions.test.cjs <section>` prints "ok: <section>", and without a section it
// runs them all. Describe loads from ui/index.html on the small fake page of tests/fake-page.cjs,
// with app.js's own functions (tests/app-loader.cjs), its Draft plan wired as the page wires it.
// - `questions`: a draft's questions show in Describe, the plan it drafted in the editor, with a
//   field to answer each; Draft plan sends what the owner answered with the plan and any What
//   should change? note, and asks nothing before it changes the plan; the questions a redraft
//   leaves open show again, and once none is left the plan shows as before; what was answered
//   stays through a refusal, and while the editor closes and opens on the same plan, but
//   another plan, or none, drops the questions;
// - `none`: a draft that asks nothing, or an agent that answers no list, leaves Describe as it
//   was: no questions, no answers in the next request, the plan shown in the view it is edited
//   in, and Replace the plan in the editor? asked before a draft without a note replaces it.
// - `run`: Run plan in the editor starts the plan whatever mode the message box is in, Chat (new)
//   as after a page reload too: it puts the box in Plan, then sends the plan, and the editor's
//   page closes for Tasks, which shows the plan's card. A plan it can't run now (none, or the
//   box still sending) leaves the page open, saying why (#2459).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");
const { Element, Node, document, body, $, fire, mount, newEvent } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
/// Text as it reads: each run of white space one space.
const squash = (text) => String(text).replace(/\s+/g, " ").trim();
const tick = () => new Promise((resolve) => setImmediate(resolve));
/// Whether `node` shows: neither it nor what holds it is hidden.
const shown = (node) => {
  for (let n = node; n instanceof Element; n = n.parentNode) if (n.hidden) return false;
  return true;
};

/// What the drafter asks the owner about the plans below: which peer writes the docs, and
/// whether the export takes archived orders.
const QUESTIONS = ["Which peer should write the docs: w2 or w3?", "Should the export include archived orders?"];
const GOAL = "Export the orders as CSV, with docs";
/// The plans the model drafts, one after another.
const PLAN = [
  "// Drafted by copilot (planner-1): Export the orders as CSV, with docs",
  "core @w1:app verify=test Change src/export.rs: write the orders as CSV",
  "docs @w2:app Change docs/export.md: describe the CSV export",
  "join after core,docs @w1:app apply=core,docs Join the work of core and docs",
  "",
].join("\n");
const REVIEWED = `${PLAN}review after join #qa:app apply=join Review the change\n`;
const OPEN_ONLY = REVIEWED.replace("write the orders as CSV", "write the open orders as CSV");
/// POST /api/plans/draft's answer: the plan, checked, and the questions it leaves open; an agent
/// before #2277 sends no `questions` (`questions` undefined).
const drafted = (plan, questions) => ({
  plan, problems: [], provider: "copilot", model: "planner-1", effort: null, tries: 1, ...(questions ? { questions } : {}),
});
/// GET /api/plans/draft's answer: Copilot signed in, no tracker, no GitHub sign-in.
const OPTIONS = { providers: [{ provider: "copilot", model: "planner-1" }], tracker: null, github_signed_in: false, max_goal: 4000 };

/// The Describe view on the fake page, beside the plan editor's text box and the Plan box it
/// opens on, its Draft plan wired as the page does: the requests it sends (`requests`, each
/// `METHOD path` with its body), what the agent answers them with (`answer`, set by the cases),
/// the toasts it shows, the questions it asks first (`asked`, each answered OK) and the editor's
/// views it shows (`views`; Describe draws itself as the editor's view does).
function describeView() {
  mount(index, "form", 'class="plan-describe" id="plan-describe"');
  for (const [tag, id] of [["textarea", "plan-editor-text"], ["textarea", "composer-input"], ["section", "plan-editor-page"],
    ["h1", "plan-editor-h"], ["p", "plan-editor-what"], ["p", "plan-editor-error"]]) {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    body.append(node);
  }
  $("#plan-editor-page").hidden = true;
  const page = {
    requests: [], toasts: [], asked: [], views: [],
    answer: (request) => assert.fail(`no request was expected: ${request.at}`),
  };
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout,
    Event: function Event(type) {
      return newEvent(type);
    },
  }, ...["let tracker = null;", "let planDrafting", "let draftListState", "let draftTree"].map(statement),
  slice('$("#plan-describe").addEventListener("submit"', '$("#plan-draft-cancel")'));
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      page.requests.push(request);
      const { status = 200, body: answered } = await page.answer(request);
      if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
      return JSON.parse(JSON.stringify(answered));
    },
    toast: (text, kind) => page.toasts.push(kind ? `${kind}: ${text}` : text),
    confirmDialog: async (question) => {
      page.asked.push(question.title);
      return true;
    },
    draftModelPicker: { selected: () => ({ model: "planner-1", effort: null }) },
    renderPlanDraftModels() {}, syncPlanDraftImages() {}, planDraftImages: () => null, showPlanHint() {},
    planBuilder: {
      view: () => "text",
      reset() {},
      // As the editor's own does: Describe takes the focus unless the page's heading gets it.
      setView: (view, { focus = true } = {}) => {
        page.views.push(view);
        if (view === "describe") sandbox.showPlanDescribe({ focus });
      },
    },
    editorTrack: { sync() {} }, syncEditorModels() {}, syncEditorKind() {}, PLAN_SUGGEST_SOURCES: {},
    state: { me: null, playbook: null },
  });
  vm.runInContext(fs.readFileSync(path.join(ui, "plan-text.js"), "utf8"), sandbox, { filename: "plan-text.js" });
  page.sandbox = sandbox;
  return page;
}

const editor = () => $("#plan-editor-text");
const box = () => $("#plan-draft-questions");
const fields = () => box().querySelectorAll("textarea");
/// The questions Describe shows, as the owner reads them: each by its field's label, with what
/// its field holds; none while they don't show.
const questionsShown = () => (shown(box()) ? fields().map((field) => {
  const label = box().querySelectorAll("label").find((l) => l.getAttribute("for") === field.id);
  return [label.textContent, field.value];
}) : []);
/// Presses Draft plan, and waits for the answer to be shown.
const draft = () => fire($("#plan-describe"), "submit");

// ---------- the questions a draft leaves open, and the answers sent with the redraft ----------
async function questionsCases() {
  const page = describeView();
  const { sandbox, requests, toasts, asked, views } = page;
  page.answer = () => ({ body: OPTIONS });

  // Describe opens on an empty editor: no questions, the goal focused.
  await sandbox.showPlanDescribe();
  assert.deepEqual(requests.map((r) => r.at), ["GET /api/plans/draft"]);
  assert.equal(shown(box()), false);
  assert.equal(document.activeElement, $("#plan-draft-goal"));

  // The model drafts the plan, and asks two questions none of the goal and the owner's decisions
  // settles: the plan goes into the editor, and Describe stays, the questions in it, each over
  // the field for its answer and described by what answering does, the first one's field
  // focused, What should change? under them for the plan the editor holds now.
  $("#plan-draft-goal").value = GOAL;
  page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
  await draft();
  assert.deepEqual(requests.at(-1), { at: "POST /api/plans/draft", body: { goal: GOAL, provider: "copilot", model: "planner-1" } });
  assert.equal(editor().value, PLAN);
  assert.deepEqual(questionsShown(), QUESTIONS.map((q) => [q, ""]));
  assert.equal(box().querySelector("legend").textContent, "The model's questions");
  assert.equal(squash($("#plan-draft-questions-hint").textContent), "The draft leaves these open. Answer what you can and press"
    + " Draft plan: the model gets the plan in the editor and your answers, as your decisions, and writes the whole plan again."
    + " A question you leave empty stays open.");
  assert.ok(fields().every((f) => f.getAttribute("aria-describedby") === "plan-draft-questions-hint" && f.getAttribute("maxlength") === "4000"));
  assert.deepEqual(views, [], "Describe stays");
  assert.equal(document.activeElement, fields()[0]);
  assert.ok(shown($("#plan-draft-note-field")));
  assert.deepEqual(toasts, ["Drafted in 1 try, with 2 questions for you: answer them to have it drafted again, or review the plan, then run it"]);
  assert.deepEqual([$("#plan-draft-submit").disabled, $("#plan-draft-submit").textContent], [false, "Draft plan"]);

  // The owner answers the first, leaves the second open, and says what should change: Draft plan
  // sends the plan with the note and the answer, the question it answers as the draft asked it,
  // and asks nothing before the plan changes. The question the redraft leaves open shows again,
  // with an empty field, and What should change? is empty again.
  fields()[0].value = "  w3, which has the docs folder ";
  $("#plan-draft-note").value = "Add a review by #qa before the pull request";
  page.answer = () => ({ body: drafted(REVIEWED, [QUESTIONS[1]]) });
  await draft();
  assert.deepEqual(requests.at(-1).body, {
    goal: GOAL, provider: "copilot", model: "planner-1", plan: PLAN.trim(), note: "Add a review by #qa before the pull request",
    answers: [{ question: QUESTIONS[0], answer: "w3, which has the docs folder" }],
  });
  assert.deepEqual(asked, []);
  assert.equal(editor().value, REVIEWED);
  assert.deepEqual(questionsShown(), [[QUESTIONS[1], ""]]);
  assert.equal($("#plan-draft-note").value, "");
  assert.equal(toasts.at(-1), "Drafted in 1 try, with 1 question for you: answer it to have it drafted again, or review the plan, then run it");

  // Refused, the answer stays as typed, the error in the agent's words.
  fields()[0].value = "No: open orders only";
  page.answer = () => ({ status: 400, body: { error: "the model's provider is busy: try again in a minute" } });
  await draft();
  assert.equal($("#plan-draft-error").textContent, "the model's provider is busy: try again in a minute");
  assert.deepEqual(questionsShown(), [[QUESTIONS[1], "No: open orders only"]]);
  assert.equal(editor().value, REVIEWED);

  // Answers alone say what should change: the plan goes with them and no note. The redraft
  // settles everything: the questions go, and the plan shows in the view it is edited in.
  page.answer = () => ({ body: drafted(OPEN_ONLY, []) });
  await draft();
  assert.deepEqual(requests.at(-1).body, {
    goal: GOAL, provider: "copilot", model: "planner-1", plan: REVIEWED.trim(),
    answers: [{ question: QUESTIONS[1], answer: "No: open orders only" }],
  });
  assert.deepEqual(asked, []);
  assert.equal(editor().value, OPEN_ONLY);
  assert.deepEqual([shown(box()), fields().length], [false, 0]);
  assert.deepEqual(views, ["text"]);
  assert.equal(toasts.at(-1), "Drafted in 1 try: review the plan, then run it");

  // A new draft, from the goal, in place of the plan (asked first, as before), asks both again.
  // The editor closes, the plan going back to the Plan box, and Draft with a model… opens its
  // page again on the same plan, the page's heading focused: the questions are still there,
  // with what was answered; chosen again, Describe focuses the first one not answered yet.
  page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
  await draft();
  assert.deepEqual(asked, ["Replace the plan in the editor?"]);
  assert.equal(requests.at(-1).body.plan, undefined);
  fields()[1].value = "Yes, all of them";
  $("#composer-input").value = editor().value;
  page.answer = () => ({ body: OPTIONS });
  sandbox.openPlanDraft();
  await tick();
  assert.equal(views.at(-1), "describe");
  assert.deepEqual(questionsShown(), [[QUESTIONS[0], ""], [QUESTIONS[1], "Yes, all of them"]]);
  assert.equal(document.activeElement, $("#plan-editor-h"));
  await sandbox.showPlanDescribe();
  assert.equal(document.activeElement, fields()[0]);

  // With the editor emptied, they don't show, and no answer goes with a new draft.
  editor().value = "";
  await sandbox.showPlanDescribe();
  assert.equal(shown(box()), false);
  assert.equal(document.activeElement, $("#plan-draft-goal"));
  page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
  await draft();
  assert.deepEqual(requests.at(-1).body, { goal: GOAL, provider: "copilot", model: "planner-1" });
  assert.deepEqual(questionsShown(), QUESTIONS.map((q) => [q, ""]));

  // Another plan in the Plan box (a playbook, a plan typed there) when the editor opens again:
  // the questions about the drafted plan go.
  $("#composer-input").value = "other @w1:app Do something else";
  page.answer = () => ({ body: OPTIONS });
  sandbox.openPlanDraft();
  await tick();
  assert.equal(editor().value, "other @w1:app Do something else");
  assert.deepEqual([shown(box()), fields().length], [false, 0]);
  assert.equal(document.activeElement, $("#plan-editor-h"));
}

// ---------- no questions: Describe as before ----------
async function noneCases() {
  const page = describeView();
  const { sandbox, requests, toasts, asked, views } = page;
  page.answer = () => ({ body: OPTIONS });
  await sandbox.showPlanDescribe();

  // An agent from before #2277 answers no list, and one since an empty one: either way, the plan
  // goes into the editor and shows in the view it is edited in, and Describe has no questions.
  for (const [at, questions] of [[1, undefined], [2, []]]) {
    editor().value = "";
    $("#plan-draft-goal").value = GOAL;
    page.answer = () => ({ body: drafted(PLAN, questions) });
    await draft();
    assert.deepEqual(requests.at(-1), { at: "POST /api/plans/draft", body: { goal: GOAL, provider: "copilot", model: "planner-1" } });
    assert.equal(editor().value, PLAN);
    assert.deepEqual([shown(box()), fields().length], [false, 0]);
    assert.deepEqual(views, Array(at).fill("text"));
    assert.equal(toasts.at(-1), "Drafted in 1 try: review the plan, then run it");
  }

  // Back in Describe, the plan in the editor: What should change? is focused, and a note goes
  // with the plan, with no answers.
  page.answer = () => ({ body: OPTIONS });
  await sandbox.showPlanDescribe();
  assert.equal(shown(box()), false);
  assert.equal(document.activeElement, $("#plan-draft-note"));
  $("#plan-draft-note").value = "Add a review by #qa";
  page.answer = () => ({ body: drafted(REVIEWED, []) });
  await draft();
  assert.deepEqual(requests.at(-1).body, { goal: GOAL, provider: "copilot", model: "planner-1", plan: PLAN.trim(), note: "Add a review by #qa" });
  // Without a note, the draft replaces the plan, asked first.
  await draft();
  assert.deepEqual(asked, ["Replace the plan in the editor?"]);
  assert.deepEqual(requests.at(-1).body, { goal: GOAL, provider: "copilot", model: "planner-1" });
}

// ---------- Run plan, whatever mode the message box is in (#2459) ----------
async function runCases() {
  // The message box with its mode switch as the page has it, and the plan editor; app.js's own
  // Run plan and Send (submitComposer), the agent's answers played by a fake api.
  mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
  const make = (tag, id, parent = body) => {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    parent.append(node);
    return node;
  };
  const composer = make("textarea", "composer-input");
  make("button", "send-btn").append(document.createElement("span"));
  make("div", "plan-problems");
  const page = make("section", "plan-editor-page");
  page.hidden = true;
  make("h1", "plan-editor-h", page);
  make("p", "plan-editor-what", page);
  const editor = make("textarea", "plan-editor-text", page);
  const error = make("p", "plan-editor-error", page);
  const run = make("button", "plan-editor-run", page);
  run.textContent = "Run plan";
  const requests = [];
  const toasts = [];
  const revealed = [];
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout,
    Event: function Event(type) {
      return newEvent(type);
    },
    state: { mode: "chat", playbook: null, tasks: [] }, chat: { active: "new" }, composerBusy: false, authLost: false,
    developState: { editing: null },
  });
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      requests.push({ at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null });
      // Run plan's button says so while the plan starts.
      assert.deepEqual([run.disabled, run.getAttribute("aria-disabled"), run.textContent], [false, "true", "Starting…"]);
      sandbox.state.tasks.push({ id: requests.length, plan: 7 });
      return { plan: 7, steps: { core: 1, docs: 2 } };
    },
    toast: (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text),
    taskGroupsReveal: (key) => revealed.push(key),
    checkPlan: async () => true,
    renderTaskOptions() {}, updateComposer() {},
    planBuilder: { ready: () => true }, editorTrack: { ready: () => true }, planTrack: { ready: () => true },
  });
  const modes = () => $(".segmented").querySelectorAll('[role="radio"]')
    .map((b) => [b.dataset.mode, b.getAttribute("aria-checked")]);
  const open = (text) => {
    editor.value = text;
    sandbox.planEditorShow("text");
  };

  // A plan it can't run now: the page stays and says why, nothing is sent, and the message box
  // stays in Chat.
  open("  ");
  assert.equal(sandbox.runPlanEditor(), null);
  assert.equal(error.textContent, "Write a plan first: the editor is empty.");
  open(PLAN);
  sandbox.composerBusy = true;
  assert.equal(sandbox.runPlanEditor(), null);
  assert.equal(error.textContent, "The message box is still sending: run the plan once it has sent.");
  sandbox.composerBusy = false;
  assert.ok(!page.hidden);
  assert.equal(editor.value, PLAN);
  assert.deepEqual([requests, toasts, sandbox.state.mode], [[], [], "chat"]);

  // In Chat (new), as after a page reload, Run plan starts the plan: the box goes to Plan first,
  // the plan is sent as Plan's Send sends it, and the page closes for Tasks, which shows the
  // started plan's card.
  await sandbox.runPlanEditor();
  assert.equal(sandbox.state.mode, "plan");
  assert.deepEqual(modes(), [["chat", "false"], ["task", "false"], ["plan", "true"], ["develop", "false"]]);
  assert.equal(page.hidden, true);
  assert.equal(error.textContent, "");
  assert.deepEqual([run.disabled, run.getAttribute("aria-disabled"), run.textContent], [false, null, "Run plan"]);
  assert.deepEqual(requests, [{ at: "POST /api/plans", body: { text: PLAN.trim() } }]);
  assert.deepEqual(toasts, ["Plan started: 2 steps"]);
  assert.deepEqual(revealed, ["plan:7"]);
  assert.equal(composer.value, "", "the plan left the message box as it started");
  assert.equal(editor.value, "", "and the editor");

  // From Run task too; in Plan already, it stays there.
  for (const mode of ["task", "plan"]) {
    sandbox.setComposerMode(mode);
    open(REVIEWED);
    await sandbox.runPlanEditor();
    assert.equal(sandbox.state.mode, "plan");
    assert.deepEqual(requests.at(-1), { at: "POST /api/plans", body: { text: REVIEWED.trim() } });
    assert.equal(page.hidden, true);
  }
  assert.equal(requests.length, 3);
}

const sections = { questions: questionsCases, none: noneCases, run: runCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  for (const name of chosen) {
    assert.ok(sections[name], `say which section to run: ${Object.keys(sections).join(", ")}`);
    // Each section on a page of its own.
    body.replaceChildren();
    document.activeElement = body;
    await sections[name]();
    console.log(`ok: ${name}`);
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
