// Cases for the Rule of Two in the Inbox's handlers (ui/inbox.js, #2668), run by tests/ui.rs.
// Settings › Inbox › Inbox actions and its handler dialog load from ui/index.html on the small
// fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API
// that answers as the agent's GET /api/inbox/actions (each handler with its rule_of_two), GET
// /api/standin and GET /api/inbox/repos, and POST /api/inbox/actions/rule-of-two, which weighs the
// legs of the handler the dialog describes, would.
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
mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "dialog", 'id="inbox-repo-dialog"');
mount(index, "dialog", 'id="inbox-handler-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const RULE = "POST /api/inbox/actions/rule-of-two";
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  const body = options.body ? JSON.parse(options.body) : null;
  requests.push(body ? { call: `${method} ${p}`, body } : `${method} ${p}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`, body);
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
/// Waits past the dialog's pause before it asks for the legs, and for the answer.
const paused = async () => {
  await new Promise((resolve) => setTimeout(resolve, 400));
  await tick();
};
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const card = (kind) => $(`#inbox-handlers [data-handler="${kind}"]`);
const chips = (root) => root.querySelectorAll(".inbox-legs li").map((li) => [words(li), li.dataset.holds]);
const facts = (kind) => {
  const dl = card(kind).querySelector("dl");
  const terms = dl.querySelectorAll("dt").map(words);
  return Object.fromEntries(dl.querySelectorAll("dd").map((dd, at) => [terms[at], words(dd)]));
};
const dialog = $("#inbox-handler-dialog");
const legs = $("#inbox-handler-legs");
const said = $("#inbox-handler-legs-said");
const policy = (action) => $(`#inbox-handler-action-${action}-policy`);
const note = (select) => $(`#${select.getAttribute("aria-describedby").split(" ").at(-1)}`);
const ruleCalls = () => requests.filter((r) => r.call === RULE).map((r) => r.body);
async function tick_(input, checked = true) {
  input.checked = checked;
  await fire(input, "change");
}
async function pick(select, value) {
  select.value = value;
  await fire(select, "change");
}

// ---------- what the agent has ----------
const PLACES = [
  { place: "one-on-one", about: "your 1:1 chats in Teams" },
  { place: "mail", about: "your mail" },
  { place: "github", about: "GitHub's notifications" },
];
const ACTIONS = [
  { action: "reply", about: "reply in the Teams thread it was asked in", policy: "practice" },
  { action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" },
  { action: "approve", about: "approve a pull request, in your name", policy: "ask" },
];
const APP = "github.com/acme/app";
const ALL_THREE = {
  untrusted: true, private: true, outside: true, acts_as_ask: true,
  drop: ["untick Teams", "remove Work IQ <img src=x onerror=alert(1)>", "Reply → Practice"],
};
const TWO = { untrusted: false, private: true, outside: true, acts_as_ask: false, drop: [] };
const teams = {
  kind: "teams-reply", about: "Someone asks a question in Teams", on: true, places: ["one-on-one", "mail"],
  actions: { reply: { policy: "auto" }, review: { policy: "practice" } }, auto: "always",
  budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 }, about_shown: "Someone asks a question in Teams",
  rule_of_two: ALL_THREE,
};
const review = {
  kind: "review", about: "Someone asks you to review a pull request", on: true,
  actions: { review: { policy: "auto" }, approve: { policy: "ask", repos: { [APP]: "auto" } } }, auto: "away",
  budget: { model_calls_per_day: 50, workiq_calls_per_day: 0, looks_per_day: 300 }, about_shown: "Someone asks you to review a pull request",
  rule_of_two: { untrusted: true, private: false, outside: true, acts_as_ask: false, drop: [] },
};
const handlers = {
  handlers: [teams, review], actions: ACTIONS, policies: ["off", "practice", "ask", "auto"], places: PLACES, builtins: [],
  auto_approvals_forbidden_by: null,
};
const repos = { repos: [{ host: "github.com", slug: "acme/app", name: APP, connected: true, on: true }] };
/// The agent: what the dialog's pickers read, and the legs of each draft, `legs(draft)`.
let legsOf = () => assert.fail("no draft was expected");
const agent = (call, body) => {
  if (call === "GET /api/standin") return { body: { offer: { skills: [], mcp: [] } } };
  if (call === "GET /api/inbox/repos") return { body: repos };
  if (call === RULE) return legsOf(body);
  return assert.fail(`no answer for ${call}`);
};

(async () => {
  // ---------- the cards ----------
  answer = () => ({ body: handlers });
  await S.loadInboxHandlers();
  requests.length = 0;
  // Each card shows its three legs as chips, saying in words whether each holds.
  assert.deepEqual(chips(card("teams-reply")), [
    ["reads untrusted text: yes", "true"], ["reads private data: yes", "true"], ["posts or changes state: yes", "true"],
  ]);
  assert.deepEqual(chips(card("review")), [
    ["reads untrusted text: yes", "true"], ["reads private data: no", "false"], ["posts or changes state: yes", "true"],
  ]);
  const list = card("teams-reply").querySelector(".inbox-legs");
  assert.equal(words($(`#${list.getAttribute("aria-labelledby")}`)), "Rule of Two");
  // With all three, its auto says it acts as Ask; with two, auto is auto.
  assert.equal(facts("teams-reply").Actions, "Reply in Teams: auto, acts as Ask: Rule of Two; Review: practice");
  assert.equal(facts("review").Actions, `Review: auto; Approve: ask (${APP}: auto)`);

  // ---------- Change… with all three ----------
  // The saved handler's legs show at once, with nothing asked: the policy still says Auto, with
  // the note, and the dialog says which leg to drop to let it act alone, the agent's words as text.
  answer = agent;
  await fire(card("teams-reply").querySelector("[data-handler-change]"), "click");
  assert.equal(dialog.open, true);
  assert.equal(legs.hidden, false);
  assert.deepEqual(chips(legs), chips(card("teams-reply")));
  assert.equal(policy("reply").value, "auto");
  assert.equal(words(note(policy("reply"))), "acts as Ask: Rule of Two");
  assert.equal(policy("reply").getAttribute("aria-describedby").split(" ")[0], "inbox-handler-action-reply-policy-hint");
  assert.equal(words(note(policy("review"))), "", "a policy that isn't auto has no note");
  assert.equal(words(said),
    "It has all three, so its Auto acts as Ask. To let it act alone, drop one: untick Teams, remove Work IQ <img src=x onerror=alert(1)> or Reply → Practice.");
  assert.equal(said.querySelectorAll("img").length, 0, "the agent's words are text, never markup");
  assert.equal(said.getAttribute("role"), "status");
  await paused();
  assert.deepEqual(ruleCalls(), [], "the saved handler's legs need no request");

  // Changed to Ask, the note goes at once; back at Auto, it comes back.
  legsOf = () => ({ body: ALL_THREE });
  await pick(policy("reply"), "ask");
  assert.equal(words(note(policy("reply"))), "");
  await pick(policy("reply"), "auto");
  assert.equal(words(note(policy("reply"))), "acts as Ask: Rule of Two");
  // Several changes in a row ask once, after the owner pauses.
  await paused();
  assert.equal(ruleCalls().length, 1, "one request for the changes in a row");
  requests.length = 0;

  // Teams unticked: the draft goes to the create route's path plus /rule-of-two, and its answer,
  // two legs, lets auto act: the note and what to drop go, and the select still says Auto.
  const teamsBox = $("#inbox-handler-places-list").querySelector('input[value="one-on-one"]');
  legsOf = (draft) => {
    assert.deepEqual(draft.places, ["mail"]);
    return { body: TWO };
  };
  await tick_(teamsBox, false);
  await paused();
  const [draft] = ruleCalls();
  assert.equal(draft.kind, "teams-reply");
  assert.deepEqual(draft.actions, { reply: "auto", review: "practice" });
  assert.equal(draft.auto, "always");
  assert.equal(draft.budget.workiq_calls_per_day, 50);
  assert.deepEqual(chips(legs), [
    ["reads untrusted text: no", "false"], ["reads private data: yes", "true"], ["posts or changes state: yes", "true"],
  ]);
  assert.equal(words(note(policy("reply"))), "");
  assert.equal(words(said), "");
  assert.equal(policy("reply").value, "auto");
  requests.length = 0;

  // An answer older than the last change is dropped: the newer one shows.
  let release;
  legsOf = () => new Promise((resolve) => { release = () => resolve({ body: TWO }); });
  await tick_(teamsBox, true);
  await paused();
  const slow = release;
  legsOf = () => ({ body: ALL_THREE });
  await type($("#inbox-handler-workiq-calls"), "40");
  await paused();
  slow();
  await tick();
  assert.equal(words(note(policy("reply"))), "acts as Ask: Rule of Two", "the older answer is dropped");
  assert.equal(ruleCalls().at(-1).budget.workiq_calls_per_day, 40);
  requests.length = 0;

  // A draft the agent can't weigh keeps the legs shown, says nothing and toasts nothing.
  legsOf = () => ({ status: 400, body: { error: "a handler's budget gives 0 to 600 Work IQ calls a day", field: "budget.workiq_calls_per_day" } });
  await type($("#inbox-handler-workiq-calls"), "4000");
  await paused();
  assert.equal(ruleCalls().length, 1);
  assert.equal(legs.hidden, false);
  assert.equal(words(note(policy("reply"))), "acts as Ask: Rule of Two");
  assert.equal(words($("#inbox-handler-error")), "");
  assert.deepEqual(toasts, []);
  requests.length = 0;

  // Closed while it waits to ask, it asks nothing.
  await tick_(teamsBox, false);
  $("#inbox-handler-cancel").click();
  await tick();
  if ($("#confirm-dialog").open) {
    $("#confirm-dialog").returnValue = "ok";
    $("#confirm-dialog").close();
    await tick();
  }
  assert.equal(dialog.open, false);
  await paused();
  assert.deepEqual(ruleCalls(), [], "a closed dialog asks nothing");

  // ---------- Add a handler ----------
  // A new handler's legs are asked for as it opens; a repository's own auto gets the note too.
  legsOf = (sent) => {
    assert.equal(sent.kind, "");
    assert.equal(sent.places, null, "everywhere, as it opens");
    return { body: { ...ALL_THREE, drop: ["untick Teams"] } };
  };
  await fire($("#inbox-handler-add"), "click");
  assert.equal(dialog.open, true);
  assert.equal(legs.hidden, true, "nothing shows until the agent says");
  await paused();
  assert.equal(ruleCalls().length, 1);
  assert.equal(legs.hidden, false);
  assert.equal(words(said), "It has all three, so its Auto acts as Ask. To let it act alone, drop one: untick Teams.");
  legsOf = () => ({ body: ALL_THREE });
  await tick_($("#inbox-handler-action-approve-take"));
  await fire($("#inbox-handler-action-approve-add"), "click");
  const row = $("#inbox-handler-action-approve-repos").children[0];
  await pick(row.inputs.repo, APP);
  await pick(row.inputs.policy, "auto");
  assert.equal(words(note(row.inputs.policy)), "acts as Ask: Rule of Two");
  await paused();
  assert.deepEqual(ruleCalls().at(-1).actions, { approve: { policy: "ask", repos: { [APP]: "auto" } } });
  dialog.close();
  requests.length = 0;

  // An agent that doesn't weigh the legs shows none, and says nothing.
  legsOf = () => ({ status: 404, body: { error: "not found" } });
  await fire($("#inbox-handler-add"), "click");
  await paused();
  assert.equal(ruleCalls().length, 1);
  assert.equal(legs.hidden, true);
  assert.deepEqual(toasts, []);
  dialog.close();

  console.log("ok: each Inbox handler shows its Rule of Two's three legs as chips, on its card and in its dialog, which asks the agent for them as it changes; with all three, a policy at Auto still says Auto, with the note \"acts as Ask: Rule of Two\", and the dialog says which leg to drop to let it act alone");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});

async function type(input, text) {
  input.value = text;
  await fire(input, "input");
}
