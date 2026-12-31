// Cases for the Inbox's handlers in the web UI (ui/inbox.js, #2188, #2189), run by tests/ui.rs.
// Settings › Inbox › Inbox actions and its handler dialog load from ui/index.html on the small
// fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an
// API that records each request and answers as the agent's GET, POST, PUT and DELETE
// /api/inbox/actions, GET /api/standin (what a topic, and so a handler, picks from), GET
// /api/inbox/repos, GET /api/inbox, /api/inbox/runs and /api/inbox/follows, and POST
// /api/inbox/follows/{id}/{extend,stop} would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="settings-section" id="settings-inbox"');
mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "dialog", 'id="inbox-repo-dialog"');
mount(index, "dialog", 'id="inbox-handler-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// Whether the last focus left the page's scroll as it is.
let focusedStill = null;
const plainFocus = Element.prototype.focus;
Element.prototype.focus = function focus(options) {
  focusedStill = Boolean(options?.preventScroll);
  plainFocus.call(this);
};

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  // The handler dialog asks for its Rule of Two's legs as it changes (#2668), which
  // tests/inbox_rule_of_two.test.cjs covers: here the agent has none, and the dialog shows none.
  if (p === "/api/inbox/actions/rule-of-two") throw Object.assign(new Error("not found"), { status: 404 });
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`, options.body ? JSON.parse(options.body) : null);
  if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}, statement("const undoOffers")), {
  document, Node, HTMLElement: Element, console, api, crypto: globalThis.crypto,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#inbox-handler-dialog")); guardDialog($("#confirm-dialog"));', sandbox);
const S = vm.runInContext("({ loadInboxHandlers, loadInbox, inboxState })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const card = (kind) => $(`#inbox-handlers [data-handler="${kind}"]`);
const head = (kind) => card(kind).querySelector(".inbox-handler-head").children.map(words);
const facts = (kind) => {
  const dl = card(kind).querySelector("dl");
  const terms = dl.querySelectorAll("dt").map(words);
  return Object.fromEntries(dl.querySelectorAll("dd").map((dd, at) => [terms[at], words(dd)]));
};
const cardButtons = (kind) => card(kind).querySelector(".inbox-handler-buttons").children.map(words);
const button = (kind, which) => card(kind).querySelector(`[data-handler-${which}]`);
const actionRows = () => $("#inbox-handler-actions").children;
const options = (select) => select.querySelectorAll("option").map((o) => o.value);
const dialog = $("#inbox-handler-dialog");
const form = $("#inbox-handler-form");
const deferred = () => {
  let release;
  const answered = new Promise((resolve) => { release = resolve; });
  answer = () => answered;
  return (value) => release(value);
};
/// Answers the confirmation dialog open now: `yes` confirms.
function confirmWith(yes) {
  const confirm = $("#confirm-dialog");
  assert.ok(confirm.open, "a confirmation is asked");
  if (yes) confirm.returnValue = "ok";
  confirm.close();
}
async function type(input, text) {
  input.value = text;
  await fire(input, "input");
}
async function tick_(input, checked = true) {
  input.checked = checked;
  await fire(input, "change");
}
async function pick(select, value) {
  select.value = value;
  await fire(select, "change");
}
/// Chooses `radio`, as a browser does: the others of its group are no longer chosen.
async function choose(radio) {
  for (const other of document.querySelectorAll(`input[name="${radio.getAttribute("name")}"]`)) other.checked = other === radio;
  await fire(radio, "change");
}

// ---------- what the agent has ----------
const PLACES = [
  { place: "one-on-one", about: "your 1:1 chats in Teams" },
  { place: "group-chats", about: "group and meeting chats in Teams" },
  { place: "channels", about: "Teams channels" },
  { place: "mail", about: "your mail" },
  { place: "github", about: "GitHub's notifications" },
  { place: "azure-devops", about: "Azure DevOps' work items and pull requests" },
];
const ACTIONS = [
  { action: "reply", about: "reply in the Teams thread it was asked in", policy: "practice" },
  { action: "reply-mail", about: "reply to the mail it was asked in", policy: "practice" },
  { action: "comment", about: "comment on a work item or an issue", policy: "practice" },
  { action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" },
  { action: "approve", about: "approve a pull request, in your name", policy: "ask" },
  { action: "plan", about: "draft a plan and start it on your peers", policy: "practice" },
  { action: "file", about: "file a work item or an issue", policy: "practice" },
];
const APP = "github.com/acme/app";
const review = {
  kind: "review", about: "Someone asks you to review a pull request", on: true,
  instructions: "Read the change and its tests before you comment.\nThen say what is missing.",
  skills: ["code-review"], mcp: { wiki: ["search_pages"] },
  actions: { review: { policy: "practice" }, approve: { policy: "ask", repos: { [APP]: "auto" } } },
  auto: "away", follow: { until: "pull-request-approved", every_mins: 15, for_hours: 72, max_runs: 10 },
  budget: { model_calls_per_day: 20, workiq_calls_per_day: 50, looks_per_day: 300 },
  about_shown: "Someone asks you to review a pull request",
};
const deploy = {
  kind: "deploy", about: "Someone asks when a release ships", on: false, actions: { reply: { policy: "ask" } }, auto: "always",
  budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 }, about_shown: "Someone asks when a release ships",
};
const handlers = (list, more = {}) => ({
  handlers: list, actions: ACTIONS, policies: ["off", "practice", "ask", "auto"], places: PLACES, builtins: [], auto_approvals_forbidden_by: null,
  ...more,
});
const standin = {
  offer: {
    knowledge: [],
    skills: [{ name: "code-review", description: "Reviews a change for bugs" }, { name: "release-notes", description: "Writes release notes" }],
    mcp: [{ name: "wiki", description: "", tools: ["search_pages", "get_page"], paused: false }, { name: "tracker", description: "", tools: [], paused: false }],
  },
};
const repos = {
  repos: [
    { host: "github.com", slug: "acme/app", name: APP, connected: true, on: true },
    { host: "github.com", slug: "acme/web", name: "github.com/acme/web", connected: true, on: false },
    { host: "github.com", slug: "acme/old", name: "github.com/acme/old", connected: false, on: true },
  ],
};
const picking = (call) => {
  if (call === "GET /api/standin") return { body: standin };
  if (call === "GET /api/inbox/repos") return { body: repos };
  return assert.fail(`no answer for ${call}`);
};
const HUMAN = "Your organization may require a human reviewer, and an automatic approval isn't one: check its rules before you rely on it.";
// Where a handler's real posts go, as GET /api/inbox/actions says it (#2623): before the
// dialog's changes, and after them.
const WHERE = `Teams (reply), as Ada (ada@acme.test); ${APP} (review, approve), as ada`;
const NOW = "Teams (reply), as Ada (ada@acme.test)";
/// Waits, a turn at a time, until `done()` holds.
async function until(done) {
  for (let turn = 0; turn < 50 && !done(); turn += 1) await tick();
  assert.ok(done(), "it came to pass");
}
// #2189's pull request reviews, as GET /api/inbox/actions lists the built-in handler: what a
// handler made from it starts with, and its own settings at their defaults.
const PR_REVIEW = {
  name: "pr-review", kind: "pr-review", about: "Someone asks you to review or approve a pull request on GitHub or Azure Repos", mode: "practice",
  actions: { reply: { policy: "auto" }, review: { policy: "auto" }, approve: { policy: "ask" } },
  follow: { until: "pull-request-approved", every_mins: 10, for_hours: 72, max_runs: 5 },
  settings: { max_lines: 1500, max_files: 60, max_reviews_per_day: 3 },
};

(async () => {
  // Until they load, the card says so and offers nothing.
  assert.equal(words($("#inbox-handlers")), "Loading…");
  assert.equal($("#inbox-handler-add").hidden, true);

  // ---------- the handlers ----------
  answer = () => ({ body: handlers([review, deploy]) });
  await S.loadInboxHandlers();
  assert.deepEqual(requests.splice(0), ["GET /api/inbox/actions"]);
  assert.equal($("#inbox-handler-add").hidden, false);
  // Each handler a card: its kind and whether it is on, what it covers, what it does with each
  // action, when auto acts, what it follows and its tools, then Change…, Turn off and Remove.
  assert.deepEqual($("#inbox-handlers").children.map((li) => li.dataset.handler), ["review", "deploy"]);
  assert.deepEqual(head("review"), ["review", "On"]);
  assert.equal(words(card("review").querySelector(".inbox-handler-about")), "Someone asks you to review a pull request");
  assert.deepEqual(facts("review"), {
    Mode: "Live: each change goes by its policy",
    Places: "Everywhere the Inbox reads",
    Actions: `Review: practice; Approve: ask (${APP}: auto)`,
    "Auto acts": "Only while you are away",
    Follows: "Until its pull request is approved, looking every 15 minutes, for 72 hours and 10 runs at most",
    Instructions: "Read the change and its tests before you comment.…",
    Skills: "code-review",
    Tools: "wiki (search_pages)",
    Budget: "20 model calls, 50 Work IQ calls and 300 looks a day",
  });
  assert.deepEqual(cardButtons("review"), ["Change…", "Turn off", "Remove"]);
  assert.equal(button("review", "change").getAttribute("aria-describedby"), "inbox-handler-item-review-h");
  assert.deepEqual(head("deploy"), ["deploy", "Off"]);
  assert.deepEqual(facts("deploy"), {
    Mode: "Live: each change goes by its policy", Places: "Everywhere the Inbox reads",
    Actions: "Reply in Teams: ask", "Auto acts": "Always", Follows: "No", Instructions: "None", Skills: "None", Tools: "None",
    Budget: "50 model calls, 50 Work IQ calls and 300 looks a day",
  });
  assert.deepEqual(cardButtons("deploy"), ["Change…", "Turn on", "Remove"]);

  // ---------- adding one ----------
  // Add a handler… reads what its pickers offer, then opens the dialog empty: on, no action
  // taken, each showing its policy once ticked, approving at ask and never on its own but in a
  // repository named; no follow; the default budget.
  answer = picking;
  $("#inbox-handler-add").focus();
  await fire($("#inbox-handler-add"), "click");
  assert.deepEqual(requests.splice(0), ["GET /api/standin", "GET /api/inbox/repos"]);
  assert.equal(dialog.open, true);
  assert.equal(words($("#inbox-handler-h")), "Add a handler");
  assert.equal(words($("#inbox-handler-save")), "Add handler");
  assert.equal(document.activeElement, $("#inbox-handler-kind"));
  assert.equal($("#inbox-handler-kind").hasAttribute("readonly"), false);
  assert.equal($("#inbox-handler-builtin-field").hidden, true, "no built-in handler to start from yet");
  assert.equal($("#inbox-handler-on").checked, true);
  // Live, taking requests everywhere: each place the agent lists, ticked; no built-in's settings.
  assert.equal($('input[name="inbox-handler-mode"][value="live"]').checked, true);
  const placeBoxes = () => $("#inbox-handler-places-list").querySelectorAll("input");
  assert.deepEqual(placeBoxes().map((box) => [box.value, box.checked]), PLACES.map((p) => [p.place, true]));
  assert.deepEqual($("#inbox-handler-places-list").querySelectorAll("label.check").map(words), [
    "Your 1:1 chats in Teams", "Group and meeting chats in Teams", "Teams channels", "Your mail", "GitHub's notifications",
    "Azure DevOps' work items and pull requests",
  ]);
  assert.equal($("#inbox-handler-pr-review").hidden, true);
  assert.deepEqual(actionRows().map((row) => words(row.querySelector("label.check"))), [
    "Reply in the Teams thread it was asked in", "Reply to the mail it was asked in", "Comment on a work item or an issue",
    "Comment on or review a pull request, in its threads", "Approve a pull request, in your name",
    "Draft a plan and start it on your peers", "File a work item or an issue",
  ]);
  for (const row of actionRows()) {
    assert.equal(row.querySelector("input.inbox-handler-take").checked, false);
    assert.equal(row.querySelector(".inbox-handler-action-body").hidden, true);
  }
  assert.equal($("#inbox-handler-action-approve-policy").value, "ask");
  assert.deepEqual(options($("#inbox-handler-action-approve-policy")), ["off", "practice", "ask"]);
  assert.equal($("#inbox-handler-action-reply-policy").value, "practice");
  assert.deepEqual(options($("#inbox-handler-action-reply-policy")), ["off", "practice", "ask", "auto"]);
  assert.equal($("#inbox-handler-approve-forbidden").hidden, true);
  assert.equal($('input[name="inbox-handler-auto"][value="away"]').checked, true);
  assert.equal($("#inbox-handler-follow").checked, false);
  assert.equal($("#inbox-handler-follow-fields").hidden, true);
  assert.deepEqual(["model-calls", "workiq-calls", "looks"].map((id) => $(`#inbox-handler-${id}`).value), ["50", "50", "300"]);
  // Its skills as a topic's: none until a search finds one or all show; its MCP tools, a
  // server's to tick when it lists them, else typed.
  const skillRows = () => $("#inbox-handler-skills-list").querySelectorAll("label.check");
  assert.deepEqual(skillRows().map((row) => row.hidden), [true, true]);
  assert.equal(words($("#inbox-handler-skill-all")), "Show all 2 skills");
  // That it has none yet is a muted hint, not a status read out (#2564).
  assert.equal(words($("#inbox-handler-skill-status")), "");
  assert.equal($("#inbox-handler-skill-none").hidden, false);
  assert.match($("#inbox-handler-skill-none").getAttribute("class"), /\bmuted\b/);
  assert.equal($("#inbox-handler-skill-none").hasAttribute("role"), false);
  await type($("#inbox-handler-skill-search"), "release");
  assert.deepEqual(skillRows().map((row) => row.hidden), [true, false]);
  assert.equal(words($("#inbox-handler-skill-status")), '1 skill matches "release".');
  assert.equal($("#inbox-handler-skill-none").hidden, true);
  assert.deepEqual($("#inbox-handler-mcp-list").querySelectorAll("legend").map(words), ["wiki", "tracker"]);
  assert.deepEqual($("#inbox-handler-mcp-list").querySelectorAll("input.inbox-handler-tool").map((i) => i.value), ["search_pages", "get_page"]);
  // A kind not named is said inline, and nothing is sent.
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-kind-error")), "Name the kind of request it handles, like release-question.");
  assert.equal($("#inbox-handler-kind").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-kind"));
  await type($("#inbox-handler-kind"), "release-question");
  assert.equal($("#inbox-handler-kind").hasAttribute("aria-invalid"), false);
  // What a kind of the owner's own covers, missing, is said inline before it is sent (#2564).
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-about-error")), "Say what this kind covers, in a line: triage reads it.");
  assert.equal($("#inbox-handler-about").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-about"));
  await type($("#inbox-handler-about"), "Someone asks when a release ships");
  // Where it takes requests: none ticked is said inline, and nothing is sent.
  for (const box of placeBoxes()) await tick_(box, false);
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-places-error")), "Tick at least one place it takes requests in.");
  assert.equal(document.activeElement, placeBoxes()[0]);
  await tick_(placeBoxes()[0]);
  await tick_(placeBoxes()[3]);
  await type($("#inbox-handler-about"), "Someone asks when a release ships");
  await type($("#inbox-handler-instructions"), "Answer from the release plan.");
  await tick_($("#inbox-handler-skills-list").querySelector('input[value="release-notes"]'));
  await tick_($("#inbox-handler-mcp-list").querySelector('input[value="get_page"]'));
  await type($("#inbox-handler-mcp-list").querySelector("input.inbox-handler-tools"), "find_issue, read_issue");
  // A kind of the owner's own with no action ticked is said under the actions, each box marked
  // and described by it, focus on the first, and nothing is sent (#2564); ticking one clears
  // the marks.
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-actions-error")), "Tick at least one action it may take.");
  assert.equal(document.activeElement, $("#inbox-handler-action-reply-take"));
  const takeBoxes = () => $("#inbox-handler-actions").querySelectorAll("input.inbox-handler-take");
  assert.ok(takeBoxes().length > 1);
  assert.ok(takeBoxes().every((box) => box.getAttribute("aria-invalid") === "true"), "each action's box is marked");
  assert.equal($("#inbox-handler-action-reply-take").getAttribute("aria-describedby"), "inbox-handler-actions-error");
  // Ticking an action shows its policy; approving gets a repository's own, where it may act on
  // its own, and picking that says an organization may require a human reviewer.
  await tick_($("#inbox-handler-action-reply-take"));
  assert.ok(takeBoxes().every((box) => !box.hasAttribute("aria-invalid")), "ticked, none is marked");
  assert.equal($("#inbox-handler-action-reply-body").hidden, false);
  await tick_($("#inbox-handler-action-approve-take"));
  await fire($("#inbox-handler-action-approve-add"), "click");
  const repoRow = $("#inbox-handler-action-approve-repos").children[0];
  assert.equal(document.activeElement, repoRow.inputs.repo);
  assert.deepEqual(options(repoRow.inputs.repo), ["", APP, "github.com/acme/web"], "the connected repositories");
  assert.deepEqual(options(repoRow.inputs.policy), ["off", "practice", "ask", "auto"]);
  assert.equal(repoRow.inputs.policy.value, "ask");
  // A repository's row with none picked is said inline, and nothing is sent.
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-actions-error")), "Pick the repository of each policy of its own, or remove its row.");
  assert.equal(document.activeElement, repoRow.inputs.repo);
  await pick(repoRow.inputs.repo, APP);
  assert.equal(words(repoRow.querySelector(".inbox-handler-warn")), "");
  await pick(repoRow.inputs.policy, "auto");
  const warn = repoRow.querySelector(".inbox-handler-warn");
  assert.equal(words(warn), `It approves pull requests in ${APP} on its own, in your name. ${HUMAN}`);
  assert.equal(warn.getAttribute("role"), "status");
  // A follow until a condition of the owner's own.
  await tick_($("#inbox-handler-follow"));
  assert.equal($("#inbox-handler-follow-fields").hidden, false);
  assert.equal($("#inbox-handler-condition-field").hidden, true);
  await pick($("#inbox-handler-until"), "custom");
  assert.equal($("#inbox-handler-condition-field").hidden, false);
  await type($("#inbox-handler-condition"), "Ada says the release date is set");
  // A number out of its input's bounds is said under that input, in its label's words, and
  // nothing is sent (#2564).
  await type($("#inbox-handler-every"), "3");
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-every-error")), "Give Every (minutes) as a whole number from 5 to 1440.");
  assert.equal($("#inbox-handler-every").getAttribute("aria-invalid"), "true");
  assert.match($("#inbox-handler-every").getAttribute("aria-describedby"), /\binbox-handler-every-error\b/);
  assert.equal(document.activeElement, $("#inbox-handler-every"));
  assert.equal(words($("#inbox-handler-follow-error")), "", "not under the whole follow");
  await type($("#inbox-handler-looks"), "5001");
  await type($("#inbox-handler-every"), "30");
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-every-error")), "");
  assert.equal(words($("#inbox-handler-looks-error")), "Give Follows' looks a day as a whole number from 1 to 5000.");
  assert.equal(document.activeElement, $("#inbox-handler-looks"));
  await type($("#inbox-handler-looks"), "300");
  assert.equal($("#inbox-handler-looks").hasAttribute("aria-invalid"), false);
  await choose($('input[name="inbox-handler-auto"][value="always"]'));
  // Saved: it says so meanwhile; a refusal shows under the field the agent names, in its
  // words, keeping what was typed.
  const sent = {
    kind: "release-question", about: "Someone asks when a release ships", on: true, mode: "live", places: ["one-on-one", "mail"],
    instructions: "Answer from the release plan.",
    skills: ["release-notes"], mcp: { wiki: ["get_page"], tracker: ["find_issue", "read_issue"] },
    actions: { reply: "practice", approve: { policy: "ask", repos: { [APP]: "auto" } } },
    auto: "always", follow: { until: { custom: "Ada says the release date is set" }, every_mins: 30, for_hours: 72, max_runs: 10 },
    budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 },
  };
  let release = deferred();
  let submitted = fire(form, "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/actions ${JSON.stringify(sent)}`]);
  assert.equal(words($("#inbox-handler-save")), "Saving…");
  assert.equal($("#inbox-handler-save").getAttribute("aria-disabled"), "true");
  release({ status: 400, body: { error: "what a kind covers is one line of text", field: "about" } });
  await submitted;
  assert.equal(words($("#inbox-handler-about-error")), "What a kind covers is one line of text.", "said as a sentence");
  assert.equal($("#inbox-handler-about").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-about"));
  assert.equal(dialog.open, true);
  assert.equal($("#inbox-handler-kind").value, "release-question");
  assert.equal(words($("#inbox-handler-save")), "Add handler");
  assert.equal($("#inbox-handler-save").hasAttribute("aria-disabled"), false);
  // A refusal of one of a follow's or a budget's numbers shows under that number's own input,
  // which it marks, describes and goes to, not under the whole section (#2564).
  for (const [field, id, error, said] of [
    ["follow.every_mins", "every", "a follow looks every 5 to 1440 minutes, not 30", "A follow looks every 5 to 1440 minutes, not 30."],
    ["follow.until", "condition", "a follow's own condition is one line", "A follow's own condition is one line."],
    ["budget.looks_per_day", "looks", "a handler's follows make 1 to 5000 looks a day, not 300", "A handler's follows make 1 to 5000 looks a day, not 300."],
  ]) {
    answer = () => ({ status: 400, body: { error, field } });
    await fire(form, "submit");
    requests.length = 0;
    const input = $(`#inbox-handler-${id}`);
    assert.equal(words($(`#inbox-handler-${id}-error`)), said, field);
    assert.equal(input.getAttribute("aria-invalid"), "true", field);
    assert.match(input.getAttribute("aria-describedby"), new RegExp(`\\binbox-handler-${id}-error\\b`), field);
    assert.equal(document.activeElement, input, field);
    assert.equal(words($("#inbox-handler-follow-error")) + words($("#inbox-handler-budget-error")), "", field);
  }
  // The actions the agent lists by their names are said as the dialog's boxes say them, and
  // each box is marked.
  answer = () => ({ status: 400, body: { error: "give the handler the actions it may take (reply, approve), each with its policy", field: "actions" } });
  await fire(form, "submit");
  requests.length = 0;
  assert.equal(words($("#inbox-handler-actions-error")),
    'Give the handler the actions it may take ("Reply in the Teams thread it was asked in", "Approve a pull request, in your name"), each with its policy.');
  assert.equal(document.activeElement, $("#inbox-handler-action-reply-take"));
  assert.ok(takeBoxes().every((box) => box.getAttribute("aria-invalid") === "true"), "each action's box is marked");
  // A field the dialog doesn't have shows under the form.
  answer = () => ({ status: 400, body: { error: "handler has no field 'colour'", field: "handler.colour" } });
  await fire(form, "submit");
  requests.length = 0;
  assert.equal(words($("#inbox-handler-error")), "handler has no field 'colour'");
  // Added: the dialog closes, the card lists it and says what approving on its own means, and
  // focus goes to its Change….
  const added = {
    kind: "release-question", about: sent.about, on: true, mode: "live", places: sent.places, instructions: sent.instructions, skills: sent.skills,
    mcp: sent.mcp, actions: { reply: { policy: "practice" }, approve: { policy: "ask", repos: { [APP]: "auto" } } },
    auto: "always", follow: sent.follow, budget: sent.budget, about_shown: sent.about,
  };
  const notice = `The handler release-question now approves pull requests on its own, in your name, in ${APP} (always). ${HUMAN}`;
  answer = () => ({ body: { handler: added, notice, handlers: handlers([review, deploy, added]) } });
  await fire(form, "submit");
  assert.equal(requests.splice(0).length, 1);
  assert.equal(dialog.open, false);
  assert.deepEqual($("#inbox-handlers").children.map((li) => li.dataset.handler), ["review", "deploy", "release-question"]);
  assert.equal(words($("#inbox-actions-notice")), notice);
  assert.equal($("#inbox-actions-notice").getAttribute("role"), "status");
  assert.deepEqual(toasts.splice(0), [{ text: "Added the handler release-question", kind: undefined }]);
  assert.equal(document.activeElement, button("release-question", "change"));
  assert.equal(focusedStill, false, "the page scrolls to the card just added");
  assert.equal(facts("release-question").Places, "Your 1:1 chats in Teams and your mail");

  // ---------- changing one ----------
  // Change… opens the dialog with the handler as it is: its kind, which names it, read-only.
  answer = picking;
  await fire(button("review", "change"), "click");
  assert.deepEqual(requests.splice(0), ["GET /api/standin"], "the repositories are known already");
  assert.equal(words($("#inbox-handler-h")), "Change the handler review");
  assert.equal(words($("#inbox-handler-save")), "Save handler");
  assert.equal($("#inbox-handler-kind").value, "review");
  assert.equal($("#inbox-handler-kind").hasAttribute("readonly"), true);
  assert.equal(document.activeElement, $("#inbox-handler-about"));
  assert.equal($("#inbox-handler-instructions").value, review.instructions);
  assert.deepEqual(skillRows().map((row) => [row.querySelector("input").value, row.querySelector("input").checked, row.hidden]),
    [["code-review", true, false], ["release-notes", false, true]]);
  assert.equal($("#inbox-handler-mcp-list").querySelector('input[value="search_pages"]').checked, true);
  assert.equal($("#inbox-handler-action-review-take").checked, true);
  assert.equal($("#inbox-handler-action-review-policy").value, "practice");
  const approveRepo = $("#inbox-handler-action-approve-repos").children[0];
  assert.equal(approveRepo.inputs.repo.value, APP);
  assert.equal(approveRepo.inputs.policy.value, "auto");
  assert.equal(words(approveRepo.querySelector(".inbox-handler-warn")), `It approves pull requests in ${APP} on its own, in your name. ${HUMAN}`);
  assert.equal($("#inbox-handler-follow").checked, true);
  assert.equal($("#inbox-handler-until").value, "pull-request-approved");
  assert.equal($("#inbox-handler-model-calls").value, "20");
  await type($("#inbox-handler-instructions"), "Check the tests first.");
  await tick_($("#inbox-handler-action-review-take"), false);
  assert.equal($("#inbox-handler-action-review-body").hidden, true);
  // Into practice: every change it proposes is drafted for the owner to grade.
  assert.equal($('input[name="inbox-handler-mode"][value="live"]').checked, true);
  await choose($('input[name="inbox-handler-mode"][value="practice"]'));
  const changes = {
    about: "Someone asks you to review a pull request", on: true, mode: "practice", places: null, instructions: "Check the tests first.",
    skills: ["code-review"], mcp: { wiki: ["search_pages"] }, actions: { approve: { policy: "ask", repos: { [APP]: "auto" } } },
    auto: "away", follow: { until: "pull-request-approved", every_mins: 15, for_hours: 72, max_runs: 10 },
    budget: { model_calls_per_day: 20, workiq_calls_per_day: 50, looks_per_day: 300 },
  };
  const changed = { ...review, mode: "practice", instructions: "Check the tests first.", actions: changes.actions };
  answer = () => ({ body: { handler: changed, notice: null, handlers: handlers([changed, deploy, added]) } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [`PUT /api/inbox/actions/review ${JSON.stringify(changes)}`]);
  assert.equal(dialog.open, false);
  assert.equal(words($("#inbox-actions-notice")), "", "nothing new approves on its own");
  assert.equal(facts("review").Instructions, "Check the tests first.");
  assert.equal(facts("review").Mode, "Practice: it drafts every change for you to grade");
  assert.deepEqual(head("review"), ["review", "On", "Practice"]);
  assert.deepEqual(toasts.splice(0), [{ text: "Saved the handler review", kind: undefined }]);
  assert.equal(document.activeElement, button("review", "change"));
  assert.equal(focusedStill, true, "saved, its Change… drawn again has the focus without scrolling the page");

  // ---------- while automatic approvals are forbidden ----------
  answer = () => ({ body: handlers([changed, deploy, added], { auto_approvals_forbidden_by: "PROOFKIN_APPROVE_AUTO" }) });
  await S.loadInboxHandlers();
  requests.length = 0;
  // Approving can't be set to act on its own in another repository, and the dialog says why;
  // Cancel closes it, sending nothing.
  answer = picking;
  await fire(button("deploy", "change"), "click");
  requests.length = 0;
  assert.equal($("#inbox-handler-approve-forbidden").hidden, false);
  assert.equal(words($("#inbox-handler-approve-forbidden")),
    "Automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: approving asks you, or is off, wherever it doesn't approve on its own already.");
  await tick_($("#inbox-handler-action-approve-take"));
  await fire($("#inbox-handler-action-approve-add"), "click");
  assert.deepEqual(options($("#inbox-handler-action-approve-repos").children[0].inputs.policy), ["off", "practice", "ask"]);
  await fire($("#inbox-handler-cancel"), "click");
  assert.equal(dialog.open, false);
  assert.deepEqual(requests, []);
  assert.equal(document.activeElement, button("deploy", "change"));
  assert.equal(focusedStill, true, "canceled, its Change… has the focus without scrolling the page");
  // A repository it approves in on its own already keeps that, and Escape closes the dialog.
  await fire(button("review", "change"), "click");
  requests.length = 0;
  const kept = $("#inbox-handler-action-approve-repos").children[0].inputs.policy;
  assert.deepEqual(options(kept), ["off", "practice", "ask", "auto"]);
  assert.equal(kept.value, "auto");
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(dialog.open, false);
  assert.deepEqual(requests, []);

  // ---------- turning one off, and removing one ----------
  release = deferred();
  const switching = fire(button("review", "switch"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ['PUT /api/inbox/actions/review {"on":false}']);
  assert.equal(words(button("review", "switch")), "Turning off…");
  assert.equal(button("review", "switch").getAttribute("aria-disabled"), "true");
  const off = { ...changed, on: false };
  release({ body: { handler: off, notice: null, handlers: handlers([off, deploy, added]) } });
  await switching;
  assert.deepEqual(head("review"), ["review", "Off", "Practice"]);
  assert.equal(document.activeElement, button("review", "switch"));
  assert.equal(words(button("review", "switch")), "Turn on");
  assert.deepEqual(toasts.splice(0), [{ text: "Turned the handler review off", kind: undefined }]);
  // Remove runs at once (#2672): the agent brings a removed handler back for a while, so
  // nothing asks first. A refusal shows on the card, in the agent's words.
  answer = () => ({ status: 404, body: { error: "there is no handler of the kind \"deploy\"", field: "kind" } });
  await fire(button("deploy", "remove"), "click");
  assert.equal($("#confirm-dialog").open, false, "nothing asks first");
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/actions/deploy"]);
  assert.equal(words($("#inbox-actions-error")), "there is no handler of the kind \"deploy\"");
  // Remove says so while it waits, busy and keeping focus (#2670); removed, the list offers
  // Undo where its card was, says so politely, and focus goes to the heading. No toast.
  release = deferred();
  button("deploy", "remove").focus();
  let removing = fire(button("deploy", "remove"), "click");
  await tick();
  assert.equal(words(button("deploy", "remove")), "Removing…");
  assert.equal(button("deploy", "remove").getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, button("deploy", "remove"));
  await fire(button("deploy", "remove"), "click");
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/actions/deploy"], "a second click sends nothing");
  release({ body: { removed: deploy, handlers: handlers([off, added]), undo_ms: 600000, undo_until_ms: 600000 } });
  await removing;
  const listed = () => $("#inbox-handlers").children.map((li) => li.getAttribute("data-handler") ?? `removed ${li.getAttribute("data-handler-removed")}`);
  assert.deepEqual(listed(), ["review", "removed deploy", "release-question"]);
  const removedAt = () => $('#inbox-handlers [data-handler-removed="deploy"]');
  const said = "Removed the handler deploy: Undo brings it back for 10 minutes.";
  assert.equal(words(removedAt().querySelector(".undo-inline span")), said);
  const undo = removedAt().querySelector("[data-undo]");
  assert.equal(words(undo), "Undo");
  assert.equal(words($("#undo-status")), said);
  assert.equal(words($("#inbox-actions-error")), "");
  assert.deepEqual(toasts.splice(0), []);
  // The list drawn again keeps it in its place.
  answer = () => ({ body: handlers([off, added]) });
  await S.loadInboxHandlers();
  requests.length = 0;
  assert.deepEqual(listed(), ["review", "removed deploy", "release-question"]);
  assert.equal(removedAt().querySelector("[data-undo]"), undo);
  // Undo refused: the agent's words show by it, and it stays.
  answer = () => ({ status: 404, body: { error: "the handler deploy was removed for good: its Undo has ended", field: "kind" } });
  undo.focus();
  await fire(undo, "click");
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/actions/deploy/restore"]);
  assert.match(words(removedAt().querySelector(".undo-inline .form-error")), /its Undo has ended/);
  assert.equal(removedAt().querySelector("[data-undo]"), undo);
  // Undo brings it back where it was, with focus on its card, and says so.
  answer = () => ({ body: { handler: deploy, handlers: handlers([off, deploy, added]) } });
  await fire(undo, "click");
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/actions/deploy/restore"]);
  assert.deepEqual(listed(), ["review", "deploy", "release-question"]);
  assert.equal(document.activeElement, button("deploy", "remove"));
  assert.equal(words($("#undo-status")), "Removed the handler deploy: undone.");
  // Once the agent's window ends, the Undo goes and the removal stands.
  answer = () => ({ body: { removed: deploy, handlers: handlers([off, added]), undo_ms: 20, undo_until_ms: 20 } });
  await fire(button("deploy", "remove"), "click");
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/actions/deploy"]);
  assert.equal(words(removedAt().querySelector(".undo-inline span")), "Removed the handler deploy: Undo brings it back for 1 second.");
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(listed(), ["review", "release-question"]);
  assert.equal($("#inbox-handlers").querySelector("[data-undo]"), null);
  assert.deepEqual(requests, []);
  assert.deepEqual(toasts.splice(0), []);


  // ---------- a built-in handler: pull request reviews (#2189) ----------
  answer = () => ({ body: handlers([], { builtins: [PR_REVIEW] }) });
  await S.loadInboxHandlers();
  requests.length = 0;
  // Start from brings what a handler made from it starts with: in practice; replying and
  // reviewing on its own and approving at ask once it is live; its follow; and its own settings
  // at their defaults, in a section of their own.
  answer = picking;
  await fire($("#inbox-handler-add"), "click");
  requests.length = 0;
  assert.equal($("#inbox-handler-builtin-field").hidden, false);
  assert.deepEqual(options($("#inbox-handler-builtin")), ["", "pr-review"]);
  assert.equal($("#inbox-handler-pr-review").hidden, true);
  // What it covers comes with it, unless the owner typed their own (#2564); a kind of the
  // owner's own empties what came with a built-in.
  const aboutInput = $("#inbox-handler-about");
  await type(aboutInput, "Reviews for my team");
  await pick($("#inbox-handler-builtin"), "pr-review");
  assert.equal(aboutInput.value, "Reviews for my team", "what the owner typed stays");
  await type(aboutInput, "");
  await pick($("#inbox-handler-builtin"), "pr-review");
  assert.equal(aboutInput.value, PR_REVIEW.about);
  await pick($("#inbox-handler-builtin"), "");
  assert.equal(aboutInput.value, "");
  await pick($("#inbox-handler-builtin"), "pr-review");
  assert.equal(aboutInput.value, PR_REVIEW.about, "filled again; sent empty below, so that it stays the built-in's");
  assert.equal($("#inbox-handler-kind").value, "pr-review");
  assert.equal($("#inbox-handler-kind").hasAttribute("readonly"), true);
  assert.equal($('input[name="inbox-handler-mode"][value="practice"]').checked, true);
  const ticked = () => actionRows().filter((row) => row.inputs.take.checked).map((row) => [row.dataset.action, row.inputs.policy.value]);
  assert.deepEqual(ticked(), [["reply", "auto"], ["review", "auto"], ["approve", "ask"]]);
  assert.equal($("#inbox-handler-follow").checked, true);
  assert.deepEqual(["until", "every", "for", "runs"].map((id) => $(`#inbox-handler-${id}`).value), ["pull-request-approved", "10", "72", "5"]);
  assert.equal($("#inbox-handler-pr-review").hidden, false);
  const settingFields = () => ["max-lines", "max-files", "reviews", "tone", "squad"].map((id) => $(`#inbox-handler-${id}`).value);
  assert.deepEqual(settingFields(), ["1500", "60", "3", "", ""]);
  assert.deepEqual($("#inbox-handler-tone").querySelectorAll("option").map(words), ["Each place's own", "Professional", "Friendly", "Brief"]);
  // A number missing is said under its own input, and nothing is sent.
  await type($("#inbox-handler-max-files"), "");
  await fire(form, "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($("#inbox-handler-max-files-error")), "Give Most files as a whole number from 1 to 300.");
  assert.equal(words($("#inbox-handler-settings-error")), "");
  assert.equal($("#inbox-handler-max-files").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-max-files"));
  await type($("#inbox-handler-max-files"), "60");
  assert.equal($("#inbox-handler-max-files").hasAttribute("aria-invalid"), false);
  await type($("#inbox-handler-max-lines"), "800");
  await pick($("#inbox-handler-tone"), "friendly");
  await type($("#inbox-handler-squad"), "dev boxes");
  // Sent with its built-in's settings, each at its default as null so that it stays the
  // default; the agent's refusal of one shows under its own input, keeping what was typed, and
  // one of the settings as a whole under the section.
  const made = {
    kind: "pr-review", builtin: "pr-review", about: "", on: true, mode: "practice", places: null, instructions: "", skills: [], mcp: {},
    actions: { reply: "auto", review: "auto", approve: "ask" }, auto: "away",
    follow: { until: "pull-request-approved", every_mins: 10, for_hours: 72, max_runs: 5 },
    budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 },
    settings: { max_lines: 800, max_files: null, max_reviews_per_day: null, tone: "friendly", squad: "dev boxes" },
  };
  answer = () => ({ status: 400, body: { error: "squad: \"dev boxes\" isn't a squad's name", field: "settings.squad" } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/actions ${JSON.stringify(made)}`]);
  assert.equal(words($("#inbox-handler-squad-error")), "Squad: \"dev boxes\" isn't a squad's name.");
  assert.equal($("#inbox-handler-squad").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-squad"));
  assert.equal($("#inbox-handler-squad").value, "dev boxes");
  answer = () => ({ status: 400, body: { error: "max_lines and max_files are whole numbers", field: "settings" } });
  await fire(form, "submit");
  requests.length = 0;
  assert.equal(words($("#inbox-handler-squad-error")), "");
  assert.equal(words($("#inbox-handler-settings-error")), "Max_lines and max_files are whole numbers.");
  assert.equal(document.activeElement, $("#inbox-handler-max-lines"));
  await type($("#inbox-handler-squad"), "devboxes");
  // Added: its card says it practices, and its own settings in the agent's words.
  const reviewing = {
    kind: "pr-review", builtin: "pr-review", about: "", on: true, mode: "practice", places: [], actions: PR_REVIEW.actions, auto: "away",
    follow: PR_REVIEW.follow, budget: made.budget, settings: { max_lines: 800, tone: "friendly", squad: "devboxes" },
    about_shown: PR_REVIEW.about, destination: WHERE,
    settings_shown: [
      { name: "size limit", value: "800 lines and 60 files" }, { name: "squad", value: "#devboxes" },
      { name: "reviews", value: "3 times a day at most" }, { name: "tone", value: "friendly" },
    ],
  };
  answer = () => ({ body: { handler: reviewing, notice: null, handlers: handlers([reviewing], { builtins: [PR_REVIEW] }) } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/actions ${JSON.stringify({ ...made, settings: { ...made.settings, squad: "devboxes" } })}`]);
  assert.equal(dialog.open, false);
  assert.deepEqual(head("pr-review"), ["pr-review", "On", "Practice", "Built in: pr-review"]);
  assert.equal(words(card("pr-review").querySelector('[data-trust="practice"]')), "PRACTICE – nothing is sent");
  assert.equal(card("pr-review").querySelector('[data-trust="practice"]').children[0].localName, "svg", "words and an icon");
  const reviewFacts = facts("pr-review");
  assert.deepEqual([reviewFacts.Mode, reviewFacts.Places, reviewFacts.Actions], [
    "Practice: it drafts every change for you to grade", "Everywhere the Inbox reads", "Reply in Teams: auto; Review: auto; Approve: ask",
  ]);
  assert.deepEqual([reviewFacts["Size limit"], reviewFacts.Squad, reviewFacts.Reviews, reviewFacts.Tone],
    ["800 lines and 60 files", "#devboxes", "3 times a day at most", "Friendly"]);
  toasts.length = 0;
  // Change… shows its settings over their defaults. Taken live, taking requests in Teams and
  // mail only, reviewing a pull request twice a day at most, on each repository's squad.
  answer = picking;
  await fire(button("pr-review", "change"), "click");
  requests.length = 0;
  assert.equal($("#inbox-handler-pr-review").hidden, false);
  assert.deepEqual(settingFields(), ["800", "60", "3", "friendly", "devboxes"]);
  assert.equal($('input[name="inbox-handler-mode"][value="practice"]').checked, true);
  assert.ok(placeBoxes().every((box) => box.checked), "it takes requests everywhere");
  await choose($('input[name="inbox-handler-mode"][value="live"]'));
  await tick_(placeBoxes()[4], false);
  await tick_(placeBoxes()[5], false);
  await type($("#inbox-handler-reviews"), "2");
  await type($("#inbox-handler-squad"), "");
  const live = {
    ...reviewing, mode: "live", places: ["one-on-one", "group-chats", "channels", "mail"], destination: NOW,
    settings: { max_lines: 800, max_reviews_per_day: 2, tone: "friendly" },
    settings_shown: [
      { name: "size limit", value: "800 lines and 60 files" }, { name: "squad", value: "each repository's, by its plan conventions" },
      { name: "reviews", value: "2 times a day at most" }, { name: "tone", value: "friendly" },
    ],
  };
  const livening = {
    about: "", on: true, mode: "live", places: ["one-on-one", "group-chats", "channels", "mail"], instructions: "", skills: [], mcp: {},
    actions: made.actions, auto: "away", follow: made.follow, budget: made.budget,
    settings: { max_lines: 800, max_files: null, max_reviews_per_day: 2, tone: "friendly", squad: null },
  };
  // Taking it live asks first (#2623), naming where its real posts go, as its card had them;
  // it can't be undone, so Cancel has the focus. Cancelled, nothing is sent and the dialog
  // stays open as it was.
  let saving = fire(form, "submit");
  await until(() => $("#confirm-dialog").open);
  assert.equal(words($("#confirm-h")), "Take the handler pr-review live?");
  assert.equal(words($("#confirm-body")),
    `Live, what it makes is posted for real, not drafted for practice: ${WHERE}. A post can't be taken back. To try it first, keep it in practice.`);
  assert.equal(words($("#confirm-ok")), "Take pr-review live");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  confirmWith(false);
  await saving;
  assert.deepEqual(requests, []);
  assert.equal(dialog.open, true);
  // Confirmed, it sends that destination. Where the agent's differs, the dialog's own changes
  // having changed it, it asks again with the agent's, and sends that once confirmed.
  answer = () => ({ status: 409, body: { error: "where its posts go changed: confirm it again", field: "destination", destination: NOW } });
  saving = fire(form, "submit");
  await until(() => $("#confirm-dialog").open);
  confirmWith(true);
  await until(() => requests.length === 1 && $("#confirm-dialog").open);
  assert.deepEqual(requests.splice(0), [`PUT /api/inbox/actions/pr-review ${JSON.stringify({ ...livening, destination: WHERE })}`]);
  assert.equal(words($("#confirm-body")),
    `Where it posts changed since you looked. Live, what it makes is posted for real, not drafted for practice: ${NOW}. A post can't be taken back. To try it first, keep it in practice.`);
  answer = () => ({ body: { handler: live, notice: null, handlers: handlers([live], { builtins: [PR_REVIEW] }) } });
  confirmWith(true);
  await saving;
  assert.deepEqual(requests.splice(0), [`PUT /api/inbox/actions/pr-review ${JSON.stringify({ ...livening, destination: NOW })}`]);
  assert.deepEqual(head("pr-review"), ["pr-review", "On", "Built in: pr-review"]);
  assert.equal(words(card("pr-review").querySelector('[data-trust="live"]')), `LIVE – posts to ${NOW}`);
  assert.equal(card("pr-review").querySelector('[data-trust="practice"]'), null);
  assert.equal(facts("pr-review").Places, "Your 1:1 chats in Teams, group and meeting chats in Teams, Teams channels and your mail");
  assert.equal(facts("pr-review").Reviews, "2 times a day at most");
  toasts.length = 0;

  // ---------- the built-in question and build-failure handlers (#2618) ----------
  // Start from offers them beside pr-review and assigned-work, each in a short line. Each
  // starts in practice with only its own actions, each policy saying the repository it applies
  // in: replying in Teams and to the mail for the questions, a plan for a build failure, which
  // says Proofkin never pushes to the pull request's branch; and its auto acts only while away.
  const asked = (name, about, actions) => ({
    name, kind: name, about, mode: "practice", actions: Object.fromEntries(actions.map((a) => [a, { policy: "practice" }])),
    follow: null, settings: {}, allowed_actions: actions, auto_only_when_away: true,
  });
  const ASSIGNED = {
    name: "assigned-work", kind: "work-item", about: "An issue or a work item assigned to you", mode: "live",
    actions: { comment: { policy: "practice" }, plan: { policy: "practice" } },
    follow: { until: "pull-request-merged", every_mins: 30, for_hours: 168, max_runs: 10 }, settings: {},
    allowed_actions: null, auto_only_when_away: false,
  };
  const REPO_QUESTION = {
    ...asked("repo-question", "A question someone asks you in Teams or in mail about one of your repositories", ["reply", "reply-mail"]),
    settings: { send_conversation: false },
  };
  const STATUS_QUESTION = asked("status-question", "A question about where something of one of your repositories stands", ["reply", "reply-mail"]);
  const BUILD_FAILURE = asked("build-failure", "A build or a check that failed on a pull request you opened yourself", ["plan"]);
  const BUILTINS = [{ ...PR_REVIEW, allowed_actions: null, auto_only_when_away: false }, ASSIGNED, REPO_QUESTION, STATUS_QUESTION, BUILD_FAILURE];
  answer = () => ({ body: handlers([live], { builtins: BUILTINS }) });
  await S.loadInboxHandlers();
  requests.length = 0;
  answer = picking;
  await fire($("#inbox-handler-add"), "click");
  requests.length = 0;
  const startFrom = $("#inbox-handler-builtin");
  assert.deepEqual(startFrom.querySelectorAll("option").map((o) => [o.value, words(o)]), [
    ["", "A kind of your own"],
    ["pr-review", "pr-review: Reviews the pull requests you are asked to review"],
    ["assigned-work", "assigned-work: Plans the issues and work items assigned to you"],
    ["repo-question", "repo-question: Answers questions about one of your repositories"],
    ["status-question", "status-question: Answers where an issue, work item, pull request, plan or release stands"],
    ["build-failure", "build-failure: Plans a fix when a check fails on a pull request you opened"],
  ]);
  const shownActions = () => actionRows().map((row) => row.dataset.action);
  const QUESTION_HINT = "It applies in the repository the question is about, unless that repository has a policy of its own below.";
  const PUSH_NOTE = "Your pull request's branch: Proofkin never pushes to it. A plan that starts opens its own pull request with the fix. Practice drafts the plan for you to grade, Ask waits for your sign-off, and Auto starts it on its own only while you are away.";
  for (const builtin of [REPO_QUESTION, STATUS_QUESTION, BUILD_FAILURE]) {
    await pick(startFrom, builtin.name);
    assert.equal($("#inbox-handler-kind").value, builtin.name);
    assert.equal($("#inbox-handler-kind").hasAttribute("readonly"), true);
    assert.equal($("#inbox-handler-about").value, builtin.about);
    assert.equal($('input[name="inbox-handler-mode"][value="practice"]').checked, true, `${builtin.name} starts in practice`);
    assert.deepEqual(shownActions(), builtin.allowed_actions, `${builtin.name} shows only its own actions`);
    assert.deepEqual(ticked(), builtin.allowed_actions.map((action) => [action, "practice"]));
    for (const action of builtin.allowed_actions) {
      assert.equal($(`#inbox-handler-action-${action}-body`).hidden, false);
      assert.equal(words($(`#inbox-handler-action-${action}-add`)), "Add a repository");
    }
    assert.equal($("#inbox-handler-auto-away").hidden, false);
    assert.equal(words($("#inbox-handler-auto-away")), "This built-in handler acts on its own only while you are away, even at Always.");
    assert.equal($("#inbox-handler-follow").checked, false);
    assert.equal($("#inbox-handler-pr-review").hidden, true);
    // Only a repository question's handler has the setting that sends its conversation (#3053).
    assert.equal($("#inbox-handler-repo-question").hidden, builtin !== REPO_QUESTION);
  }
  for (const action of ["reply", "reply-mail"]) {
    await pick(startFrom, "repo-question");
    assert.equal(words($(`#inbox-handler-action-${action}-policy-hint`)), QUESTION_HINT);
    assert.equal($(`#inbox-handler-action-${action}-policy-note`), null);
    await pick(startFrom, "status-question");
    assert.equal(words($(`#inbox-handler-action-${action}-policy-hint`)), QUESTION_HINT);
  }
  await pick(startFrom, "build-failure");
  const planPolicy = $("#inbox-handler-action-plan-policy");
  assert.equal(words($("#inbox-handler-action-plan-policy-hint")),
    "It applies in the pull request's repository, unless that repository has a policy of its own below.");
  assert.equal(words($("#inbox-handler-action-plan-policy-note")), PUSH_NOTE);
  assert.ok(planPolicy.getAttribute("aria-describedby").split(" ").includes("inbox-handler-action-plan-policy-note"));
  // A repository's own policy of its plan; a kind of the owner's own then offers every action
  // again, keeping what was ticked, and the notes go.
  await fire($("#inbox-handler-action-plan-add"), "click");
  const planRepo = () => $("#inbox-handler-action-plan-repos").children[0].inputs;
  await pick(planRepo().repo, APP);
  await pick(planRepo().policy, "ask");
  await pick(startFrom, "");
  assert.equal(actionRows().length, ACTIONS.length);
  assert.deepEqual(ticked(), [["plan", "practice"]]);
  assert.deepEqual([planRepo().repo.value, planRepo().policy.value], [APP, "ask"]);
  assert.equal(words($("#inbox-handler-action-plan-policy-hint")), "Where no repository below has a policy of its own, and where a request names none.");
  assert.equal($("#inbox-handler-action-plan-policy-note"), null);
  assert.equal($("#inbox-handler-auto-away").hidden, true);
  // Started from build-failure again, it is sent with its plan's policy in that repository.
  await pick(startFrom, "build-failure");
  assert.equal($("#inbox-handler-action-plan-repos").children.length, 0);
  await fire($("#inbox-handler-action-plan-add"), "click");
  await pick(planRepo().repo, APP);
  await pick(planRepo().policy, "ask");
  const fixing = {
    kind: "build-failure", builtin: "build-failure", about: "", on: true, mode: "practice", places: null, instructions: "", skills: [], mcp: {},
    actions: { plan: { policy: "practice", repos: { [APP]: "ask" } } }, auto: "away", follow: null,
    budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 },
  };
  const fixer = {
    ...fixing, places: [], actions: { plan: { policy: "practice", repos: { [APP]: "ask" } } }, about_shown: BUILD_FAILURE.about,
  };
  answer = () => ({ body: { handler: fixer, notice: null, handlers: handlers([live, fixer], { builtins: BUILTINS }) } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/actions ${JSON.stringify(fixing)}`]);
  assert.equal(dialog.open, false);
  assert.deepEqual(head("build-failure"), ["build-failure", "On", "Practice", "Built in: build-failure"]);
  assert.equal(facts("build-failure").Actions, `Plan: practice (${APP}: ask)`);
  toasts.length = 0;
  // Change… shows its plan, its repository's own policy and the notes again.
  answer = picking;
  await fire(button("build-failure", "change"), "click");
  requests.length = 0;
  assert.deepEqual(shownActions(), ["plan"]);
  assert.deepEqual([planRepo().repo.value, planRepo().policy.value], [APP, "ask"]);
  assert.equal(words($("#inbox-handler-action-plan-policy-note")), PUSH_NOTE);
  assert.equal($("#inbox-handler-auto-away").hidden, false);
  await fire($("#inbox-handler-cancel"), "click");
  assert.equal(dialog.open, false);
  assert.deepEqual(requests, []);

  // ---------- sending a question's conversation to its answering task (#3053) ----------
  // Off until the owner ticks it; ticked, it is sent and shown again by Change…; a refusal
  // naming it shows under it; and unticked, it goes back to its default.
  const sendConversation = $("#inbox-handler-send-conversation");
  const sentSettings = () => requests.splice(0).map((call) => JSON.parse(call.slice(call.indexOf("{"))).settings);
  await fire($("#inbox-handler-add"), "click");
  await pick(startFrom, "repo-question");
  assert.equal(sendConversation.checked, false);
  assert.equal(words(sendConversation.closest("label")), "Send the question's conversation to the answering task");
  requests.length = 0;
  answer = () => ({ status: 400, body: { error: "send_conversation is true or false", field: "settings.send_conversation" } });
  await fire(form, "submit");
  assert.deepEqual(sentSettings(), [{ send_conversation: null }]);
  assert.equal(dialog.open, true);
  assert.equal(words($("#inbox-handler-send-conversation-error")), "Send_conversation is true or false.");
  sendConversation.checked = true;
  const asking = {
    ...fixer, kind: "repo-question", builtin: "repo-question", about_shown: REPO_QUESTION.about,
    actions: REPO_QUESTION.actions, settings: { send_conversation: true },
  };
  answer = () => ({ body: { handler: asking, notice: null, handlers: handlers([live, asking], { builtins: BUILTINS }) } });
  await fire(form, "submit");
  assert.deepEqual(sentSettings(), [{ send_conversation: true }]);
  assert.equal(dialog.open, false);
  answer = picking;
  await fire(button("repo-question", "change"), "click");
  assert.equal($("#inbox-handler-repo-question").hidden, false);
  assert.equal(sendConversation.checked, true);
  sendConversation.checked = false;
  requests.length = 0;
  answer = () => ({ body: { handler: { ...asking, settings: {} }, notice: null, handlers: handlers([live], { builtins: BUILTINS }) } });
  await fire(form, "submit");
  assert.deepEqual(sentSettings(), [{ send_conversation: null }]);
  assert.equal(dialog.open, false);
  toasts.length = 0;

  answer = () => ({ body: handlers([live], { builtins: [PR_REVIEW] }) });
  await S.loadInboxHandlers();
  requests.length = 0;

  // ---------- what a handler follows now (#2189) ----------
  // Its card lists each of its follows that follows still: what it follows and until when,
  // where it stands, its runs and looks, its next look and its deadline, Extend… and Stop. Not
  // those that ended, nor another handler's.
  const follow = {
    id: "5e6f7a8b", handler: "pr-review", request: "a1b2c3d4", thing: { kind: "pull-request", repo: APP, number: 12 },
    until: "pull-request-approved", every_mins: 10, max_runs: 5, started: 1, deadline: 2000, status: "following", runs: 1, looks: 3,
    why: "its review of head 4f2a9c1 runs on #devboxes", what: `pull request ${APP}#12`, until_shown: "its pull request is approved",
    started_ms: 1000, deadline_ms: 2000000, next_ms: 5000, looked_ms: 4000, ended_ms: null,
  };
  const done = { ...follow, id: "6f7a8b9c", status: "done", why: "what it waited for came", next_ms: null, ended_ms: 3000 };
  const others = { ...follow, id: "7a8b9c0d", handler: "review" };
  answer = (call) => {
    if (call === "GET /api/inbox?limit=50") return { body: { on: true, requests: [], counts: { waiting: 0, new: 0, triaged: 0, ignored: 0 }, tallies: {} } };
    if (call === "GET /api/inbox/runs") return { body: { runs: [] } };
    if (call === "GET /api/inbox/follows") return { body: { follows: [follow, done, others] } };
    return assert.fail(`no answer for ${call}`);
  };
  await S.loadInbox();
  assert.deepEqual(requests.splice(0), ["GET /api/inbox?limit=50", "GET /api/inbox/runs", "GET /api/inbox/follows"]);
  const follows = () => card("pr-review").querySelector(".inbox-handler-follows");
  const followed = () => follows()?.querySelector('[data-follow="5e6f7a8b"]') ?? null;
  const cardControl = (key) => $("#inbox-handlers").querySelector(`[data-inbox-focus="${key}"]`);
  assert.equal(words(follows().querySelector("h5")), "What it follows now (1)");
  assert.equal(follows().querySelector("ul").getAttribute("aria-labelledby"), "inbox-handler-item-pr-review-follows-h");
  assert.deepEqual(follows().querySelectorAll("[data-follow]").map((li) => li.dataset.follow), ["5e6f7a8b"]);
  assert.equal(words(followed().querySelector(".inbox-follow-what")), `Pull request ${APP}#12, until its pull request is approved`);
  assert.equal(words(followed().querySelector(".status")), "Waiting");
  assert.equal(words(followed().querySelector(".status-detail")), "Following");
  assert.deepEqual(followed().querySelectorAll("p").filter((p) => p.textContent).map(words), [
    "1 of 5 runs · 3 looks · looks next at 5000 · last looked at 4000 · stops by at 2000000", "Its review of head 4f2a9c1 runs on #devboxes.",
  ]);
  assert.deepEqual(followed().querySelector(".inbox-answer-buttons").children.map(words), ["Extend…", "Stop"]);
  // Extend… asks for more hours or runs under it, then shows its new deadline and runs.
  await fire(cardControl("hf-5e6f7a8b-extend"), "click");
  assert.equal(cardControl("hf-5e6f7a8b-extend").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, $("#inbox-hf-5e6f7a8b-hours"));
  await type($("#inbox-hf-5e6f7a8b-hours"), "24");
  release = deferred();
  submitted = fire($("#inbox-hf-5e6f7a8b-extend"), "submit");
  await tick();
  assert.deepEqual(requests.splice(0), ['POST /api/inbox/follows/5e6f7a8b/extend {"hours":24}']);
  assert.equal(words($("#inbox-hf-5e6f7a8b-extend").querySelector('button[type="submit"]')), "Extending…");
  const extended = { ...follow, deadline_ms: 88400000 };
  release({ body: { follow: extended } });
  await submitted;
  assert.equal($("#inbox-hf-5e6f7a8b-extend"), null);
  assert.match(words(followed().querySelector(".task-meta")), /stops by at 88400000$/);
  assert.equal(document.activeElement, cardControl("hf-5e6f7a8b-extend"));
  assert.deepEqual(toasts.splice(0), [{ text: `Extended the follow of pull request ${APP}#12`, kind: undefined }]);
  // Stop asks first; a refusal shows on the follow, in the agent's words.
  answer = () => ({ status: 409, body: { error: "it doesn't follow any more: it is done (what it waited for came)" } });
  let stopping = fire(cardControl("hf-5e6f7a8b-stop"), "click");
  await tick();
  assert.equal(words($("#confirm-h")), `Stop following pull request ${APP}#12?`);
  confirmWith(true);
  await stopping;
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/follows/5e6f7a8b/stop"]);
  assert.equal(words($("#inbox-hf-5e6f7a8b-error")), "it doesn't follow any more: it is done (what it waited for came)");
  assert.equal(document.activeElement, cardControl("hf-5e6f7a8b-stop"));
  // Stopped: it says so while it stops, then the card drops it, and focus goes to the handler.
  release = deferred();
  stopping = fire(cardControl("hf-5e6f7a8b-stop"), "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/follows/5e6f7a8b/stop"]);
  assert.equal(words(cardControl("hf-5e6f7a8b-stop")), "Stopping…");
  assert.equal(cardControl("hf-5e6f7a8b-stop").getAttribute("aria-disabled"), "true");
  release({ body: { follow: { ...extended, status: "stopped", why: "stopped by you", next_ms: null, ended_ms: 20000 } } });
  await stopping;
  assert.equal(follows(), null, "it follows nothing now");
  assert.equal(document.activeElement, card("pr-review").querySelector("h4"));
  assert.deepEqual(toasts.splice(0), [{ text: `Stopped following pull request ${APP}#12`, kind: undefined }]);
  assert.equal(S.inboxState.follows.find((f) => f.id === "5e6f7a8b").status, "stopped");

  // ---------- none, and a digital worker's ----------
  answer = () => ({ body: handlers([]) });
  await S.loadInboxHandlers();
  assert.equal(words($("#inbox-handlers")),
    "No handlers yet. Add one, and triage names its kind for the requests it handles; until then, every request that needs action waits for you.");
  answer = () => ({ status: 403, body: { error: "'helper' is a digital worker of 'ada': the Inbox is its owner's alone" } });
  await S.loadInboxHandlers();
  requests.length = 0;
  assert.equal(words($("#inbox-handlers")), "A digital worker has no Inbox: its owner's agent has it, with its handlers.");
  assert.equal($("#inbox-handler-add").hidden, true);
  assert.deepEqual(toasts, []);

  console.log("ok: Settings › Inbox › Inbox actions lists the handlers and adds, changes, turns off and removes them, picking skills and MCP tools as a topic does, where it takes requests, practice or live, each action's policy per repository (approving at ask unless a repository is opted in while automatic approvals aren't forbidden, which warns of a human reviewer), when auto acts, the follow option and a built-in handler's own settings (#2189's size limit, reviews a day, squad and the reply's tone); each handler's card lists what it follows now, with Extend… and Stop");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
