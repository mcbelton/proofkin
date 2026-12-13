// Cases for the Inbox's handlers in the web UI (ui/inbox.js, #2188), run by tests/ui.rs. Settings ›
// Inbox › Inbox actions and its handler dialog load from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API that records
// each request and answers as the agent's GET, POST, PUT and DELETE /api/inbox/actions, GET
// /api/standin (what a topic, and so a handler, picks from) and GET /api/inbox/repos would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "section", 'class="settings-section" id="settings-inbox"');
mount(index, "section", 'id="inbox-panel"');
mount(index, "dialog", 'id="inbox-repo-dialog"');
mount(index, "dialog", 'id="inbox-handler-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`, options.body ? JSON.parse(options.body) : null);
  if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#inbox-handler-dialog")); guardDialog($("#confirm-dialog"));', sandbox);
const S = vm.runInContext("({ loadInboxHandlers, inboxState })", sandbox);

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
  handlers: list, actions: ACTIONS, policies: ["off", "practice", "ask", "auto"], builtins: [], auto_approvals_forbidden_by: null, ...more,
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
  assert.equal(words($("#inbox-handler-skill-status")), "It has no skills: search for one, or show all skills.");
  await type($("#inbox-handler-skill-search"), "release");
  assert.deepEqual(skillRows().map((row) => row.hidden), [true, false]);
  assert.equal(words($("#inbox-handler-skill-status")), '1 skill matches "release".');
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
  await type($("#inbox-handler-about"), "Someone asks when a release ships");
  await type($("#inbox-handler-instructions"), "Answer from the release plan.");
  await tick_($("#inbox-handler-skills-list").querySelector('input[value="release-notes"]'));
  await tick_($("#inbox-handler-mcp-list").querySelector('input[value="get_page"]'));
  await type($("#inbox-handler-mcp-list").querySelector("input.inbox-handler-tools"), "find_issue, read_issue");
  // Ticking an action shows its policy; approving gets a repository's own, where it may act on
  // its own, and picking that says an organization may require a human reviewer.
  await tick_($("#inbox-handler-action-reply-take"));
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
  await type($("#inbox-handler-every"), "30");
  await choose($('input[name="inbox-handler-auto"][value="always"]'));
  // Saved: it says so meanwhile; a refusal shows under the field the agent names, in its
  // words, keeping what was typed.
  const sent = {
    kind: "release-question", about: "Someone asks when a release ships", on: true, instructions: "Answer from the release plan.",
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
  assert.equal($("#inbox-handler-save").disabled, true);
  release({ status: 400, body: { error: "what a kind covers is one line of text", field: "about" } });
  await submitted;
  assert.equal(words($("#inbox-handler-about-error")), "what a kind covers is one line of text");
  assert.equal($("#inbox-handler-about").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-handler-about"));
  assert.equal(dialog.open, true);
  assert.equal($("#inbox-handler-kind").value, "release-question");
  assert.equal(words($("#inbox-handler-save")), "Add handler");
  assert.equal($("#inbox-handler-save").disabled, false);
  // A field the dialog doesn't have shows under the form.
  answer = () => ({ status: 400, body: { error: "handler has no field 'colour'", field: "handler.colour" } });
  await fire(form, "submit");
  requests.length = 0;
  assert.equal(words($("#inbox-handler-error")), "handler has no field 'colour'");
  // Added: the dialog closes, the card lists it and says what approving on its own means, and
  // focus goes to its Change….
  const added = {
    kind: "release-question", about: sent.about, on: true, instructions: sent.instructions, skills: sent.skills, mcp: sent.mcp,
    actions: { reply: { policy: "practice" }, approve: { policy: "ask", repos: { [APP]: "auto" } } },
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
  const changes = {
    about: "Someone asks you to review a pull request", on: true, instructions: "Check the tests first.",
    skills: ["code-review"], mcp: { wiki: ["search_pages"] }, actions: { approve: { policy: "ask", repos: { [APP]: "auto" } } },
    auto: "away", follow: { until: "pull-request-approved", every_mins: 15, for_hours: 72, max_runs: 10 },
    budget: { model_calls_per_day: 20, workiq_calls_per_day: 50, looks_per_day: 300 },
  };
  const changed = { ...review, instructions: "Check the tests first.", actions: changes.actions };
  answer = () => ({ body: { handler: changed, notice: null, handlers: handlers([changed, deploy, added]) } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [`PUT /api/inbox/actions/review ${JSON.stringify(changes)}`]);
  assert.equal(dialog.open, false);
  assert.equal(words($("#inbox-actions-notice")), "", "nothing new approves on its own");
  assert.equal(facts("review").Instructions, "Check the tests first.");
  assert.deepEqual(toasts.splice(0), [{ text: "Saved the handler review", kind: undefined }]);
  assert.equal(document.activeElement, button("review", "change"));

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
  assert.equal(button("review", "switch").disabled, true);
  const off = { ...changed, on: false };
  release({ body: { handler: off, notice: null, handlers: handlers([off, deploy, added]) } });
  await switching;
  assert.deepEqual(head("review"), ["review", "Off"]);
  assert.equal(document.activeElement, button("review", "switch"));
  assert.equal(words(button("review", "switch")), "Turn on");
  assert.deepEqual(toasts.splice(0), [{ text: "Turned the handler review off", kind: undefined }]);
  // Remove asks first, saying what stays; Cancel sends nothing.
  let removing = fire(button("deploy", "remove"), "click");
  await tick();
  assert.equal(words($("#confirm-h")), "Remove the handler deploy?");
  assert.match(words($("#confirm-body")), /Its runs stay in the Inbox until their retention ends\./);
  assert.equal(words($("#confirm-ok")), "Remove handler");
  confirmWith(false);
  await removing;
  assert.deepEqual(requests, []);
  // A refusal shows on the card, in the agent's words.
  answer = () => ({ status: 404, body: { error: "there is no handler of the kind \"deploy\"", field: "kind" } });
  removing = fire(button("deploy", "remove"), "click");
  await tick();
  confirmWith(true);
  await removing;
  requests.length = 0;
  assert.equal(words($("#inbox-actions-error")), "there is no handler of the kind \"deploy\"");
  answer = () => ({ body: { removed: deploy, handlers: handlers([off, added]) } });
  removing = fire(button("deploy", "remove"), "click");
  await tick();
  confirmWith(true);
  await removing;
  assert.deepEqual(requests.splice(0), ["DELETE /api/inbox/actions/deploy"]);
  assert.deepEqual($("#inbox-handlers").children.map((li) => li.dataset.handler), ["review", "release-question"]);
  assert.equal(words($("#inbox-actions-error")), "");
  assert.equal(document.activeElement, $("#inbox-actions-h"));
  assert.deepEqual(toasts.splice(0), [{ text: "Removed the handler deploy", kind: undefined }]);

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

  console.log("ok: Settings › Inbox › Inbox actions lists the handlers and adds, changes, turns off and removes them, picking skills and MCP tools as a topic does, each action's policy per repository (approving at ask unless a repository is opted in while automatic approvals aren't forbidden, which warns of a human reviewer), when auto acts, and the follow option");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
