// Cases for runs tracked in an Azure DevOps project's Azure Boards in the web UI (#1891), run by
// tests/ui.rs one section at a time in node (`node tests/tracker_boards.test.cjs <section>`
// prints "ok: <section>"). The page's parts load from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and the scripts the
// page loads before it.
// - `settings`: the Tracker link in Settings takes an Azure DevOps project
//   (ado:<organization>/<project>) as well as a GitHub repository, without a GitHub sign-in: for
//   a project the dialog asks the type of its runs' work items instead of a board, and says
//   which account reaches its Azure Boards (the repository account, with Work Items (Read &
//   write)); the card shows the project, that type and that account, and why the account can't
//   reach them; Settings' search finds and sums it up;
// - `links`: a run tracked in Azure Boards links its work item and its steps' Tasks where a run
//   tracked on GitHub links its issue and their sub-issues: the evidence run's dialog and its
//   graph, a step's card and its plan's card;
// - `plans`: the Plans view's card names a plan's work item, and a wait on a GitHub issue never
//   takes a work item of the same number for it;
// - `composer`: the plan's tracking choice says what running it does in Azure Boards, looks
//   nothing up on GitHub, and says such a run works on no GitHub issue; the Kind note, about
//   GitHub's labels and issue types, isn't shown for it.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, slice, statement } = require("./app-loader.cjs");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");
/// Text as it reads: each run of white space one space, and the page's &amp; as the browser shows it.
const squash = (text) => String(text).replace(/&amp;/g, "&").replace(/\s+/g, " ").trim();
const tick = () => new Promise((resolve) => setImmediate(resolve));
/// Whether `node` shows: neither it nor what holds it is hidden.
const shown = (node) => {
  for (let n = node; n instanceof Element; n = n.parentNode) if (n.hidden) return false;
  return true;
};

/// Runs ui/`files` in `context`, in order, as the page loads them.
function load(context, ...files) {
  for (const file of files) vm.runInContext(read(file), context, { filename: file });
  return context;
}

/// A link as a reader meets it: what it shows, where it goes, and its accessible name.
const linkOf = (a) => [a.textContent, a.getAttribute("href"), a.getAttribute("aria-label")];

/// Runs the line of app.js's init that has `wiring` in `context`, as the page's init does.
function wire(context, wiring) {
  const line = app.split(/\r?\n/).find((l) => l.includes(wiring));
  assert.ok(line, `app.js has ${wiring}`);
  vm.runInContext(line, context);
}

// Azure DevOps project acme/app, as the agent gives it (src/tracker/boards.rs): a work item's
// page, and its tracker link as GET /api/tracker says it (BoardsInfo) once its account read the
// process's backlog type.
const BOARDS = "https://dev.azure.com/acme/app";
const workItem = (id) => ({ number: id, url: `${BOARDS}/_workitems/edit/${id}` });
const githubIssue = (n) => ({ number: n, url: `https://github.com/acme/app/issues/${n}` });
const boardsInfo = (more = {}) => ({
  kind: "azure-boards", repo: "ado:acme/app", organization: "acme", project: "app", repo_url: `${BOARDS}/_boards`,
  login: "az login account ada@example.com", work_item_type: "User Story", process_type: true, hide_plan_details: false,
  ...more,
});
/// GET /api/tracker's answer: the main link's details beside it, the tasks link's in it.
const trackerState = ({ main = null, error = null, tasks = null, signedIn = false } = {}) => ({
  linked: Boolean(main), signed_in: signedIn, tasks, other: [],
  ...(main ? { tracker: main, waiting: [], waiting_error: null, error } : {}),
});

// ---------- Settings › Tracker ----------
async function settingsCases() {
  mount(index, "section", 'class="card" aria-labelledby="tracker-h"');
  mount(index, "dialog", 'id="tracker-dialog"');
  const fromIssue = document.createElement("button");
  fromIssue.setAttribute("id", "plan-from-issue");
  fromIssue.hidden = true;
  body.append(fromIssue);
  const sandbox = loadApp({ document, Node, HTMLElement: Element, console, setTimeout, clearTimeout },
    ...["let tracker = null;", "let github = null;", "const trackRepoLookups", "let planTrack", "let editorTrack", "let syncPlanKind",
      "let syncEditorKind"].map(statement));
  // The agent: each request as `METHOD path` with its body; `answer` answers it.
  const requests = [];
  let answer = (request) => assert.fail(`no request was expected: ${request.at}`);
  const toasts = [];
  const asked = [];
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      requests.push(request);
      const { status = 200, body: answered } = await answer(request);
      if (status >= 400) throw new Error(answered.error);
      return JSON.parse(JSON.stringify(answered));
    },
    toast: (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text),
    confirmDialog: async (question) => {
      asked.push(question);
      return true;
    },
    redrawChats() {}, renderGithubScopes() {},
  });
  load(sandbox, "plan-text.js");
  wire(sandbox, '$("#tracker-form").addEventListener("submit"');
  wire(sandbox, 'for (const id of ["#tracker-repo", "#tracker-tasks-repo"])');
  const T = vm.runInContext("({ loadTracker, openTrackerDialog })", sandbox);
  const card = $("#tracker");
  const button = $("#tracker-btn");
  const dialog = $("#tracker-dialog");
  const field = (id) => $(`#${id}`);
  const PARTS = ["tracker-project-field", "tracker-type-field", "tracker-type-hint", "tracker-tasks-project-field",
    "tracker-tasks-type-field", "tracker-tasks-type-hint", "tracker-board-note", "tracker-boards-note"];
  const showing = () => PARTS.filter((id) => shown(field(id)));
  const typeIn = async (id, text) => {
    field(id).value = text;
    await fire(field(id), "input");
  };

  // Nothing linked, and not signed in to GitHub: an Azure DevOps project needs no GitHub sign-in,
  // so Link is offered, and the card says what each kind of tracker gives a run.
  answer = () => ({ body: trackerState() });
  await T.loadTracker();
  assert.equal(button.hidden, false);
  assert.equal(button.textContent, "Link");
  assert.deepEqual(card.querySelectorAll("p").map((p) => squash(p.textContent)), [
    "Choose a repository in a plan, or link a tracker to use it by default: a GitHub repository, where a tracked run gets an issue "
      + "with a sub-issue per step, or an Azure DevOps project, where it gets a work item in Azure Boards with a Task per step.",
    "To track runs on GitHub, sign in to GitHub first (above).",
  ]);

  // The dialog takes either: a GitHub repository's board at first.
  T.openTrackerDialog();
  assert.ok(dialog.open);
  assert.equal(squash(field("tracker-dialog-h").textContent), "Track plan runs");
  assert.equal(field("tracker-repo").getAttribute("placeholder"), "owner/repo or ado:organization/project");
  assert.equal(squash(field("tracker-repo-hint").textContent),
    "A GitHub repository, or an Azure DevOps project as ado:organization/project to track the runs in its Azure Boards.");
  assert.deepEqual(showing(), ["tracker-project-field", "tracker-tasks-project-field", "tracker-board-note"]);

  // An Azure DevOps project: the type of its runs' work items instead of a board, and the account
  // that reaches its Azure Boards, with what it needs there.
  await typeIn("tracker-repo", "ado:acme/app");
  assert.deepEqual(showing(), ["tracker-type-field", "tracker-type-hint", "tracker-tasks-project-field", "tracker-board-note",
    "tracker-boards-note"]);
  assert.equal(squash(field("tracker-type-hint").textContent),
    "The type of each run's work item. Empty: the process's backlog type (User Story, Product Backlog Item, Issue or Requirement).");
  const note = field("tracker-boards-note");
  assert.equal(squash(note.textContent), "Azure Boards are reached with the account of a repository you connected in that project "
    + "(the repository account, see Azure DevOps), not your GitHub account. It needs Work Items (Read & write) in the project; "
    + "a token needs the Work Items (Read & write) scope.");
  const docs = note.querySelector("a");
  assert.deepEqual(["href", "target", "rel", "aria-label"].map((k) => docs.getAttribute(k)), [
    "https://github.com/mcbelton/proofkin/blob/main/docs/azure-devops.md#the-account", "_blank", "noopener",
    "Azure DevOps: the account it uses (opens a new tab)",
  ]);
  assert.match(fs.readFileSync(path.join(__dirname, "..", "docs", "azure-devops.md"), "utf8"), /^## The account\r?$/m,
    "the link goes to the page's section on the account");
  // So for tasks, apart: a board while it names a repository, as the board note says.
  await typeIn("tracker-tasks-repo", "ado:acme/private");
  assert.deepEqual(showing(), ["tracker-type-field", "tracker-type-hint", "tracker-tasks-type-field", "tracker-tasks-type-hint",
    "tracker-boards-note"]);
  await typeIn("tracker-tasks-repo", "");

  // Saving sends a project with its type, never a board typed before; while it runs, its button
  // is disabled and says so. The agent's error shows inline, and what was typed stays.
  field("tracker-project").value = "https://github.com/users/ada/projects/1";
  field("tracker-type").value = " Feature ";
  let release = null;
  const refusal = "tracker: no repository of Azure DevOps project acme/app is connected on profile 'ada', so no account can "
    + "reach its Azure Boards: connect one of its repositories (Connect a repository, or proofkin repo connect) with an account "
    + "that has Work Items (Read & write) in the project";
  answer = () => new Promise((resolve) => {
    release = () => resolve({ status: 400, body: { error: refusal } });
  });
  const submit = field("tracker-submit");
  const saving = fire(field("tracker-form"), "submit");
  await tick();
  assert.equal(submit.disabled, true);
  assert.equal(submit.textContent, "Saving…");
  assert.deepEqual(requests.at(-1), {
    at: "PUT /api/tracker",
    body: { repo: "ado:acme/app", project: null, work_item_type: "Feature", tasks: { repo: "", project: null, work_item_type: null } },
  });
  release();
  await saving;
  assert.ok(dialog.open);
  assert.equal(field("tracker-error").textContent, refusal);
  assert.deepEqual(["tracker-repo", "tracker-project", "tracker-type"].map((id) => field(id).value),
    ["ado:acme/app", "https://github.com/users/ada/projects/1", " Feature "]);
  assert.deepEqual([submit.disabled, submit.textContent], [false, "Link"]);

  // Linked, with the process's backlog type: the card links the project's Azure Boards, and says
  // what each run gets and with which account, which needs Work Items (Read & write) there.
  answer = (request) => (request.at === "PUT /api/tracker"
    ? { body: { linked: true, signed_in: false, tracker: boardsInfo(), tasks: null } }
    : { body: trackerState({ main: boardsInfo() }) });
  field("tracker-type").value = "";
  await fire(field("tracker-form"), "submit");
  assert.equal(requests.at(-2).body.work_item_type, null, "no type: the process's backlog type");
  assert.ok(!dialog.open);
  assert.deepEqual(toasts, ["Tracker settings saved"]);
  assert.deepEqual(card.querySelectorAll("p").map((p) => squash(p.textContent)), [
    "Work items in acme/app's Azure Boards",
    "Each run gets a User Story (the process's backlog type), and each step a Task under it.",
    "They are made with az login account ada@example.com, the account of a repository connected in the project. "
      + "It needs Work Items (Read & write) there.",
  ]);
  const boards = card.querySelector("a");
  assert.deepEqual(["href", "target", "aria-label"].map((k) => boards.getAttribute(k)),
    [`${BOARDS}/_boards`, "_blank", "acme/app's Azure Boards (opens a new tab)"]);
  // Open issues, Board items and Add existing issues are a GitHub repository's; so is Plan › From an
  // issue….
  assert.deepEqual(card.querySelectorAll("button").map((b) => b.textContent), ["Stop tracking"]);
  assert.equal(fromIssue.hidden, true);
  assert.equal(button.textContent, "Change");

  // Changing it starts from the project, with no board and no type of its own.
  T.openTrackerDialog();
  assert.deepEqual(["tracker-repo", "tracker-project", "tracker-type"].map((id) => field(id).value), ["ado:acme/app", "", ""]);
  assert.deepEqual(showing(), ["tracker-type-field", "tracker-type-hint", "tracker-tasks-project-field", "tracker-board-note",
    "tracker-boards-note"]);
  dialog.close();

  // A tasks link with a type of its own, which its account can't reach now: the type, and why.
  const tasks = {
    ...boardsInfo({ repo: "ado:acme/private", project: "private", repo_url: "https://dev.azure.com/acme/private/_boards",
      login: undefined, work_item_type: "Feature", process_type: false }),
    waiting: [], waiting_error: null,
    error: "az login account ada@example.com can't read work items in Azure DevOps project acme/private: it lacks the Work Items "
      + "(Read) permission there",
  };
  answer = () => ({ body: trackerState({ main: boardsInfo(), tasks }) });
  await T.loadTracker();
  assert.deepEqual(card.querySelectorAll("p").slice(3).map((p) => squash(p.textContent)), [
    "Tasks: work items in acme/private's Azure Boards",
    "Each run gets a Feature, and each step a Task under it.",
    "They are made with the account of a repository connected in the project, which needs Work Items (Read & write) there.",
    `Azure Boards can't be reached with it now: ${tasks.error}`,
  ]);
  assert.deepEqual(card.querySelectorAll("button").map((b) => b.textContent), ["Stop tracking", "Stop tracking tasks"]);
  T.openTrackerDialog();
  assert.deepEqual(["tracker-tasks-repo", "tracker-tasks-project", "tracker-tasks-type"].map((id) => field(id).value),
    ["ado:acme/private", "", "Feature"]);
  dialog.close();

  // Unlinking says its work items stay in Azure Boards.
  answer = (request) => (request.at.startsWith("DELETE ") ? { body: { linked: false } } : { body: trackerState({ main: boardsInfo() }) });
  await fire(card.querySelectorAll("button").find((b) => b.textContent === "Stop tracking tasks"), "click");
  assert.equal(asked.at(-1).body, "Task plans will use ado:acme/app unless tracking is off. The work items made so far stay in Azure Boards.");
  assert.ok(requests.some((r) => r.at === "DELETE /api/tracker?for=tasks"));
  await fire(card.querySelectorAll("button").find((b) => b.textContent === "Stop tracking"), "click");
  assert.equal(asked.at(-1).body, "New plan runs without a tracker won't get work items. The work items made so far stay in Azure Boards.");
  assert.equal(requests.at(-2).at, "DELETE /api/tracker");

  // Settings' search finds it by Azure DevOps' words, and its summary says where the runs go.
  load(sandbox, "settings.js");
  const S = vm.runInContext("({ settingsFind, settingsValue })", sandbox);
  for (const words of ["azure boards", "azure devops", "work items"]) assert.ok(S.settingsFind(words).includes("tracker"), words);
  assert.equal(S.settingsValue("tracker", { tracker: trackerState({ main: boardsInfo() }) }), "Work items in ado:acme/app");
  assert.equal(S.settingsValue("tracker", { tracker: trackerState({ main: { repo: "acme/app" } }) }), "Issues in acme/app");
}

// ---------- a run's links ----------
async function linksCases() {
  mount(index, "dialog", 'id="run-dialog"');
  const sandbox = loadApp({ document, Node, HTMLElement: Element, console, setTimeout, clearTimeout }, statement("const dayWords"));
  load(sandbox, "plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js");
  let run = null;
  Object.assign(sandbox, {
    api: async (url) => {
      assert.equal(url, "/api/runs/r9");
      return JSON.parse(JSON.stringify(run));
    },
    toast: (text) => assert.fail(text),
    // The parts of the run's dialog these cases don't look at.
    hideTopicDelete() {}, renderRunResume() {}, renderRunPulls() {}, renderRunWorkiq() {},
    renderRunE2e: async () => {}, renderRunPerf: async () => {},
    renderMarkdown: (text) => document.createTextNode(text),
  });
  const links = (node, selector = "a") => node.querySelectorAll(selector).map(linkOf);

  // An evidence run tracked in Azure Boards: its work item, and each step's Task, as GET
  // /api/runs/ID gives them (the run's TrackedRun, and its graph).
  run = {
    verdict: "Proven", summary: { passed: true }, signatures: [], previews: [], documents: 0, pull_requests: [], workiq: [],
    e2e: 0, perf: 0, report: "# The run",
    tracked: { repo: "ado:acme/app", issue: workItem(996), steps: { fix: workItem(1200), review: workItem(1201) } },
    graph: [
      { id: "fix", kind: "model", target: "@w1:app", checks: [], after: [], status: "done", issue: workItem(1200) },
      { id: "review", kind: "model", target: "@w2:app", checks: [], after: ["fix"], status: "done", issue: workItem(1201) },
    ],
  };
  await sandbox.openRun("r9");
  const tracked = $("#run-tracked");
  assert.equal(tracked.hidden, false);
  assert.equal(squash(tracked.textContent), "Tracked in Azure Boards as work item 996, its steps as Task 1200 (fix), Task 1201 (review)");
  assert.deepEqual(links(tracked), [
    ["work item 996", `${BOARDS}/_workitems/edit/996`, "work item 996 (opens a new tab)"],
    ["Task 1200", `${BOARDS}/_workitems/edit/1200`, "Task 1200: step fix's Task, in Azure Boards (opens a new tab)"],
    ["Task 1201", `${BOARDS}/_workitems/edit/1201`, "Task 1201: step review's Task, in Azure Boards (opens a new tab)"],
  ]);
  // Its graph: each step's card links its Task, named with what it shows first.
  assert.deepEqual(links($("#run-graph-view"), ".pg-nodes a"), [
    ["Task 1200", `${BOARDS}/_workitems/edit/1200`, "Task 1200: step fix's Task (opens a new tab)"],
    ["Task 1201", `${BOARDS}/_workitems/edit/1201`, "Task 1201: step review's Task (opens a new tab)"],
  ]);

  // A run tracked on GitHub reads as it did.
  run = { ...run, tracked: { repo: "acme/app", issue: githubIssue(996), steps: { fix: githubIssue(997) } },
    graph: [{ ...run.graph[0], issue: githubIssue(997) }] };
  await sandbox.openRun("r9");
  assert.equal(squash(tracked.textContent), "Tracked on GitHub as issue #996, its steps as #997 (fix)");
  assert.deepEqual(links($("#run-graph-view"), ".pg-nodes a").map(([text]) => text), ["Issue #997"]);

  // A running step's card links its Task, and its plan's card the run's work item.
  const pill = sandbox.stepIssueLink(workItem(1200));
  assert.deepEqual([...linkOf(pill), pill.getAttribute("class")],
    ["Task 1200", `${BOARDS}/_workitems/edit/1200`, "Task 1200: its Task, in Azure Boards (opens a new tab)", "issue-link"]);
  assert.deepEqual(linkOf(sandbox.stepIssueLink(githubIssue(7))),
    ["#7", "https://github.com/acme/app/issues/7", "Its issue, #7, on GitHub (opens a new tab)"]);
  const plan = sandbox.planIssueLinks([{ step: "fix", issue: workItem(1200), plan_issue: workItem(996) }]);
  assert.deepEqual(Array.from(plan, linkOf), [
    ["Work item 996", `${BOARDS}/_workitems/edit/996`, "Work item 996: the plan's work item, in Azure Boards (opens a new tab)"],
  ]);
  $("#run-dialog").close();
}

// ---------- the Plans view ----------
function plansCases() {
  const sandbox = loadApp({ document, Node, console }, statement("const dayWords"));
  load(sandbox, "plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js", "plan-family.js",
    "plan-priority.js", "plans-graph.js", "plans-view.js");
  const P = vm.runInContext("plansGraph", sandbox);
  const V = vm.runInContext("plansView", sandbox);
  const NOW = Date.UTC(2026, 11, 10, 16, 0);
  const started = NOW - 30 * 60_000;
  const task = (id, plan, step, status, more) => ({
    id, plan, step, status, provider: "copilot", target: "w1:app", prompt: `${step} it.`, started_ms: started, after: [], ...more,
  });
  // Plan 801's run is tracked in Azure Boards: its work item is 1450, its step's Task 1451. Plan
  // 802's is tracked on GitHub in acme/app, and waits for issue #1450 there.
  const wait = { wait: "#1450", state: "waiting", text: "Waiting for #1450 (Search) to merge", open: true };
  const state = {
    tasks: [
      task(8010, 801, "fix", "running", { issue: workItem(1451), plan_issue: workItem(1450), plan_run: { title: "Boards run", started_ms: started } }),
      task(8020, 802, "docs", "waiting", { plan_issue: githubIssue(1500), paused: { waits: [{ wait: "#1450", text: wait.text }] },
        plan_run: { title: "Docs", started_ms: started, waits: [wait] } }),
    ],
    runLinks: [], runs: [], peers: [],
  };
  const graph = JSON.parse(JSON.stringify(P.of(state, { now: NOW })));
  // Its work item isn't the GitHub issue plan 802 waits for, though they share a number.
  assert.deepEqual(graph.arrows.map((a) => [a.from, a.to]), [["wait:#1450", "plan:802"]]);

  const box = new Element("div");
  box.clientWidth = 1440;
  document.body.append(box);
  V.show(box, graph);
  // Its card names the run's work item, a link to it named with what it is.
  const card = box.querySelectorAll(".pv-node").find((g) => g.getAttribute("data-key") === "plan:801");
  assert.match(squash(card.getAttribute("aria-label")), /^Plan 801: Boards run\. For work item 1450\. Running/);
  const link = box.querySelectorAll(".pv-nodes a").find((a) => a.getAttribute("data-link-of") === "plan:801");
  assert.deepEqual([squash(link.textContent), link.getAttribute("href"), link.getAttribute("aria-label")],
    ["Work item 1450", `${BOARDS}/_workitems/edit/1450`, "Plan 801's work item, 1450 (opens a new tab)"]);
  box.remove();
}

// ---------- the plan's tracking choice ----------
async function composerCases() {
  mount(index, "div", 'class="plan-track" id="plan-track"');
  mount(index, "div", 'class="plan-kind small" id="plan-kind-choice"');
  const input = document.createElement("textarea");
  input.setAttribute("id", "composer-input");
  body.append(input);
  const requests = [];
  const timers = [];
  const sandbox = loadApp({ document, Node, HTMLElement: Element, console, clearTimeout() {} },
    "let tracker = null;", slice("const trackLookups", "let planTrack"));
  Object.assign(sandbox, {
    api: async (url) => {
      requests.push(url);
      return {};
    },
    // A lookup waits a moment before it asks: kept here, never run.
    setTimeout: (callback) => timers.push(callback),
  });
  load(sandbox, "plan-text.js");
  vm.runInContext("(value) => { tracker = value; }", sandbox)(trackerState({ main: boardsInfo() }));
  const box = $("#plan-track");
  let choice = null;
  let kindSync = null;
  const changed = () => {
    choice.sync();
    kindSync();
  };
  choice = sandbox.trackChoice(box, input, changed, () => true);
  kindSync = sandbox.planKindChoice("plan-", input, changed, () => true);
  const kind = $("#plan-track-kind");
  const repo = $("#plan-track-repo");
  const note = $("#plan-track-note");
  const kindNote = $("#plan-kind-note");
  const write = async (text) => {
    input.value = text;
    await fire(input, "input");
  };
  const said = () => [box.querySelector("label").firstElementChild.textContent, kind.querySelector('option[value="new"]').textContent];
  const warned = () => note.className.split(" ").includes("warn");

  // The linked tracker is an Azure DevOps project: shown without a GitHub sign-in, it says what
  // running the plan makes there, links its Azure Boards and looks nothing up on GitHub.
  await write("a @w1:app Do it");
  assert.equal(box.hidden, false);
  assert.deepEqual(said(), ["Track in Azure Boards", "New work item"]);
  assert.equal(repo.value, "ado:acme/app");
  assert.equal(squash(note.textContent), "Running it makes a User Story in the Azure Boards of acme/app, with a Task per step under it. "
    + "Each Task's state follows its step, and each result is commented on it (one that may hold Microsoft 365 content stays off "
    + "Azure Boards).");
  const boards = note.querySelector("a");
  assert.deepEqual(["href", "aria-label"].map((k) => boards.getAttribute(k)), [`${BOARDS}/_boards`, "acme/app's Azure Boards (opens a new tab)"]);
  assert.deepEqual([warned(), repo.getAttribute("aria-invalid")], [false, "false"]);
  // A kind labels and types GitHub issues: nothing to say of a work item.
  assert.equal(kindNote.hidden, true);
  await write("kind: bug\na @w1:app Do it");
  assert.equal(kindNote.hidden, true);

  // A title is the work item's.
  await write("track: Release notes\na @w1:app Do it");
  assert.match(squash(note.textContent), /^Running it makes the User Story “Release notes” in the Azure Boards of acme\/app, /);
  // An existing issue: a run there works on none.
  kind.value = "issue";
  await fire(kind, "change");
  assert.equal(squash(note.textContent), "A run tracked in Azure Boards can't work on a GitHub issue: choose New work item, or give a GitHub repository.");
  assert.equal(warned(), true);
  kind.value = "off";
  await fire(kind, "change");
  assert.equal(squash(note.textContent), "Nothing goes to Azure Boards: the run is kept under Evidence runs only.");

  // A project the plan names: its own Azure Boards, of the type its process gives; one that isn't
  // a project is said on the field.
  await write("tracker: ado:acme/web\na @w1:app Do it");
  assert.equal(repo.value, "ado:acme/web");
  assert.match(squash(note.textContent), /^Running it makes a work item in the Azure Boards of acme\/web, with a Task per step under it\./);
  assert.equal(note.querySelector("a").getAttribute("href"), "https://dev.azure.com/acme/web/_boards");
  await write("tracker: ado:acme\nkind: bug\na @w1:app Do it");
  assert.equal(squash(note.textContent), "Enter an Azure DevOps project as ado:organization/project.");
  assert.deepEqual([warned(), repo.getAttribute("aria-invalid")], [true, "true"]);
  assert.deepEqual([timers.length, requests.length], [0, 0], "nothing is looked up on GitHub for a project");

  // A GitHub repository instead: tracked on GitHub, as before.
  repo.value = "acme/docs";
  await fire(repo, "input");
  assert.equal(vm.runInContext("planText", sandbox).trackerOf(input.value), "acme/docs");
  assert.deepEqual(said(), ["Track on GitHub", "New issue"]);
  assert.equal(timers.length, 1, "the repository is looked up on GitHub");
  assert.equal(kindNote.hidden, false);
  assert.match(squash(kindNote.textContent), /^The run's issue is labelled bug/);
}

const sections = { settings: settingsCases, links: linksCases, plans: plansCases, composer: composerCases };
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
