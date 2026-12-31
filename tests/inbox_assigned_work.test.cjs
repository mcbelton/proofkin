// Cases for the assigned-work handler's part of Settings › Inbox › Inbox actions in the web UI
// (ui/inbox.js, #2193), run by tests/ui.rs. The card, the Inbox panel and the settings dialog
// load from ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's own
// functions (tests/app-loader.cjs) and an API that records each request and answers as the
// agent's GET and PUT /api/inbox/assigned-work and POST /api/inbox/follows/{id}/extend and
// /stop would.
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
mount(index, "dialog", 'id="inbox-assigned-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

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
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api, crypto: globalThis.crypto,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
});
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#inbox-assigned-dialog")); guardDialog($("#confirm-dialog"));', sandbox);
const S = vm.runInContext("({ loadInboxAssigned, loadInboxHandlers, inboxState })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const facts = () => {
  const dl = $("#inbox-assigned-settings");
  const terms = dl.querySelectorAll("dt").map(words);
  return Object.fromEntries(dl.querySelectorAll("dd").map((dd, at) => [terms[at], words(dd)]));
};
const card = (id) => $(`#inbox-assigned-follows [data-follow="${id}"]`);
const top = (id) => card(id).querySelector(".inbox-follow-top").children.map(words);
const meta = (id) => words(card(id).querySelector(".task-meta"));
const notes = (id) => card(id).querySelectorAll(".muted").map(words);
const buttons = (id) => (card(id).querySelector(".inbox-answer-buttons")?.children ?? []).map(words);
const control = (id, name) => card(id).querySelector(`[data-assigned-focus="${id}-${name}"]`);
const dialog = $("#inbox-assigned-dialog");
const form = $("#inbox-assigned-form");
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
async function check(input, checked) {
  input.checked = checked;
  await fire(input, "change");
}
async function pick(select, value) {
  select.value = value;
  await fire(select, "change");
}

// ---------- what the agent has ----------
const APP = "github.com/acme/app";
const MINUTE = 60 * 1000;
const HOUR = 60 * MINUTE;
const NOW = 1796000000000;
const settings = {
  work_repositories_only: true,
  me: { "dev.azure.com": ["alice@contoso.com"], "github.com": ["alice-gh", "alice"] },
  members: { [APP]: ["devbox1", "#work"] },
};
const following = {
  id: "0a1b2c3d", handler: "work-item", request: "r1", status: "following",
  what: `issue ${APP}#5 and its pull request ${APP}#12`, until: "pull-request-merged", until_shown: "its pull request is merged",
  runs: 1, max_runs: 10, looks: 3, failures: 0, started_ms: NOW, deadline_ms: NOW + 168 * HOUR, next_ms: NOW + 92 * MINUTE,
  looked_ms: NOW + 62 * MINUTE, ended_ms: null, through: { repo: APP, plan: 7, run: "run-7", pull: 12 },
};
const done = {
  id: "1b2c3d4e", handler: "work-item", request: "r2", status: "done",
  what: `issue ${APP}#6 and its pull request ${APP}#14`, until: "pull-request-merged", until_shown: "its pull request is merged",
  runs: 2, max_runs: 10, looks: 9, failures: 0, started_ms: NOW, deadline_ms: NOW + 168 * HOUR, next_ms: null,
  looked_ms: NOW + 5 * HOUR, ended_ms: NOW + 5 * HOUR, why: "its pull request was merged", evidence: "state: merged",
  through: { repo: APP, plan: 8, run: "run-8", pull: 14 },
};
const assigned = (given, follows) => ({ settings: given, error: null, follows });

(async () => {
  // Until it loads, the part is hidden.
  assert.equal($("#inbox-assigned").hidden, true);

  // ---------- its settings and what it follows through ----------
  answer = () => ({ body: assigned(settings, [following, done]) });
  await S.loadInboxAssigned();
  assert.deepEqual(requests.splice(0), ["GET /api/inbox/assigned-work"]);
  assert.equal($("#inbox-assigned").hidden, false);
  assert.equal($("#inbox-assigned").getAttribute("aria-labelledby"), "inbox-assigned-h");
  assert.equal(words($("#inbox-assigned-h")), "Assigned work");
  assert.deepEqual(facts(), {
    "Work repositories only": "Yes",
    "Your names": "dev.azure.com: alice@contoso.com; github.com: alice-gh, alice",
    Members: `${APP}: devbox1, #work`,
  });
  assert.equal(words($("#inbox-assigned-error")), "");
  assert.equal($("#inbox-assigned-change").hidden, false);
  // Each plan it follows through, newest first: what it follows and until when, where it
  // stands, its runs and looks, its next look and deadline (or when it ended, why and what
  // showed it), and Extend… and Stop while it follows.
  assert.deepEqual($("#inbox-assigned-follows").children.map((li) => li.dataset.follow), [following.id, done.id]);
  assert.deepEqual(top(following.id), [`${following.what} until its pull request is merged`, "Waiting", "Following"]);
  assert.equal(meta(following.id),
    `1 of 10 runs · 3 looks · looks next at ${following.next_ms} · last looked at ${following.looked_ms} · stops by at ${following.deadline_ms}`);
  assert.deepEqual(buttons(following.id), ["Extend…", "Stop"]);
  assert.equal(control(following.id, "stop").getAttribute("aria-describedby"), `inbox-assigned-f-${following.id}-what`);
  assert.deepEqual(top(done.id), [`${done.what} until its pull request is merged`, "Done"]);
  assert.equal(meta(done.id), `2 of 10 runs · 9 looks · ended at ${done.ended_ms}`);
  assert.deepEqual(notes(done.id), ["Its pull request was merged.", "What showed it: state: merged."]);
  assert.deepEqual(buttons(done.id), []);

  // As they come: none of the owner's names, no members, following nothing.
  answer = () => ({ body: assigned({ work_repositories_only: false, me: {}, members: {} }, []) });
  await S.loadInboxAssigned();
  requests.length = 0;
  assert.deepEqual(facts(), {
    "Work repositories only": "No: every repository on for your Inbox",
    "Your names": "None: work assigned to the accounts your repositories are connected with",
    Members: "None: no plan is drafted for any repository's work",
  });
  assert.equal(words($("#inbox-assigned-follows")), "Nothing yet. Each plan it starts is followed here until its pull request merges.");
  // Settings that aren't valid say why, and can still be changed.
  const invalid = "the assigned-work settings in C:/alice/inbox/assigned-work.json aren't valid: \"dev box\" isn't a member";
  answer = () => ({ body: { settings: null, error: invalid, follows: [] } });
  await S.loadInboxAssigned();
  requests.length = 0;
  assert.equal(words($("#inbox-assigned-error")), `Its settings aren't valid, so it doesn't run until you fix them: ${invalid}`);
  assert.deepEqual(facts(), {});
  assert.equal($("#inbox-assigned-change").hidden, false);
  // A failed read says so, in the agent's words; a digital worker's agent has no Inbox, and the
  // part hides without a word.
  answer = () => ({ status: 500, body: { error: "the follows can't be read" } });
  await S.loadInboxAssigned();
  requests.length = 0;
  assert.equal(words($("#inbox-assigned-error")), "The assigned-work settings can't be read: the follows can't be read");
  assert.equal($("#inbox-assigned-change").hidden, true);
  answer = () => ({ status: 403, body: { error: "'helper' is a digital worker of 'ada': the Inbox is its owner's alone" } });
  await S.loadInboxAssigned();
  requests.length = 0;
  assert.equal($("#inbox-assigned").hidden, true);
  assert.deepEqual(toasts, []);

  // ---------- changing them ----------
  answer = () => ({ body: assigned(settings, [following, done]) });
  await S.loadInboxAssigned();
  requests.length = 0;
  // Change… opens the dialog with the settings as they are, one host or repository a line.
  $("#inbox-assigned-change").focus();
  await fire($("#inbox-assigned-change"), "click");
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, $("#inbox-assigned-only"));
  assert.equal($("#inbox-assigned-only").checked, true);
  assert.equal($("#inbox-assigned-me").value, "dev.azure.com: alice@contoso.com\ngithub.com: alice-gh, alice");
  assert.equal($("#inbox-assigned-members").value, `${APP}: devbox1, #work`);
  assert.deepEqual(requests, []);
  // A line that isn't a key, a colon and its names is said under its field, sending nothing.
  await check($("#inbox-assigned-only"), false);
  await type($("#inbox-assigned-members"), `${APP}: devbox1\nhttps://github.com/acme/web`);
  await fire(form, "submit");
  assert.deepEqual(requests, [], "nothing is sent");
  assert.equal(words($("#inbox-assigned-members-error")), "Write a repository, a colon, then its members: “https://github.com/acme/web” isn't one.");
  assert.equal($("#inbox-assigned-members").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-assigned-members"));
  // Fixed, it sends them whole: a repository by its URL, a peer with its @, and a repository
  // with no member left out, so that it has none.
  await type($("#inbox-assigned-members"), `${APP}: devbox1, @devbox2\nhttps://github.com/acme/web: #any\ngithub.com/acme/old:`);
  assert.equal($("#inbox-assigned-members").hasAttribute("aria-invalid"), false);
  await type($("#inbox-assigned-me"), "github.com:alice-gh\n\ndev.azure.com: alice@contoso.com");
  const sent = {
    work_repositories_only: false,
    me: { "github.com": ["alice-gh"], "dev.azure.com": ["alice@contoso.com"] },
    members: { [APP]: ["devbox1", "@devbox2"], "https://github.com/acme/web": ["#any"] },
  };
  let release = deferred();
  let saving = fire(form, "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [`PUT /api/inbox/assigned-work ${JSON.stringify(sent)}`]);
  assert.equal(words($("#inbox-assigned-save")), "Saving…");
  assert.equal($("#inbox-assigned-save").getAttribute("aria-disabled"), "true");
  // A refusal shows under the field the agent names, in its words, keeping what was typed.
  const notConnected = "\"members\" names a repository: \"https://github.com/acme/web\" isn't a connected repository";
  release({ status: 400, body: { error: notConnected, field: "members" } });
  await saving;
  assert.equal(words($("#inbox-assigned-members-error")), notConnected);
  assert.equal($("#inbox-assigned-members").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#inbox-assigned-members"));
  assert.equal(dialog.open, true);
  assert.equal($("#inbox-assigned-members").value, `${APP}: devbox1, @devbox2\nhttps://github.com/acme/web: #any\ngithub.com/acme/old:`);
  assert.equal(words($("#inbox-assigned-save")), "Save changes");
  assert.equal($("#inbox-assigned-save").hasAttribute("aria-disabled"), false);
  // One that names no field of the dialog shows under the form.
  answer = () => ({ status: 400, body: { error: "settings has no field 'colour'", field: "settings.colour" } });
  await fire(form, "submit");
  requests.length = 0;
  assert.equal(words($("#inbox-assigned-dialog-error")), "settings has no field 'colour'");
  // Saved: the dialog closes, the part shows them, and focus goes back to Change….
  await type($("#inbox-assigned-members"), `${APP}: devbox1, @devbox2`);
  const saved = { work_repositories_only: false, me: { "dev.azure.com": ["alice@contoso.com"], "github.com": ["alice-gh"] }, members: { [APP]: ["devbox1", "devbox2"] } };
  answer = () => ({ body: assigned(saved, [following, done]) });
  await fire(form, "submit");
  assert.equal(requests.splice(0).length, 1);
  assert.equal(dialog.open, false);
  assert.deepEqual(facts(), {
    "Work repositories only": "No: every repository on for your Inbox",
    "Your names": "dev.azure.com: alice@contoso.com; github.com: alice-gh",
    Members: `${APP}: devbox1, devbox2`,
  });
  assert.deepEqual(toasts.splice(0), [{ text: "Saved the assigned-work settings", kind: undefined }]);
  assert.equal(document.activeElement, $("#inbox-assigned-change"));
  // Cancel, after a change, asks first (#2565): Keep editing keeps what was typed, Discard closes
  // it, sending nothing.
  await fire($("#inbox-assigned-change"), "click");
  await type($("#inbox-assigned-me"), "github.com: someone-else");
  await fire($("#inbox-assigned-cancel"), "click");
  assert.equal(words($("#confirm-h")), "Discard your changes?");
  confirmWith(false);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(dialog.open, true);
  assert.equal($("#inbox-assigned-me").value, "github.com: someone-else");
  assert.equal(document.activeElement, $("#inbox-assigned-me"));
  await fire($("#inbox-assigned-cancel"), "click");
  confirmWith(true);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(dialog.open, false);
  assert.deepEqual(requests, []);
  assert.equal(document.activeElement, $("#inbox-assigned-change"));

  // ---------- extending a follow-through ----------
  await fire(control(following.id, "extend"), "click");
  const extendForm = () => $(`#inbox-assigned-f-${following.id}-extend`);
  const hours = () => $(`#inbox-assigned-f-${following.id}-hours`);
  assert.ok(extendForm(), "Extend… opens its form under the card");
  assert.equal(control(following.id, "extend").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, hours());
  // Nothing to add is said, sending nothing.
  await fire(extendForm(), "submit");
  assert.deepEqual(requests, []);
  assert.equal(words($(`#inbox-assigned-f-${following.id}-extend-error`)), "Give the hours or the runs to add.");
  await type(hours(), "24");
  release = deferred();
  const extending = fire(extendForm(), "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/follows/${following.id}/extend {"hours":24}`]);
  assert.equal(words(control(following.id, "extend-save")), "Extending…");
  assert.equal(control(following.id, "extend-save").getAttribute("aria-disabled"), "true");
  release({ status: 400, body: { error: "a follow follows at most 14 days from when it started", field: "hours" } });
  await extending;
  assert.equal(words($(`#inbox-assigned-f-${following.id}-extend-error`)), "a follow follows at most 14 days from when it started");
  assert.equal(hours().value, "24");
  assert.equal(document.activeElement, hours());
  const longer = { ...following, deadline_ms: following.deadline_ms + 24 * HOUR };
  answer = () => ({ body: { follow: longer } });
  await fire(extendForm(), "submit");
  requests.length = 0;
  assert.equal(extendForm(), null, "extended, its form closes");
  assert.match(meta(following.id), new RegExp(`stops by at ${longer.deadline_ms}$`));
  assert.equal(document.activeElement, control(following.id, "extend"));
  assert.deepEqual(toasts.splice(0), [{ text: `Extended the follow-through of ${following.what}`, kind: undefined }]);
  // The Inbox panel's follows have it too, under its request.
  assert.equal(S.inboxState.follows.find((f) => f.id === following.id).deadline_ms, longer.deadline_ms);

  // ---------- stopping one ----------
  // Stop asks first, saying its plan runs on; No sends nothing.
  let stopping = fire(control(following.id, "stop"), "click");
  await tick();
  assert.equal(words($("#confirm-h")), `Stop following ${following.what} through?`);
  assert.match(words($("#confirm-body")), /Its plan runs on\./);
  confirmWith(false);
  await stopping;
  assert.deepEqual(requests, []);
  // A refusal shows on its card, in the agent's words.
  answer = () => ({ status: 409, body: { error: "the follow 0a1b2c3d doesn't follow any more" } });
  stopping = fire(control(following.id, "stop"), "click");
  await tick();
  confirmWith(true);
  await stopping;
  requests.length = 0;
  assert.equal(words($(`#inbox-assigned-f-${following.id}-error`)), "the follow 0a1b2c3d doesn't follow any more");
  assert.equal(document.activeElement, control(following.id, "stop"));
  // Stopped: it says so meanwhile, then shows it stopped, with no buttons.
  release = deferred();
  stopping = fire(control(following.id, "stop"), "click");
  await tick();
  confirmWith(true);
  await tick();
  assert.deepEqual(requests.splice(0), [`POST /api/inbox/follows/${following.id}/stop`]);
  assert.equal(words(control(following.id, "stop")), "Stopping…");
  assert.equal(control(following.id, "stop").getAttribute("aria-disabled"), "true");
  const stopped = { ...longer, status: "stopped", ended_ms: NOW + 3 * HOUR, why: "you stopped it" };
  release({ body: { follow: stopped } });
  await stopping;
  assert.deepEqual(top(following.id), [`${following.what} until its pull request is merged`, "Cancelled", "Stopped"]);
  assert.deepEqual(buttons(following.id), []);
  assert.equal(words($(`#inbox-assigned-f-${following.id}-error`)), "");
  assert.equal(document.activeElement, control(following.id, "what"));
  assert.equal(S.inboxState.follows.find((f) => f.id === following.id).status, "stopped");
  assert.deepEqual(toasts, []);

  // ---------- members no peer or squad matches, and no handler made from it (#2564) ----------
  // Saved all the same, each member no peer or squad matches shows a warning under the
  // settings, and the toast says so.
  const warning = `devbox9, a member of ${APP}, matches no peer on your allowlist: plans for its work run there only once you allow a peer by that name, or fix the name`;
  const warned = { ...assigned(saved, [following, done]), handler: false, unknown_members: [{ repo: APP, member: "devbox9", warning }] };
  await fire($("#inbox-assigned-change"), "click");
  answer = () => ({ body: warned });
  await fire(form, "submit");
  assert.equal(requests.splice(0).length, 1);
  assert.equal(dialog.open, false);
  assert.deepEqual(toasts.splice(0), [{ text: "Saved the assigned-work settings, with a warning under Assigned work", kind: undefined }]);
  assert.deepEqual($("#inbox-assigned-warnings").children.map(words), [`Warning: ${warning}.`]);
  // No handler made from it: the card says nothing takes the work, and offers to add one.
  assert.equal($("#inbox-assigned-none").hidden, false);
  assert.equal(words($("#inbox-assigned-none-text")),
    "No handler is made from these settings yet, so nothing plans the work assigned to you: add the assigned-work handler to start.");
  assert.equal(words($("#inbox-assigned-add")), "Add the assigned-work handler…");
  // Review of #2564: files it checks with that can't be read are said, the settings and the
  // work it follows showing all the same; not knowing of a handler isn't said to be none.
  const render = vm.runInContext("renderInboxAssigned", sandbox);
  S.inboxState.assigned = {
    ...warned, handler: null, unknown_members: [],
    handler_error: "reading inbox/handlers.json: expected value", members_error: "reading squads.json: expected value",
  };
  render();
  assert.deepEqual($("#inbox-assigned-warnings").children.map(words), [
    "Your handlers couldn't be read, so whether one runs these settings isn't known: reading inbox/handlers.json: expected value.",
    "Your allowlist or squads couldn't be read, so the members weren't checked: reading squads.json: expected value.",
  ]);
  assert.equal($("#inbox-assigned-none").hidden, true);
  assert.equal($("#inbox-assigned-settings").children.length, 6, "its settings still show");
  S.inboxState.assigned = warned;
  render();

  // ---------- starting from the built-in ----------
  // Add a handler… with Start from assigned-work brings its kind and its follow-through, which
  // the handler is added with, and keeps the built-in's actions while none is ticked.
  const FOLLOW_THROUGH = { until: "pull-request-merged", every_mins: 30, for_hours: 168, max_runs: 10 };
  const builtin = { name: "assigned-work", kind: "work-item", about: "An issue or a work item assigned to you", follow: FOLLOW_THROUGH };
  const handlers = (list) => ({
    handlers: list, policies: ["off", "practice", "ask", "auto"], builtins: [builtin], auto_approvals_forbidden_by: null,
    actions: [
      { action: "comment", about: "comment on a work item or an issue", policy: "practice" },
      { action: "plan", about: "draft a plan and start it on your peers", policy: "practice" },
    ],
  });
  const offers = (call) => {
    if (call === "GET /api/standin") return { body: { offer: { knowledge: [], skills: [], mcp: [] } } };
    if (call === "GET /api/inbox/repos") return { body: { repos: [] } };
    return assert.fail(`no answer for ${call}`);
  };
  // Add the assigned-work handler… loads the handlers first when they aren't, then opens Add a
  // handler with it picked, its kind and follow-through in; Cancel goes back to it.
  answer = (call) => (call === "GET /api/inbox/actions" ? { body: handlers([]) } : offers(call));
  await fire($("#inbox-assigned-add"), "click");
  await tick();
  assert.equal(requests.splice(0)[0], "GET /api/inbox/actions");
  assert.equal($("#inbox-handler-dialog").open, true);
  assert.equal(words($("#inbox-handler-h")), "Add a handler");
  assert.equal($("#inbox-handler-builtin").value, "assigned-work");
  assert.equal(document.activeElement, $("#inbox-handler-builtin"));
  assert.equal($("#inbox-handler-kind").value, "work-item");
  assert.equal($("#inbox-handler-kind").hasAttribute("readonly"), true);
  assert.equal($("#inbox-handler-follow").checked, true);
  await fire($("#inbox-handler-cancel"), "click");
  assert.equal($("#inbox-handler-dialog").open, false);
  assert.equal(document.activeElement, $("#inbox-assigned-add"));
  assert.deepEqual(requests, []);
  answer = offers;
  await fire($("#inbox-handler-add"), "click");
  requests.length = 0;
  assert.equal($("#inbox-handler-dialog").open, true);
  assert.equal($("#inbox-handler-builtin-field").hidden, false);
  assert.equal($("#inbox-handler-follow").checked, false);
  await pick($("#inbox-handler-builtin"), "assigned-work");
  assert.equal($("#inbox-handler-kind").value, "work-item");
  assert.equal($("#inbox-handler-follow").checked, true);
  assert.equal($("#inbox-handler-follow-fields").hidden, false);
  assert.deepEqual(["until", "every", "for", "runs"].map((id) => $(`#inbox-handler-${id}`).value), ["pull-request-merged", "30", "168", "10"]);
  const made = { kind: "work-item", builtin: "assigned-work", about: "", on: true, actions: {}, auto: "away", follow: FOLLOW_THROUGH, about_shown: builtin.about };
  answer = () => ({ body: { handler: made, notice: null, handlers: handlers([made]) } });
  await fire($("#inbox-handler-form"), "submit");
  const [posted] = requests.splice(0);
  const sentHandler = JSON.parse(posted.slice("POST /api/inbox/actions ".length));
  assert.equal(posted.startsWith("POST /api/inbox/actions "), true, posted);
  assert.equal(sentHandler.builtin, "assigned-work");
  assert.deepEqual(sentHandler.follow, FOLLOW_THROUGH);
  assert.equal("actions" in sentHandler, false, "it keeps the built-in's actions");
  assert.equal($("#inbox-handler-dialog").open, false);
  // Made, the card no longer says none is.
  assert.equal($("#inbox-assigned-none").hidden, true);

  console.log("ok: Settings › Inbox › Inbox actions shows the assigned-work handler's settings and changes them whole, saying a wrong line or the agent's refusal under its field, warns of each member no peer or squad matches, lists each plan it follows through with Extend… and Stop, says when no handler is made from it and opens Add a handler with it picked, and a handler started from it keeps its follow-through");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
