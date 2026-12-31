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
//   nothing up on GitHub, and says such a run works on no GitHub issue but on a work item of the
//   project, by its number; the Kind note, about GitHub's labels and issue types, isn't shown for
//   it;
// - `draft`: Plan › Draft with a model… (the plan editor's Describe view) takes an existing work
//   item in Azure Boards (ado:<organization>/<project>#N) where it takes a GitHub issue, without a
//   GitHub sign-in: its hint says what the model gets of it and what reading it needs, what isn't
//   one is refused on the field before anything is sent, it goes as the draft's issue, and one
//   the agent can't read is said by the field, why in the agent's words, keeping what was typed
//   (an agent that restarts to finish its upgrade says so as a notice, not on the field);
// - `workitem`: the tracking choice of a plan that works on a work item (as Plan › Draft writes
//   it) shows it as it shows an issue, linked, in its project's Azure Boards even without a
//   GitHub sign-in or a tracker link, and keeps the run there when another choice is made;
// - `add`: Add existing issues (#2814) asks what to add (the open issues not on the board, issue
//   numbers or everything), counts it before adding anything, and starts it in the agent; the
//   Tracker card shows how far it is, with Stop, after a refresh too, and what it did once it
//   ended.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, slice, statement } = require("./app-loader.cjs");
const { Element, Node, document, body, $, fire, mount, newEvent } = require("./fake-page.cjs");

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
  const sandbox = loadApp({ document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, crypto: require("node:crypto").webcrypto },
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
  // is busy (aria-disabled, so it keeps its focus) and says so. The agent's error shows inline,
  // and what was typed stays.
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
  assert.deepEqual([submit.getAttribute("aria-disabled"), submit.disabled], ["true", false], "busy, it keeps its focus");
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
  assert.deepEqual([submit.hasAttribute("aria-disabled"), submit.disabled, submit.textContent], [false, false, "Link"]);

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
    // The profile's link tracks the repositories on its host with no tracker of their own (#2197).
    "It tracks the runs of the repositories on Azure Repos that have no tracker of their own. "
      + "Repository trackers, below, maps a repository to another one.",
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
  assert.deepEqual(card.querySelectorAll("p").slice(4).map((p) => squash(p.textContent)), [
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
  const sandbox = loadApp({ document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, state: { runs: [] } });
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
  const sandbox = loadApp({ document, Node, console });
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
  // An existing work item of the project, by its number; a GitHub issue: a run there works on none.
  assert.equal(kind.querySelector('option[value="issue"]').textContent, "Existing work item…");
  kind.value = "issue";
  await fire(kind, "change");
  assert.equal(squash(note.textContent),
    "Type the number of a work item in the Azure Boards of acme/app: the run works on it, and its steps become Tasks under it.");
  const number = $("#plan-track-issue");
  assert.equal(number.getAttribute("placeholder"), "#12 or ado:organization/project#12");
  number.value = "12";
  await fire(number, "input");
  assert.equal(input.value, "track: ado:acme/app#12\na @w1:app Do it");
  assert.match(squash(note.textContent), /^Running it works on work item 12 in the Azure Boards of acme\/app: /);
  await write("track: #12\na @w1:app Do it");
  assert.equal(squash(note.textContent),
    "A run tracked in Azure Boards can't work on a GitHub issue: name a work item there instead, choose New work item, or give a GitHub repository.");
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

// ---------- Plan › Draft with a model… (the plan editor's Describe view) ----------
async function draftCases() {
  mount(index, "form", 'class="plan-describe" id="plan-describe"');
  const editor = document.createElement("textarea");
  editor.setAttribute("id", "plan-editor-text");
  body.append(editor);
  // The page's own Describe wiring: Draft plan, and the issue field's hint as it is typed in.
  const page = { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, setInterval, clearInterval,
    Event: function Event(type) {
      return newEvent(type);
    } };
  const sandbox = loadApp(page,
    ...["let tracker = null;", "let planDrafting", "let draftListState", "let draftTree"].map(statement),
    slice('$("#plan-describe").addEventListener("submit"', '$("#plan-draft-cancel")'),
    slice('$("#plan-draft-issue").addEventListener("input"', '$("#plan-editor-text").addEventListener("input"'));
  // The agent: each request as `METHOD path` with its body; `answer` answers it.
  const requests = [];
  const ids = [];
  let answer = (request) => assert.fail(`no request was expected: ${request.at}`);
  const toasts = [];
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      // Drafting's own defaults and each draft's id (#4403) are tests/plan_draft_run.test.cjs's.
      if (request.at === "GET /api/plans/draft/defaults") return { model: null, effort: "high", usual: [] };
      if (request.at === "POST /api/plans/draft") {
        const { id, ...rest } = request.body;
        assert.ok(id && !ids.includes(id), "each draft goes with a new id");
        ids.push(id);
        request.body = rest;
      }
      requests.push(request);
      const { status = 200, body: answered } = await answer(request);
      if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
      return JSON.parse(JSON.stringify(answered));
    },
    toast: (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text),
    confirmDialog: async () => true,
    draftModelPicker: { selected: () => ({ model: "planner-1", effort: null }), runsAt: () => null },
    renderPlanDraftModels() {}, syncPlanDraftImages() {}, planDraftImages: () => null, showPlanDraftOffers() {},
    planBuilder: { view: () => "text", setView() {} },
    state: { me: null, playbook: null },
  });
  load(sandbox, "plan-text.js");
  const field = $("#plan-draft-issue");
  const hint = $("#plan-draft-issue-hint");
  const error = $("#plan-draft-error");
  const submit = $("#plan-draft-submit");
  const options = (more) => ({ body: { providers: [{ provider: "copilot", model: "planner-1" }], tracker: null,
    github_signed_in: false, max_goal: 4000, ...more } });
  const typeIn = async (text) => {
    field.value = text;
    await fire(field, "input");
  };
  const draft = () => fire($("#plan-describe"), "submit");
  const marked = () => [field.getAttribute("aria-invalid"), document.activeElement === field];

  // Not signed in to GitHub (a tracker still linked): the field still takes a work item in Azure
  // Boards, which needs no GitHub sign-in, and says an issue needs one.
  answer = () => options({ tracker: "acme/app" });
  await sandbox.showPlanDescribe();
  assert.deepEqual(requests.map((r) => r.at), ["GET /api/plans/draft"]);
  assert.equal(squash(field.parentNode.firstElementChild.textContent), "GitHub issue or Azure Boards work item (optional)");
  assert.equal(field.getAttribute("placeholder"), "#42, owner/repo#42 or ado:organization/project#42");
  assert.equal(field.disabled, false);
  assert.equal(squash(hint.textContent), "Use ado:organization/project#N for a work item in Azure Boards. Sign in to GitHub to name an issue."
    + " The model gets the work item's title, description, acceptance criteria and discussion.");
  // What the model gets of the work item typed, and what reading it needs.
  await typeIn("ado:acme/app#4");
  assert.equal(squash(hint.textContent), "Use ado:organization/project#N for a work item in Azure Boards. Sign in to GitHub to name an issue."
    + " The model gets the work item's title, description, acceptance criteria and discussion, read with the account of a"
    + " repository you connected in acme/app: it needs Work Items (Read) there.");

  // What isn't ado:organization/project#N, and an issue without a GitHub sign-in, are refused on
  // the field before anything is sent.
  for (const [typed, said] of [
    ["ado:acme/app", "Name the work item as ado:organization/project#N, as its address on dev.azure.com names them."],
    ["ado:acme corp/app#4", "Name the work item as ado:organization/project#N, as its address on dev.azure.com names them."],
    ["#42", "Sign in to GitHub to name an issue (Settings › GitHub and the tracker), or name a work item in Azure Boards as"
      + " ado:organization/project#N."],
    ["the export bug", "Name the issue as #N, owner/repo#N or its address, or a work item in Azure Boards as ado:organization/project#N."],
  ]) {
    await typeIn(typed);
    assert.equal(field.getAttribute("aria-invalid"), null, "typing clears what was refused");
    document.activeElement = body;
    await draft();
    assert.equal(error.textContent, said, typed);
    assert.deepEqual(marked(), ["true", true], typed);
  }
  assert.equal(requests.length, 1, "nothing was sent");

  // A work item alone is enough: it goes as the issue, with no sub-issue tree. One the agent
  // can't read is said by the field, why in the agent's words, and what was typed stays.
  const cannot = [
    "no repository of Azure DevOps project acme/app is connected on profile 'boss', so no account can reach its Azure Boards:"
      + " connect one of its repositories (Connect a repository, or proofkin repo connect) with an account that has Work Items"
      + " (Read & write) in the project",
    "az login account ada@example.com can't read work items in Azure DevOps project acme/app: it lacks the Work Items (Read)"
      + " permission there (View work items in this node, on the project's area path; a token needs the Work Items (Read) scope)."
      + " Azure DevOps said: az boards work-item show failed: ERROR: TF400813: The user 'ada@example.com' is not authorized to access"
      + " this resource.",
  ];
  for (const why of cannot) {
    await typeIn(" ado:acme/app#4 ");
    document.activeElement = body;
    answer = () => ({ status: 400, body: { error: why, field: "issue" } });
    await draft();
    assert.deepEqual(requests.at(-1), { at: "POST /api/plans/draft",
      body: { goal: "", provider: "copilot", model: "planner-1", issue: "ado:acme/app#4" } });
    assert.equal(error.textContent, `Couldn't read work item 4 of acme/app: ${why}`);
    assert.deepEqual(marked(), ["true", true]);
    assert.deepEqual([field.value, editor.value, submit.disabled, submit.textContent], [" ado:acme/app#4 ", "", false, "Draft plan"]);
  }
  // A refusal of something else is said in the agent's words, not on the field.
  await typeIn("ado:acme/app#4");
  answer = () => ({ status: 400, body: { error: "gpt-5.5 isn't a model allowed here: planner-1" } });
  await draft();
  assert.deepEqual([error.textContent, field.getAttribute("aria-invalid")], ["gpt-5.5 isn't a model allowed here: planner-1", null]);
  // Turned away while the agent restarts to finish its upgrade (#1800): a notice to ask again
  // once it's back, nothing wrong with the work item.
  const restarting = "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
  await typeIn("ado:acme/app#4");
  answer = () => ({ status: 503, body: { error: restarting, restarting: true } });
  await draft();
  assert.equal(error.querySelector(".restarting-notice")?.textContent, restarting);
  assert.deepEqual([field.value, field.getAttribute("aria-invalid")], ["ado:acme/app#4", null]);

  // Drafted: the plan works on the work item, for the tracking choice to show.
  const plan = "// Drafted by copilot (planner-1): work item ado:acme/app#4\ntrack: ado:acme/app#4\nexport @w1:app Export orders as CSV\n";
  answer = () => ({ body: { plan, problems: [], provider: "copilot", model: "planner-1", effort: null, tries: 1 } });
  await draft();
  assert.deepEqual([editor.value, error.textContent, toasts.at(-1)], [plan, "", "Drafted in 1 try: review the plan, then run it"]);

  // Signed in to GitHub, with a tracker: an issue as before, a work item beside it; an issue
  // the agent can't read is said by the field too.
  editor.value = "";
  answer = () => options({ tracker: "acme/app", github_signed_in: true });
  await sandbox.showPlanDescribe();
  await typeIn("");
  assert.equal(squash(hint.textContent), "Use #N in acme/app, owner/repo#N or its address for another repository, or ado:organization/project#N for a"
    + " work item in Azure Boards. The model gets the issue's text.");
  await draft();
  assert.equal(error.textContent, "Say what the plan should do, or name an issue or a work item.");
  await typeIn("#42");
  answer = () => ({ status: 400, body: { error: "there is no issue #42 in acme/app", field: "issue" } });
  await draft();
  assert.equal(requests.at(-1).body.issue, "#42");
  assert.equal(error.textContent, "Couldn't read issue #42: there is no issue #42 in acme/app");
  assert.deepEqual(marked(), ["true", true]);
  // An issue on another host goes with its host (#4430), and what the agent asks back is shown.
  const several = "project shop has acme/app on several hosts: write which issue you mean,"
    + " github.com/acme/app#497 or corp.ghe.com/acme/app#497";
  for (const typed of ["corp.ghe.com/acme/app#497", "https://corp.ghe.com/acme/app/issues/497#issuecomment-1"]) {
    await typeIn(typed);
    answer = () => ({ status: 400, body: { error: several, field: "issue" } });
    await draft();
    assert.equal(requests.at(-1).body.issue, "corp.ghe.com/acme/app#497", typed);
    assert.ok(error.textContent.endsWith(several), error.textContent);
  }
}

// ---------- the tracking choice of a plan that works on a work item ----------
async function workItemCases() {
  mount(index, "div", 'class="plan-track" id="plan-editor-track"');
  const input = document.createElement("textarea");
  input.setAttribute("id", "plan-editor-text");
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
  const linkTracker = vm.runInContext("(value) => { tracker = value; }", sandbox);
  // Nothing linked, and not signed in to GitHub.
  linkTracker(trackerState());
  const box = $("#plan-editor-track");
  let choice = null;
  choice = sandbox.trackChoice(box, input, () => choice.sync(), () => true);
  const kind = $("#plan-editor-track-kind");
  const repo = $("#plan-editor-track-repo");
  const number = $("#plan-editor-track-issue");
  const note = $("#plan-editor-track-note");
  const write = async (text) => {
    // Typed in the plan's text, where the focus is then.
    input.focus();
    input.value = text;
    await fire(input, "input");
  };
  const shownAs = () => [box.querySelector("label").firstElementChild.textContent,
    kind.querySelectorAll("option").find((o) => o.value === kind.value).textContent,
    number.parentNode.firstElementChild.textContent, number.value, repo.value];
  const warned = () => note.className.split(" ").includes("warn");
  const steps = "\nexport @w1:app Export orders as CSV";
  const tasks = " Each Task's state follows its step, and each result is commented on it (one that may hold Microsoft 365"
    + " content stays off Azure Boards).";

  // The plan Plan › Draft wrote for a work item: shown without a GitHub sign-in or a tracker link,
  // as the existing work item the run works on in its project's Azure Boards, linked as an issue
  // is, and that it keeps its state. Nothing is looked up on GitHub.
  await write(`track: ado:acme/app#4${steps}`);
  assert.equal(box.hidden, false);
  assert.equal(shown(number), true);
  assert.deepEqual(shownAs(), ["Track in Azure Boards", "Existing work item…", "Work item", "ado:acme/app#4", "ado:acme/app"]);
  assert.equal(squash(note.textContent), "Running it works on work item 4 in the Azure Boards of acme/app: its steps become Tasks under it."
    + `${tasks} Work item 4 keeps its state; its discussion says when the run starts and how it ends.`);
  assert.deepEqual(note.querySelectorAll("a").map(linkOf), [
    ["work item 4", `${BOARDS}/_workitems/edit/4`, "Work item 4 in acme/app's Azure Boards (opens a new tab)"],
    ["acme/app", `${BOARDS}/_boards`, "acme/app's Azure Boards (opens a new tab)"],
  ]);
  assert.equal(warned(), false);

  // New work item keeps the run in that project, so the choice stays; Existing work item… asks
  // for its number there.
  kind.value = "off";
  await fire(kind, "change");
  assert.equal(input.value, `tracker: ado:acme/app\ntrack: off${steps}`);
  assert.equal(box.hidden, false);
  assert.equal(squash(note.textContent), "Nothing goes to Azure Boards: the run is kept under Evidence runs only.");
  await write(`track: ado:acme/app#4${steps}`);
  kind.value = "new";
  await fire(kind, "change");
  assert.equal(input.value, `tracker: ado:acme/app${steps}`);
  assert.equal(box.hidden, false);
  assert.match(squash(note.textContent), /^Running it makes a work item in the Azure Boards of acme\/app, with a Task per step under it\./);
  kind.value = "issue";
  await fire(kind, "change");
  assert.deepEqual(shownAs(), ["Track in Azure Boards", "Existing work item…", "Work item", "", "ado:acme/app"]);
  assert.equal(squash(note.textContent),
    "Type the number of a work item in the Azure Boards of acme/app: the run works on it, and its steps become Tasks under it.");
  number.value = "#7";
  await fire(number, "input");
  assert.equal(input.value, `track: ado:acme/app#7\ntracker: ado:acme/app${steps}`);
  assert.match(squash(note.textContent), /^Running it works on work item 7 in the Azure Boards of acme\/app: /);
  // One of another project moves the run there.
  number.value = "ado:acme/web#9";
  await fire(number, "input");
  assert.equal(input.value, `track: ado:acme/web#9\ntracker: ado:acme/web${steps}`);
  assert.match(squash(note.textContent), /^Running it works on work item 9 in the Azure Boards of acme\/web: /);
  // A tracker: of another project, or a GitHub repository, beside it: said on the choice.
  await write(`tracker: ado:acme/web\ntrack: ado:acme/app#4${steps}`);
  assert.equal(squash(note.textContent), "The work item is in ado:acme/app, not ado:acme/web. Use its project in both fields.");
  assert.equal(warned(), true);
  assert.deepEqual([timers.length, requests.length], [0, 0], "nothing is looked up on GitHub for a work item");

  // A GitHub repository linked: the work item's project still tracks the run, and nothing is
  // looked up on GitHub; a tracker: naming the repository conflicts with it.
  linkTracker(trackerState({ main: { repo: "acme/app", repo_url: "https://github.com/acme/app", login: "ada" }, signedIn: true }));
  await write(`track: ado:acme/shop#42${steps}`);
  assert.deepEqual(shownAs(), ["Track in Azure Boards", "Existing work item…", "Work item", "ado:acme/shop#42", "ado:acme/shop"]);
  assert.match(squash(note.textContent), /^Running it works on work item 42 in the Azure Boards of acme\/shop: /);
  await write(`tracker: acme/app\ntrack: ado:acme/shop#42${steps}`);
  assert.deepEqual(shownAs().slice(0, 2), ["Track on GitHub", "Existing issue…"]);
  assert.equal(squash(note.textContent), "The work item is in ado:acme/shop, not acme/app. Use its project in both fields.");
  assert.equal(warned(), true);
  assert.deepEqual([timers.length, requests.length], [0, 0], "nothing is looked up on GitHub for a work item");
}

// ---------- Settings › Tracker › Add existing issues (#2814) ----------
async function addCases() {
  mount(index, "section", 'class="card" aria-labelledby="tracker-h"');
  mount(index, "dialog", 'id="board-add-dialog"');
  const fromIssue = document.createElement("button");
  fromIssue.setAttribute("id", "plan-from-issue");
  body.append(fromIssue);
  // The page's waits, run by the test: the count after typing, and the look at a running add.
  const timers = new Map();
  let lastTimer = 0;
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, crypto: require("node:crypto").webcrypto,
    setTimeout: (fn, ms) => {
      timers.set(++lastTimer, { fn, ms });
      return lastTimer;
    },
    clearTimeout: (id) => timers.delete(id),
  }, ...["let tracker = null;", "let github = null;", "const trackRepoLookups", "let planTrack", "let editorTrack", "let syncPlanKind",
    "let syncEditorKind", "const boardAdd = {"].map(statement));
  const waits = () => [...timers.values()].map((t) => t.ms);
  const wait = async (ms) => {
    const [id, timer] = [...timers].find(([, t]) => t.ms === ms) ?? assert.fail(`no wait of ${ms} ms: ${waits()}`);
    timers.delete(id);
    await timer.fn();
    await tick();
  };
  const requests = [];
  let answer = (request) => assert.fail(`no request was expected: ${request.at}`);
  const toasts = [];
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      requests.push(request);
      const { status = 200, body: answered } = await answer(request);
      if (status >= 400) throw new Error(answered.error);
      return JSON.parse(JSON.stringify(answered));
    },
    toast: (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text),
    redrawChats() {}, renderGithubScopes() {},
  });
  load(sandbox, "plan-text.js");
  for (const wiring of ['$("#board-add-form").addEventListener("submit"', '$("#board-add-form").addEventListener("change"',
    '$("#board-add-numbers").addEventListener("input"', '$("#board-add-cancel")', '$("#board-add-dialog").addEventListener("close"']) {
    wire(sandbox, wiring);
  }
  const T = vm.runInContext("({ loadTracker, stamp })", sandbox);
  const card = $("#tracker");
  const dialog = $("#board-add-dialog");
  const field = (id) => $(`#${id}`);
  const count = field("board-add-count");
  const submit = field("board-add-submit");
  const numbers = field("board-add-numbers");
  const choose = async (value) => {
    const radios = dialog.querySelectorAll("input[name=board-add-which]");
    for (const radio of radios) radio.checked = radio.getAttribute("value") === value;
    await fire(radios.find((r) => r.checked), "change");
  };
  const typeNumbers = async (text) => {
    numbers.value = text;
    await fire(numbers, "input");
  };
  const status = () => card.querySelector("#board-add-status").querySelectorAll("p, li").map((p) => squash(p.textContent));
  const button = (text) => card.querySelectorAll("button").find((b) => b.textContent === text);

  const main = {
    repo: "acme/app", host: "github.com", repo_url: "https://github.com/acme/app", login: "ada",
    board: { title: "Work", url: "https://github.com/users/ada/projects/1", statuses: ["Todo", "Done"] },
  };
  const started = Date.now() - 60_000;
  const add = (more) => ({
    repo: "acme/app", what: "every issue and pull request", state: "running", started_ms: started, ended_ms: null, done: 0,
    total: null, stopping: false, summary: null, problems: [], error: null, ...more,
  });
  const linked = (boardAdd) => ({ body: { ...trackerState({ main, signedIn: true }), board_add: boardAdd } });

  // A linked repository with a board offers Add existing issues, and nothing has been added yet.
  answer = () => linked(null);
  await T.loadTracker();
  assert.deepEqual(status(), []);

  // It opens on the open issues not on the board, and counts them before adding anything: the
  // Add button says how many it adds.
  answer = () => ({ body: { adding: 7, on_board: 3, text: "Adds 7 items: 7 open issues to Todo. 3 are on the board already." } });
  await fire(button("Add existing issues"), "click");
  assert.ok(dialog.open);
  assert.equal(squash(field("board-add-desc").textContent), "Puts issues of acme/app on the board Work.");
  assert.deepEqual(requests.at(-1), { at: "POST /api/tracker/add/preview", body: { open_issues: true } });
  assert.equal(count.textContent, "Adds 7 items: 7 open issues to Todo. 3 are on the board already.");
  assert.equal(submit.textContent, "Add 7 items");
  assert.equal(shown(numbers), false);

  // Issue numbers: the field shows, empty isn't a mistake until Add, and what isn't a number is
  // said on the field, with nothing sent.
  const sent = requests.length;
  await choose("numbers");
  assert.equal(shown(numbers), true);
  assert.deepEqual([count.textContent, submit.textContent, field("board-add-numbers-error").textContent], ["", "Add", ""]);
  await typeNumbers("2804, x");
  await wait(400);
  assert.equal(field("board-add-numbers-error").textContent, "x isn't an issue number: type numbers such as 2804, 2805.");
  assert.equal(numbers.getAttribute("aria-invalid"), "true");
  assert.equal(requests.length, sent);
  // Typed with # and spaces, each once: counted as they are typed.
  answer = () => ({ body: { adding: 2, on_board: 0, text: "Adds 2 items: 2 open issues to Todo." } });
  await typeNumbers("#2804, 2805 2804");
  await wait(400);
  assert.deepEqual(requests.at(-1), { at: "POST /api/tracker/add/preview", body: { numbers: [2804, 2805] } });
  assert.deepEqual([field("board-add-numbers-error").textContent, numbers.hasAttribute("aria-invalid")], ["", false]);
  assert.equal(submit.textContent, "Add 2 items");
  // Add before typed numbers are counted counts them first, adding nothing.
  await typeNumbers("2804");
  assert.equal(submit.textContent, "Add");
  await fire(field("board-add-form"), "submit");
  assert.deepEqual(requests.at(-1), { at: "POST /api/tracker/add/preview", body: { numbers: [2804] } });
  assert.ok(dialog.open);
  assert.deepEqual(waits(), [], "counted once");
  // A count the agent refuses says why in its words, keeping what was typed.
  answer = () => ({ status: 400, body: { error: "issue #9999 isn't in acme/app" } });
  await typeNumbers("2804, 9999");
  await wait(400);
  assert.deepEqual([field("board-add-error").textContent, numbers.value, submit.textContent],
    ["issue #9999 isn't in acme/app", "2804, 9999", "Add"]);

  // Everything: counted, then added. While it starts, Add is busy and says so; the agent's
  // refusal shows in the dialog, which stays open.
  answer = () => ({ body: { adding: 410, on_board: 0, text: "Adds 410 items: 7 open issues to Todo, 403 closed ones to Done." } });
  await choose("all");
  assert.deepEqual(requests.at(-1), { at: "POST /api/tracker/add/preview", body: { open: true, closed: true } });
  assert.equal(field("board-add-error").textContent, "");
  assert.equal(submit.textContent, "Add 410 items");
  let release = null;
  answer = () => new Promise((resolve) => {
    release = resolve;
  });
  const adding = fire(field("board-add-form"), "submit");
  await tick();
  assert.deepEqual([submit.getAttribute("aria-disabled"), submit.textContent], ["true", "Adding…"]);
  assert.deepEqual(requests.at(-1), { at: "POST /api/tracker/add", body: { open: true, closed: true } });
  const refusal = "issues are being put on the board already: wait for that add to end, or stop it";
  release({ status: 409, body: { error: refusal } });
  await adding;
  assert.ok(dialog.open);
  assert.equal(field("board-add-error").textContent, refusal);
  answer = () => ({ body: { add: add() } });
  await fire(field("board-add-form"), "submit");
  assert.ok(!dialog.open);

  // The card says how far it is, and looks again every 2 seconds; it keeps going if the page is
  // left, and can be stopped.
  const since = `Adding every issue and pull request to the board, since ${T.stamp(started)}.`;
  assert.deepEqual(status(), [`${since} Reading what to add…`, "It keeps going if you leave this page."]);
  assert.ok(button("Stop adding"));
  answer = (request) => {
    assert.equal(request.at, "GET /api/tracker/add");
    return { body: { add: add({ done: 182, total: 410 }) } };
  };
  await wait(2000);
  assert.equal(status()[0], `${since} Added 182 of 410…`);
  assert.deepEqual(waits(), [2000]);

  // After a refresh, the card shows the add as it runs, still.
  answer = () => linked(add({ done: 200, total: 410 }));
  await T.loadTracker();
  assert.equal(status()[0], `${since} Added 200 of 410…`);
  assert.deepEqual(waits(), [2000], "one look at a time");

  // Stop adding: stopping, it says so until the add ends.
  answer = () => ({ body: { add: add({ done: 200, total: 410, stopping: true }) } });
  await fire(button("Stop adding"), "click");
  assert.deepEqual(requests.at(-1).at, "DELETE /api/tracker/add");
  const stopping = button("Stopping…");
  assert.equal(stopping.getAttribute("aria-disabled"), "true");

  // Once it ends, the card and a notice say what it did, and it stops looking.
  const ended = Date.now();
  const summary = "Stopped after adding 220 items: 7 open issues to Todo, 213 closed ones to Done.";
  const stopped = add({ state: "stopped", done: 220, total: 410, ended_ms: ended, summary, problems: ["#12: GitHub refused it"] });
  answer = () => ({ body: { add: stopped } });
  await wait(2000);
  assert.deepEqual(status(), [`${summary} (${T.stamp(ended)})`, "#12: GitHub refused it"]);
  assert.deepEqual(toasts, [summary]);
  assert.deepEqual(waits(), []);

  // The result stays after a refresh, without saying it again.
  answer = () => linked(stopped);
  await T.loadTracker();
  assert.deepEqual(status(), [`${summary} (${T.stamp(ended)})`, "#12: GitHub refused it"]);
  assert.deepEqual(toasts, [summary]);
  // An add to another repository's board isn't this one's.
  answer = () => linked({ ...stopped, repo: "acme/old" });
  await T.loadTracker();
  assert.deepEqual(status(), []);
}

const sections = {
  settings: settingsCases, links: linksCases, plans: plansCases, composer: composerCases, draft: draftCases,
  workitem: workItemCases, add: addCases,
};
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
