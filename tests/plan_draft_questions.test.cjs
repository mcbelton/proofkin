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
//   stays through a refusal, and another plan, or none, drops the questions; every draft sends
//   the answers of the session's earlier rounds again (#2728), folded under "Your earlier
//   answers (N)";
// - `session` (#2728): after two rounds of questions, the second redraft carries every answer,
//   the earlier ones in `earlier_answers`, oldest first, a question asked again once with its
//   latest answer; closing the editor ends the drafting session, so the next one carries no
//   earlier answers, and no answer was ever written to the browser's storage or cookies; a
//   `// decision:` line a redraft dropped, in that session or after the editor opens again,
//   shows as the draft's problem in the editor's check, until the plan has it again;
// - `none`: a draft that asks nothing, or an agent that answers no list, leaves Describe as it
//   was: no questions, no answers in the next request, the plan shown in the view it is edited
//   in, and Replace the plan in the editor? asked before a draft without a note replaces it.
// - `restart` (#2894): a clear break starts a new drafting session, whose next draft sends none
//   of the earlier answers, Describe saying so until it finishes: another issue named, or the
//   issue cleared, the goal emptied before a new one is typed (after a draft from the issue
//   alone too), or Start over; a break while a draft runs leaves the questions it comes back
//   with unsent; a What should change? note left from before a break goes with the old session,
//   so the next draft sends neither it nor the old plan; changing the goal's words, or an issue
//   field naming no issue, keeps them;
// - `discard` (#2894): drafted from Board items for an issue, with an older draft kept in the
//   browser naming another, then Discard changes: Describe and the kept draft keep the Board
//   item's issue, and the older one never comes back;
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
    ["h1", "plan-editor-h"], ["p", "plan-editor-what"], ["p", "plan-editor-error"], ["div", "plan-editor-check"]]) {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    body.append(node);
  }
  $("#plan-editor-page").hidden = true;
  const page = {
    requests: [], ids: [], toasts: [], asked: [], views: [],
    answer: (request) => assert.fail(`no request was expected: ${request.at}`),
  };
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, setInterval, clearInterval,
    Event: function Event(type) {
      return newEvent(type);
    },
  }, ...["let tracker = null;", "let planDrafting", "let draftListState", "let draftTree"].map(statement),
  slice('$("#plan-describe").addEventListener("submit"', '$("#plan-draft-cancel")'),
  // However the editor's page closes, as the page wires it.
  slice('$("#plan-editor-page").addEventListener("close"', '$("#plan-editor-run").addEventListener'));
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      // Drafting's own defaults and each draft's id (#4403) are tests/plan_draft_run.test.cjs's.
      if (request.at === "GET /api/plans/draft/defaults") return { model: null, effort: "high", usual: [] };
      if (request.at === "POST /api/plans/draft") {
        const { id, ...rest } = request.body;
        assert.ok(id && !page.ids.includes(id), "each draft goes with a new id");
        page.ids.push(id);
        request.body = rest;
      }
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
    draftModelPicker: { selected: () => ({ model: "planner-1", effort: null }), runsAt: () => null },
    renderPlanDraftModels() {}, syncPlanDraftImages() {}, planDraftImages: () => null, showPlanHint() {},
    renderPlanExplain() {}, schedulePlanCheck() {},
    planBuilder: {
      view: () => "text",
      reset() {},
      active: () => false,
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
/// The session's earlier answers as Describe shows them: the fold's summary, and each question
/// with its answer; none while they don't show.
const earlierShown = () => {
  const fold = $("#plan-draft-earlier");
  if (!shown(fold)) return [];
  return [$("#plan-draft-earlier-summary").textContent,
    $("#plan-draft-earlier-list").querySelectorAll("li").map((li) => li.querySelectorAll("p").map((p) => p.textContent))];
};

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

  // Answers alone say what should change: the plan goes with them and no note, and the answer
  // of the round before goes again as an earlier answer. The redraft settles everything: the
  // questions go, and the plan shows in the view it is edited in; both answers show folded
  // under Your earlier answers.
  page.answer = () => ({ body: drafted(OPEN_ONLY, []) });
  await draft();
  assert.deepEqual(requests.at(-1).body, {
    goal: GOAL, provider: "copilot", model: "planner-1", plan: REVIEWED.trim(),
    answers: [{ question: QUESTIONS[1], answer: "No: open orders only" }],
    earlier_answers: [{ question: QUESTIONS[0], answer: "w3, which has the docs folder" }],
  });
  assert.deepEqual(asked, []);
  assert.equal(editor().value, OPEN_ONLY);
  assert.deepEqual([shown(box()), fields().length], [false, 0]);
  assert.deepEqual(views, ["text"]);
  assert.equal(toasts.at(-1), "Drafted in 1 try: review the plan, then run it");
  const EARLIER = [
    { question: QUESTIONS[0], answer: "w3, which has the docs folder" },
    { question: QUESTIONS[1], answer: "No: open orders only" },
  ];
  assert.deepEqual(earlierShown(), ["Your earlier answers (2)", EARLIER.map((a) => [a.question, a.answer])]);

  // A new draft, from the goal, in place of the plan (asked first, as before), asks both again,
  // and still carries the session's earlier answers. Describe chosen again focuses the first
  // question not answered yet.
  page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
  await draft();
  assert.deepEqual(asked, ["Replace the plan in the editor?"]);
  assert.equal(requests.at(-1).body.plan, undefined);
  assert.deepEqual(requests.at(-1).body.earlier_answers, EARLIER);
  fields()[1].value = "Yes, all of them";
  page.answer = () => ({ body: OPTIONS });
  await sandbox.showPlanDescribe();
  assert.equal(document.activeElement, fields()[0]);

  // With the editor emptied, the questions don't show, and no answer of theirs goes with a new
  // draft: only the session's earlier ones.
  editor().value = "";
  await sandbox.showPlanDescribe();
  assert.equal(shown(box()), false);
  assert.equal(document.activeElement, $("#plan-draft-goal"));
  page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
  await draft();
  assert.deepEqual(requests.at(-1).body, { goal: GOAL, provider: "copilot", model: "planner-1", earlier_answers: EARLIER });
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

// ---------- one drafting session: every answer, until the editor closes (#2728) ----------
async function sessionCases() {
  const page = describeView();
  const { sandbox, requests } = page;
  // The browser's storage and cookies, each write kept: no answer ever goes there.
  const written = [];
  const storage = (name) => {
    const items = new Map();
    return {
      getItem: (key) => (items.has(key) ? items.get(key) : null),
      setItem: (key, value) => {
        written.push(`${name} ${key}=${value}`);
        items.set(key, String(value));
      },
      removeItem: (key) => items.delete(key),
      key: (at) => [...items.keys()][at] ?? null,
      get length() {
        return items.size;
      },
    };
  };
  Object.assign(sandbox, { localStorage: storage("localStorage"), sessionStorage: storage("sessionStorage") });
  Object.defineProperty(document, "cookie", {
    configurable: true, get: () => "", set: (value) => written.push(`cookie ${value}`),
  });
  const ANSWERS = ["w3, which has the docs folder", "No: open orders only", "Yes, with a header row", "Yes, archived ones too"];
  const HEADER = "Should the CSV start with a header row?";
  const DECISION = "// decision: w3 writes the docs";
  const DECIDED = `${DECISION}\n${REVIEWED}`;
  // The draft's problem for the `// decision:` line it dropped, as the agent answers it, which
  // the check of the plan's text alone can't find.
  const DROPPED = {
    step: null, code: "dropped_decision", error: false, details: [DECISION],
    message: "The redraft dropped the owner's decision \"w3 writes the docs\": put its line back, or run the plan with the change",
  };
  const ask = { goal: GOAL, provider: "copilot", model: "planner-1" };
  try {
    // Draft with a model… opens the editor's page on an empty Plan box: no earlier answers.
    page.answer = () => ({ body: OPTIONS });
    sandbox.openPlanDraft();
    await tick();
    assert.ok(shown($("#plan-editor-page")));
    assert.deepEqual(earlierShown(), []);
    $("#plan-draft-goal").value = GOAL;
    page.answer = () => ({ body: drafted(PLAN, QUESTIONS) });
    await draft();
    assert.deepEqual(requests.at(-1).body, ask);

    // Round 1's questions answered: the redraft carries both, asks one more, and asks the
    // second again. Both show folded under Your earlier answers, below them.
    fields()[0].value = ANSWERS[0];
    fields()[1].value = ANSWERS[1];
    page.answer = () => ({ body: drafted(DECIDED, [HEADER, QUESTIONS[1]]) });
    await draft();
    const first = QUESTIONS.map((question, at) => ({ question, answer: ANSWERS[at] }));
    assert.deepEqual(requests.at(-1).body, { ...ask, plan: PLAN.trim(), answers: first });
    assert.deepEqual(questionsShown(), [[HEADER, ""], [QUESTIONS[1], ""]]);
    assert.deepEqual(earlierShown(), ["Your earlier answers (2)", first.map((a) => [a.question, a.answer])]);
    assert.equal($("#plan-draft-earlier").hasAttribute("open"), false, "folded");

    // Round 2's questions answered: the second redraft carries every answer of the session,
    // those on show in `answers` and round 1's in `earlier_answers`, oldest first. The question
    // answered again shows once after it, with its new answer.
    fields()[0].value = ANSWERS[2];
    fields()[1].value = ANSWERS[3];
    // The draft's check found a problem too, which the check of the plan's text finds, or not,
    // itself: the editor shows that one as the check says now.
    const fixed = { step: "docs", error: true, message: "w2 isn't connected" };
    page.answer = () => ({ body: { ...drafted(OPEN_ONLY, []), problems: [fixed, DROPPED] } });
    await draft();
    const second = [{ question: HEADER, answer: ANSWERS[2] }, { question: QUESTIONS[1], answer: ANSWERS[3] }];
    assert.deepEqual(requests.at(-1).body, { ...ask, plan: DECIDED.trim(), answers: second, earlier_answers: first });
    assert.deepEqual(earlierShown(), ["Your earlier answers (3)", [first[0], ...second].map((a) => [a.question, a.answer])]);

    // That redraft dropped round 1's `// decision:` line: the editor's check, before Run plan,
    // shows the draft's warning for it with its own, until the plan has the line again. It is a
    // warning, so a decision the owner changed on purpose doesn't keep the plan from running.
    page.answer = (request) => {
      assert.equal(request.at, "POST /api/plans/check");
      return { body: { ok: true, problems: [], steps: 4, claims: 0 } };
    };
    // The check's line, and each problem as it reads: its kind and its message.
    const checked = async () => {
      await sandbox.checkPlan(editor().value, $("#plan-editor-check"), editor());
      const box = $("#plan-editor-check");
      const items = box.querySelector("ul")?.children ?? [];
      return [box.querySelector("p").textContent, items.map((li) => li.childNodes.slice(0, 2).map((n) => n.textContent).join(""))];
    };
    assert.deepEqual(await checked(), ["Ready to run, with warnings:", [`Warning: ${DROPPED.message}`]]);
    editor().value = `${editor().value}\n  ${DECISION}\n`;
    assert.deepEqual(await checked(), ["✓ Ready to run: 4 steps, 0 claims", []]);

    // The editor closes: the session ends, its answers and questions forgotten, the plan back in
    // the Plan box.
    sandbox.planEditorLeave();
    assert.equal(shown($("#plan-editor-page")), false);
    assert.equal($("#composer-input").value, editor().value);
    assert.deepEqual([earlierShown(), questionsShown()], [[], []]);

    // Opened again, a redraft carries no earlier answers, only the plan with its `// decision:`
    // line; one that drops the line still shows the problem in the editor's check.
    page.answer = () => ({ body: OPTIONS });
    sandbox.openPlanDraft();
    await tick();
    assert.deepEqual(earlierShown(), []);
    const reopened = editor().value;
    assert.ok(reopened.includes(DECISION));
    $("#plan-draft-note").value = "Add a review by #qa";
    page.answer = () => ({ body: { ...drafted(REVIEWED, []), problems: [DROPPED] } });
    await draft();
    assert.deepEqual(requests.at(-1).body, { ...ask, plan: reopened.trim(), note: "Add a review by #qa" });
    page.answer = () => ({ body: { ok: true, problems: [], steps: 4, claims: 0 } });
    assert.deepEqual(await checked(), ["Ready to run, with warnings:", [`Warning: ${DROPPED.message}`]]);

    // A redraft dropped a part: every check of the editor's text, edited or not, sends the
    // revision, with the note and answers that asked for it, and that it was for a schedule
    // (#4486), for the agent to say which parts the text still lacks (#4030).
    const part = { step: null, code: "dropped_part", error: false, message: "The redraft dropped step review." };
    $("#plan-draft-note").value = "Mention CSV";
    page.answer = () => ({ body: drafted(REVIEWED, [QUESTIONS[1]]) });
    await draft();
    fields()[0].value = ANSWERS[1];
    $("#plan-draft-note").value = "Use open orders only";
    const previous = editor().value.trim();
    page.answer = () => ({ body: { ...drafted(PLAN, []), problems: [part], for_schedule: true } });
    await draft();
    const answers = [{ question: QUESTIONS[1], answer: ANSWERS[1] }];
    const revision = { previous, drafted: PLAN, note: "Use open orders only", answers, for_schedule: true };
    page.answer = ({ body: sent }) => ({
      body: { ok: true, problems: sent.text.includes("review after") ? [] : [part], steps: 4, claims: 0 },
    });
    for (const text of [PLAN, PLAN.replace("the orders", "the open orders")]) {
      editor().value = text;
      assert.deepEqual(await checked(), ["Ready to run, with warnings:", [`Warning: ${part.message}`]]);
      assert.deepEqual(requests.at(-1).body, { text, revision });
    }
    editor().value = REVIEWED;
    assert.deepEqual(await checked(), ["✓ Ready to run: 4 steps, 0 claims", []]);
    // The Plan box's own check sends no revision, nor does the editor's after a redraft that
    // drops nothing.
    await sandbox.checkPlan(PLAN, $("#plan-editor-check"), $("#composer-input"));
    assert.deepEqual(requests.at(-1).body, { text: PLAN });
    $("#plan-draft-note").value = "Use open orders only";
    page.answer = () => ({ body: drafted(OPEN_ONLY, []) });
    await draft();
    page.answer = () => ({ body: { ok: true, problems: [], steps: 4, claims: 0 } });
    await checked();
    assert.deepEqual(requests.at(-1).body, { text: OPEN_ONLY });

    // Only the words of the request made the draft one for a schedule: every check says so.
    const read = { step: null, code: "read_as_for_schedule", error: false, message: "Drafted as a plan for a schedule" };
    $("#plan-draft-note").value = "Write it for a schedule";
    page.answer = () => ({ body: { ...drafted(OPEN_ONLY, []), problems: [read] } });
    await draft();
    page.answer = () => ({ body: { ok: true, problems: [], steps: 4, claims: 0 } });
    assert.deepEqual(await checked(), ["Ready to run, with warnings:", [`Warning: ${read.message}`]]);

    // The editor kept its work in the browser's storage all along, but never an answer.
    assert.ok(written.some((w) => w.startsWith("localStorage p2pagents-plan-draft=")));
    for (const answer of ANSWERS) assert.ok(!written.some((w) => w.includes(answer)), `${answer} was never stored`);
  } finally {
    delete document.cookie;
  }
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

// ---------- a new drafting session on a clear break (#2894) ----------
async function restartCases() {
  const page = describeView();
  const { sandbox, requests, asked } = page;
  // Signed in to GitHub, so Describe takes an issue.
  const SIGNED = { ...OPTIONS, github_signed_in: true, tracker: "acme/app" };
  const note = () => $("#plan-draft-session-note");
  const restart = () => $("#plan-draft-restart");
  const ask = { goal: GOAL, provider: "copilot", model: "planner-1" };
  // Opens the editor on Describe, a new session, with `issue` in its issue field.
  const open = async (issue) => {
    page.answer = () => ({ body: SIGNED });
    sandbox.openPlanDraft();
    await tick();
    $("#plan-draft-issue").value = issue;
    $("#plan-draft-goal").value = GOAL;
  };
  // Draft plan, answered with `answer`: what Describe's note said while the request ran.
  const draftSaying = async (answer) => {
    let said = null;
    page.answer = () => {
      said = note().textContent;
      return { body: answer };
    };
    await draft();
    return said;
  };
  // The session's first draft asks two questions, the first answered and drafted again, the
  // second answered and still on show: one earlier answer, one on show.
  const answerTwice = async (issue) => {
    assert.equal(await draftSaying(drafted(PLAN, QUESTIONS)), "");
    assert.deepEqual(requests.at(-1).body, issue ? { ...ask, issue } : ask);
    assert.equal(restart().hidden, false, "Start over shows with the draft's questions");
    fields()[0].value = "w3, which has the docs folder";
    await draftSaying(drafted(REVIEWED, [QUESTIONS[1]]));
    assert.deepEqual(requests.at(-1).body.answers, [{ question: QUESTIONS[0], answer: "w3, which has the docs folder" }]);
    fields()[0].value = "No: open orders only";
    assert.deepEqual(earlierShown()[0], "Your earlier answers (1)");
  };
  const leave = () => sandbox.planEditorLeave();

  // A draft for #1, its questions answered; then #2 named and Draft plan pressed: a new session.
  // The request carries neither #1's earlier answers nor those on show, nor the plan drafted for
  // #1, which it replaces (asked first); while it runs, Describe says why, until it finishes.
  await open("#1");
  await answerTwice("#1");
  $("#plan-draft-issue").value = "#2";
  const said = await draftSaying(drafted(PLAN, QUESTIONS));
  assert.equal(said, "Your answers to the draft for #1 aren't sent with this one");
  assert.deepEqual(requests.at(-1).body, { ...ask, issue: "#2" });
  assert.deepEqual(asked, ["Replace the plan in the editor?"]);
  assert.equal(note().textContent, "", "until the next draft finishes");
  assert.deepEqual(earlierShown(), []);
  assert.deepEqual(questionsShown(), QUESTIONS.map((q) => [q, ""]));
  leave();

  // A note in What should change? after a draft for #1, then #2 named and Draft plan pressed:
  // the note asked to change #1's plan, so it goes with the old session, and the request carries
  // neither the note nor #1's plan with its `// decision:` lines; replacing it is asked first.
  await open("#1");
  await answerTwice("#1");
  $("#plan-draft-note").value = "Add a review by #qa";
  $("#plan-draft-issue").value = "#2";
  const askedBefore = asked.length;
  await draftSaying(drafted(PLAN, []));
  assert.deepEqual(requests.at(-1).body, { ...ask, issue: "#2" });
  assert.deepEqual(asked.slice(askedBefore), ["Replace the plan in the editor?"]);
  leave();

  // #2 named while the draft for #1 runs: the plan and questions it comes back with are #1's,
  // so answers to them don't go with the next draft, for #2, either; the note stays till then.
  await open("#1");
  await answerTwice("#1");
  page.answer = () => {
    $("#plan-draft-issue").value = "#2";
    $("#plan-draft-issue").dispatchEvent(newEvent("change"));
    return { body: drafted(OPEN_ONLY, QUESTIONS) };
  };
  await draft();
  assert.equal(requests.at(-1).body.issue, "#1");
  assert.equal(note().textContent, "Your answers to the draft for #1 aren't sent with this one");
  assert.deepEqual([earlierShown(), questionsShown().length], [[], 2]);
  fields()[0].value = "w2";
  assert.equal(await draftSaying(drafted(PLAN, [])), "Your answers to the draft for #1 aren't sent with this one");
  assert.deepEqual(requests.at(-1).body, { ...ask, issue: "#2" });
  assert.equal(note().textContent, "");
  leave();

  // The issue field cleared after a draft for #1: a new session as soon as it changes, Describe
  // saying so, Start over and the earlier answers gone; the next draft carries none of them.
  await open("#1");
  await answerTwice("#1");
  $("#plan-draft-issue").value = "";
  await fire($("#plan-draft-issue"), "change");
  assert.equal(note().textContent, "Your answers to the draft for #1 aren't sent with this one");
  assert.equal(note().getAttribute("role"), "status");
  assert.deepEqual([earlierShown(), questionsShown(), restart().hidden], [[], [], true]);
  assert.equal(await draftSaying(drafted(PLAN, [])), "Your answers to the draft for #1 aren't sent with this one");
  assert.deepEqual(requests.at(-1).body, ask);
  assert.equal(note().textContent, "");
  leave();

  // With no issue, changing the goal's words keeps the session: the next draft still carries
  // the earlier answers, and those on show.
  await open("");
  await answerTwice(null);
  const reworded = `${GOAL}, and as JSON too`;
  $("#plan-draft-goal").value = reworded;
  await fire($("#plan-draft-goal"), "input");
  assert.equal(await draftSaying(drafted(PLAN, QUESTIONS)), "");
  const EARLIER = [
    { question: QUESTIONS[0], answer: "w3, which has the docs folder" },
    { question: QUESTIONS[1], answer: "No: open orders only" },
  ];
  assert.deepEqual(requests.at(-1).body, {
    ...ask, goal: reworded, plan: REVIEWED.trim(), answers: [EARLIER[1]], earlier_answers: [EARLIER[0]],
  });
  assert.deepEqual(earlierShown()[0], "Your earlier answers (2)");

  // The goal emptied, then a new one typed: a new session, Describe saying so from the moment
  // it is empty; the next draft carries no earlier answers.
  fields()[0].value = "Yes";
  $("#plan-draft-goal").value = "";
  await fire($("#plan-draft-goal"), "input");
  assert.equal(note().textContent, "Your answers to the earlier draft aren't sent with this one");
  $("#plan-draft-goal").value = "Import the orders from CSV";
  await fire($("#plan-draft-goal"), "input");
  assert.equal(await draftSaying(drafted(PLAN, QUESTIONS)), "Your answers to the earlier draft aren't sent with this one");
  assert.deepEqual(requests.at(-1).body, { ...ask, goal: "Import the orders from CSV" });
  assert.equal(note().textContent, "");

  // Start over, a button by Describe's others: a new session, the goal focused for the next.
  assert.deepEqual([restart().localName, restart().getAttribute("type"), restart().className, restart().textContent],
    ["button", "button", "btn", "Start over"]);
  fields()[0].value = "w2";
  await fire(restart(), "click");
  assert.equal(note().textContent, "Your answers to the earlier draft aren't sent with this one");
  assert.deepEqual([earlierShown(), questionsShown(), restart().hidden], [[], [], true]);
  assert.equal(document.activeElement, $("#plan-draft-goal"));
  assert.equal(await draftSaying(drafted(PLAN, [])), "Your answers to the earlier draft aren't sent with this one");
  assert.deepEqual(requests.at(-1).body, { ...ask, goal: "Import the orders from CSV" });
  assert.equal(note().textContent, "");
  leave();

  // An issue field that names no issue keeps the session: Draft plan refuses it, sending
  // nothing, and once #1 is named again the next draft carries every answer.
  await open("#1");
  await answerTwice("#1");
  const sentBefore = requests.length;
  $("#plan-draft-issue").value = "#oops";
  await fire($("#plan-draft-issue"), "change");
  await draft();
  assert.equal(requests.length, sentBefore);
  assert.match($("#plan-draft-error").textContent, /^Name the issue as #N/);
  assert.deepEqual([note().textContent, earlierShown()[0], questionsShown().length], ["", "Your earlier answers (1)", 1]);
  $("#plan-draft-issue").value = "#1";
  await fire($("#plan-draft-issue"), "change");
  await draftSaying(drafted(PLAN, []));
  assert.deepEqual([requests.at(-1).body.issue, requests.at(-1).body.answers.length, requests.at(-1).body.earlier_answers.length], ["#1", 1, 1]);
  leave();

  // Drafted from the issue alone, then a goal typed and emptied: a new session too.
  await open("#1");
  $("#plan-draft-goal").value = "";
  await draftSaying(drafted(PLAN, QUESTIONS));
  fields()[0].value = "w3";
  $("#plan-draft-goal").value = "Export the orders";
  await fire($("#plan-draft-goal"), "input");
  assert.equal(note().textContent, "");
  $("#plan-draft-goal").value = "";
  await fire($("#plan-draft-goal"), "input");
  assert.equal(note().textContent, "Your answers to the draft for #1 aren't sent with this one");
  assert.deepEqual(questionsShown(), []);
  leave();

  // A break while a draft runs, with no issue (the goal emptied and a new one typed) or by
  // Start over: the questions that draft comes back with belong to the ended session, so their
  // answers, and the plan they would change, go with no later draft.
  for (const breakWith of [
    () => {
      for (const goal of ["", "Import the orders from CSV"]) {
        $("#plan-draft-goal").value = goal;
        $("#plan-draft-goal").dispatchEvent(newEvent("input"));
      }
    },
    () => restart().dispatchEvent(newEvent("click")),
  ]) {
    await open("");
    await answerTwice(null);
    page.answer = () => {
      breakWith();
      return { body: drafted(OPEN_ONLY, QUESTIONS) };
    };
    await draft();
    assert.equal(note().textContent, "Your answers to the earlier draft aren't sent with this one");
    assert.deepEqual([earlierShown(), questionsShown().length], [[], 2]);
    fields()[0].value = "w2";
    const goal = $("#plan-draft-goal").value;
    assert.equal(await draftSaying(drafted(PLAN, [])), "Your answers to the earlier draft aren't sent with this one");
    assert.deepEqual(requests.at(-1).body, { ...ask, goal });
    assert.equal(note().textContent, "");
    leave();
  }
}

// ---------- Discard after a draft from Board items (#2894) ----------
async function discardCases() {
  const page = describeView();
  const { sandbox, asked } = page;
  const KEY = "p2pagents-plan-draft";
  const items = new Map();
  sandbox.localStorage = {
    getItem: (key) => (items.has(key) ? items.get(key) : null),
    setItem: (key, value) => items.set(key, String(value)),
    removeItem: (key) => items.delete(key),
  };
  const kept = () => JSON.parse(items.get(KEY) ?? "null");
  // Board items' dialog, and the issue's tree as it would send it.
  const dialog = document.createElement("dialog");
  dialog.setAttribute("id", "tracker-items-dialog");
  body.append(dialog);
  sandbox.planTree = { outline: () => "#3 Export the orders" };
  // The editor keeps its work as it changes, as the page wires it.
  editor().addEventListener("input", sandbox.planDraftKeep);
  $("#plan-describe").addEventListener("input", sandbox.planDraftKeep);
  // Kept from a draft many drafts earlier: one for #2812.
  const OLD = { goal: "Export the archived orders", note: "", issue: "#2812" };
  items.set(KEY, JSON.stringify({ text: "", view: "describe", describe: OLD, base: { text: "", describe: OLD } }));

  // Draft with a model… from Board items for #3: Describe names #3, and the kept draft follows.
  page.answer = () => ({ body: { ...OPTIONS, github_signed_in: true } });
  sandbox.draftFromItem({ number: 3, title: "Export the orders" }, [], "acme/app");
  await tick();
  assert.equal($("#plan-draft-issue").value, "#3");
  assert.equal(kept().describe.issue, "#3");
  assert.equal(kept().base.describe.issue, "#3");
  $("#plan-draft-goal").value = "Plan #3";
  page.answer = () => ({ body: drafted(PLAN, []) });
  await draft();
  assert.equal(page.requests.at(-1).body.issue, "#3");
  assert.equal(editor().value, PLAN);

  // Back to the conversation › Discard changes: the editor goes back to how it opened, #3
  // named, and so does the kept draft; the older one never comes back.
  assert.equal(await sandbox.planDraftMayLeave(), true);
  assert.deepEqual(asked, ["Discard your changes to the plan?"]);
  assert.equal(editor().value, "");
  assert.equal($("#plan-draft-issue").value, "#3");
  assert.deepEqual([kept().text, kept().describe.issue, kept().base.describe.issue], ["", "#3", "#3"]);
  sandbox.planEditorLeave();
  assert.ok(!(items.get(KEY) ?? "").includes("#2812"));

  // Opened again, Describe names #3, never #2812.
  page.answer = () => ({ body: OPTIONS });
  sandbox.openPlanDraft();
  await tick();
  assert.equal($("#plan-draft-issue").value, "#3");
  assert.ok(!(items.get(KEY) ?? "").includes("#2812"));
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

const sections = {
  questions: questionsCases, session: sessionCases, none: noneCases, restart: restartCases, discard: discardCases, run: runCases,
};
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
