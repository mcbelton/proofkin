// Cases for Settings › Merging › Ask code owners for approval (ui/approval-messages.js, #4783) and
// for the Work IQ card's Check a channel… (ui/app/60-workiq.js), run by tests/ui.rs. The card, the
// dialogs and the confirmation load from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs), the settings history's
// (ui/settings-history.js) and an API that records each request and answers as the agent would.
//
//   node tests/approval_messages.test.cjs <rows|dialog|confirms|history|live|test-message|channel-check|card|ask|ask-ends|ask-menu|mail|mail-card|reminder|people|reminder-card>
//
// rows:          each repository shows its state, where each value comes from and what limits it;
//   the card says it loads, that a read failed (keeping its rows, with Try again), that there is no
//   repository, and why nothing can be changed here; Turn off and each value's own Reset apply at
//   once, and a refusal shows in the row, as a lost answer does until the list is read again. Its
//   last messages say when, for which pull requests and how each ended, with a link to Teams, and
//   when one was last sent.
// dialog:        the channel is chosen from the owner's teams or typed, a list that fails is said
//   with Try again, a late list or preview is dropped, the preview is plain text and follows what
//   is typed, and Save sends only what changed, keeping what was typed when it is refused.
// confirms:      what makes messages reach more (turning on, another channel, mentioning the whole
//   one) asks first, in the agent's words and with its warning that people outside the organization
//   can read the channel, opens on Cancel, and is saved only with exactly what was agreed to;
//   turning either off doesn't ask.
// history:       a row shows its own repository's last change with History…, whose Restore asks as
//   Save does, may take as long as Save, and then reads the row again, also once its answer is lost.
// live:          a change made elsewhere is read again, with its history, only while Settings uses
//   them, and keeps the focus.
// test-message:  Send a test to me sends what is typed, saves nothing, and says what came of it.
// channel-check: Check a channel… shows what it will post and posts it only once Post is pressed.
// card:          a pull request step's card says in one line what became of its message, as text,
//   and nothing while messages are off; it is read again as the step reports something else or a
//   message is sent; and Not this one asks first, says that it runs, and shows a refusal.
// ask:           Ask for approval… shows what isn't ready, whom it asks and the exact message, as
//   text, and sends nothing by that; a refusal keeps the links, and an answer for earlier links is
//   dropped.
// ask-ends:      only Send sends, once; a message that changed shows again and isn't sent; and sent,
//   can't send, may have been sent, no answer and a refusal each say so.
// ask-menu:      the card of a pull request step that isn't done has it in its More… menu, with its
//   link filled in, and the focus goes back there.
// mail:          mail has its own value and Reset in a row, is enough without a channel, and asks
//   first; Ask for approval… shows who gets it, who doesn't and why, its subject and its text.
// mail-card:     a card says what became of the mail beside the message, each in its own line, with
//   one Not this one while either waits.
// reminder:      a row says when it reminds and in which working hours, each with its own Reset; in
//   the dialog it is off at first, each wrong field says what it needs, a time zone the agent
//   doesn't know is refused at its field, and turned off its fields don't count.
// people:        the dialog counts how far CODEOWNERS is confirmed; Confirm people… lists them, asks
//   in the agent's words before it saves who someone is, and asks before it removes one.
// reminder-card: under a sent message a card says when its reminder is due or what became of it, with
//   one Don't remind, which asks first and stops nothing that was sent meanwhile.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, installPopovers, mount, mountSettings, newEvent } = require("./fake-page.cjs");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const PARTS = ["rows", "dialog", "confirms", "history", "live", "test-message", "channel-check", "card", "ask", "ask-ends", "ask-menu", "mail", "mail-card", "reminder", "people", "reminder-card"];
const [part] = process.argv.slice(2);
assert.ok(PARTS.includes(part), `usage: approval_messages.test.cjs <${PARTS.join("|")}>`);

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// The browser puts a form's fields back on reset.
Element.prototype.reset = function reset() {
  for (const n of this.querySelectorAll("input")) {
    n.value = n.getAttribute("value") ?? "";
    n.checked = n.hasAttribute("checked");
  }
};

const DIALOGS = ["approval-messages-dialog", "approval-people-dialog", "approval-ask-dialog", "workiq-channel-dialog", "settings-history-dialog", "confirm-dialog"];
mountSettings(index);
for (const id of DIALOGS) mount(index, "dialog", `id="${id}"`);

// ---------- the API ----------
const requests = [];
const answers = new Map();
// The dialog counts the repository's code owners each time it opens.
for (const repo of ["github.com/acme/web", "corp.ghe.com/acme/web"]) {
  answers.set(`GET /api/approval-messages/people?repo=${encodeURIComponent(repo)}`, {
    people: [], can_change: true, why_not: null,
    owners: { repo, people: 0, confirmed: 0, without_address: [], unconfirmed: [], teams: [], unread: null, text: "" },
  });
}
async function api(p, options = {}) {
  const at = `${options.method ?? "GET"} ${p}`;
  const body = options.body ? JSON.parse(options.body) : null;
  requests.push({ at, body });
  assert.ok(answers.has(at), `the agent has no answer for ${at} here`);
  const value = answers.get(at);
  return JSON.parse(JSON.stringify(typeof value === "function" ? await value(body) : value));
}
const refuse = (error, more = {}) => () => {
  throw Object.assign(new Error(error), { status: 400, body: { error }, ...more });
};
/// An answer the case gives when it likes: `answer` is the API's, `give(value)` ends the wait.
function later() {
  let give;
  const wait = new Promise((resolve) => { give = resolve; });
  return { answer: () => wait, give };
}

const toasts = [];
// The preview waits for a pause in typing: a case ends the wait itself.
const timers = new Set();
const sandbox = Object.assign(loadApp({
  document, Node, HTMLElement: Element, console, CSS: { escape: (s) => String(s) }, authLost: false,
  crypto: require("node:crypto").webcrypto,
  setTimeout: (fn) => {
    const timer = { fn };
    timers.add(timer);
    return timer;
  },
  clearTimeout: (timer) => timers.delete(timer),
  Event: function Event(type) {
    return newEvent(type);
  },
}), { api, toast: (text, kind) => toasts.push({ text, kind }), syncChatWorkiq() {} });
const run = (source, name) => vm.runInContext(source, sandbox, { filename: name });
run(slice("let workiq = null;", "function workiqPeopleAvailable("), "app.js");
run(slice('onDialogReady("#workiq-channel-dialog"', 'onDialogReady("#peer-limits-dialog"'), "app.js");
run(slice('$("#workiq-channel-dialog").addEventListener', "\n"), "app.js");
run(slice('onDialogReady("#confirm-dialog"', "\n  });") + "\n  });", "app.js");
run(fs.readFileSync(path.join(ui, "settings-history.js"), "utf8"), "settings-history.js");
run(fs.readFileSync(path.join(ui, "approval-messages.js"), "utf8"), "approval-messages.js");
sandbox.initSettingsHistory();
for (const id of DIALOGS) sandbox.guardDialog($(`#${id}`));

// ---------- helpers ----------
const tick = async () => {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
const clean = (text) => text.replace(/\s+/g, " ").trim();
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const sent = (at) => requests.filter((r) => (at ? r.at === at : !r.at.startsWith("GET") && !r.at.endsWith("/preview")));
const row = (repo) => $("#approval-messages").querySelectorAll("li[data-repo]").find((n) => n.dataset.repo === repo);
const button = (repo, action) => row(repo).querySelector(`button[data-action="${action}"]`);
const problem = (id) => document.getElementById(`${id}-problem`)?.textContent ?? "";
/// Ends the pause in typing, and waits for the preview.
async function pause() {
  for (const { fn } of [...timers]) fn();
  timers.clear();
  await tick();
}
async function type(id, value) {
  $(`#${id}`).value = value;
  await fire($(`#${id}`), "input");
}
async function choose(id, value) {
  $(`#${id}`).value = value;
  await fire($(`#${id}`), "change");
  await tick();
}
async function check(id, on) {
  $(`#${id}`).checked = on;
  await fire($(`#${id}`), "input");
  await fire($(`#${id}`), "change");
  await tick();
}
/// Picks Choose from my teams or Type it, as a radio's group does.
async function way(name) {
  for (const other of ["pick", "type"]) $(`#approval-messages-way-${other}`).checked = other === name;
  await fire($(`#approval-messages-way-${name}`), "change");
  await tick();
}
/// Presses Save, without waiting for a confirmation it may ask.
async function save() {
  fire($("#approval-messages-form"), "submit");
  await tick();
}
/// Answers the confirmation that shows, and returns what it said.
async function confirmed(yes) {
  const dialog = $("#confirm-dialog");
  assert.ok(dialog.open, "a confirmation shows");
  const said = {
    title: words($("#confirm-h")), body: words($("#confirm-body")), ok: words($("#confirm-ok")),
    focus: document.activeElement?.id,
  };
  dialog.returnValue = yes ? "ok" : "";
  dialog.close();
  await tick();
  return said;
}

const WEB = "github.com/acme/web";
const API = "corp.ghe.com/acme/web";
const origin = (value, fallback, set) => ({
  value, source: set ? "set" : "default", level: "repository", fallback, modified: set,
});
/// A repository as the agent lists it, with `change` applied.
function repository(repo, { on = null, channel = null, mention_channel: mention = null, mail = null, remind = null, working_hours: hours = null, ...more } = {}) {
  const [days, times, zone] = (hours ?? "mon,tue,wed,thu,fri 09:00-17:00").split(" ");
  const shown = channel && [channel.team, channel.channel ?? channel.channel_id].filter(Boolean).join("/");
  return {
    repo, on: on ?? false, channel, channel_shown: shown, mention_channel: mention ?? false, mail: mail ?? false,
    remind: remind ?? "off", working_hours: hours ?? "mon-fri 09:00-17:00", working_hours_shown: hours ?? "mon-fri 09:00-17:00",
    working_hours_parts: { days: days.split(","), from: times.split("-")[0], to: times.split("-")[1], zone: zone ?? null },
    origins: {
      on: origin(on ?? false, false, on !== null), channel: origin(shown, null, channel !== null),
      mention_channel: origin(mention ?? false, false, mention !== null),
      mail: origin(mail ?? false, false, mail !== null),
      remind: origin(remind ?? "off", "off", remind !== null),
      working_hours: origin(hours ?? "mon-fri 09:00-17:00", "mon-fri 09:00-17:00", hours !== null),
    },
    agents: ["boss"], offline: [], sends: on === true, limits: [],
    shown: on ? `On, in ${shown}: 90 of the 100 Work IQ calls a day are left today` : "Off: nothing is sent",
    ...more,
  };
}
const RELEASES = { team: "Payments", team_id: "t1", channel: "Releases", channel_id: "19:rel@thread.tacv2" };
const list = (repos, more = {}) => ({ repos, can_change: true, why_not: null, ...more });
const show = async (...repos) => {
  answers.set("GET /api/approval-messages", list(repos));
  await sandbox.loadApprovalMessages();
};
const preview = (text = "Please approve these pull requests") => {
  answers.set("POST /api/approval-messages/preview", (body) => ({
    html: `<b>${text}</b>`, text: body.mention_channel ? `@Releases ${text}` : text,
    to: body.channel ? `${body.channel.team}/${body.channel.channel ?? body.channel.channel_id}` : null,
    note: "This is an example, and nothing was sent.",
  }));
};
const put = (change = {}) => answers.set("PUT /api/approval-messages", (body) => {
  const { repo, agreed, ...values } = body;
  return { ...repository(repo, values), warnings: [], unknown: null, ...change };
});
/// Answers `at` 409 with what the owner agrees to, `agree()`, until it comes back as `agreed`,
/// as the agent does when messages would reach more: then as `answers` had it.
function asksFirst(at, agree) {
  const agreedTo = answers.get(at);
  answers.set(at, (body) => {
    if (JSON.stringify(body.agreed) === JSON.stringify(agree())) return agreedTo(body);
    const error = "nothing was changed, as messages would reach more than now";
    throw Object.assign(new Error(error), { status: 409, body: { error, agree: agree() } });
  });
}
async function open(repo) {
  await fire(button(repo, "edit"), "click");
  await tick();
  assert.ok($("#approval-messages-dialog").open);
}

// ---------- rows ----------
async function rowsCases() {
  const card = $("#approval-messages");
  assert.equal(words(card), "Loading…");
  // A first read that fails says so, and Try again reads again.
  answers.set("GET /api/approval-messages", refuse("the settings file isn't JSON"));
  await sandbox.loadApprovalMessages();
  assert.equal(words(card.querySelector('[role="alert"]')), "Couldn't read these settings: the settings file isn't JSON");
  assert.doesNotMatch(words(card), /Loading|No repository/);
  answers.set("GET /api/approval-messages", list([]));
  await fire(card.querySelector('button[data-action="again"]'), "click");
  assert.equal(words(card), "No repository yet: connect or link one under GitHub, on this page.");

  const markup = "<img src=x onerror=alert(1)>";
  await show(
    repository(WEB),
    repository(API, { on: true, channel: { ...RELEASES, team: markup }, mention_channel: true }),
    repository("github.com/acme/limited", {
      on: true, channel: RELEASES, sends: false, limits: ["the tenant's policy refuses it", "the daily budget is used up"],
      shown: "On, but nothing is sent: the tenant's policy refuses it",
    }),
    repository("github.com/acme/away", { offline: ["devbox"], limits: ["no connected peer has a folder of it now; these are offline and may have one: devbox"] }),
  );
  // Off by default: its state and origin, Set up…, and nothing to turn off or reset.
  assert.equal(words(row(WEB).querySelector(".approval-state")), "Off: nothing is sent");
  assert.deepEqual(row(WEB).querySelectorAll(".setting-origins li").map(words), ["Messages: off Default: off"]);
  assert.deepEqual(row(WEB).querySelectorAll("button").map(words), ["Set up…"]);
  // On: every value with where it comes from and its own Reset. A name from Teams is text, never
  // markup.
  assert.deepEqual(row(API).querySelectorAll(".setting-origins li").map(words), [
    "Messages: on Modified Set for this repository · default: off Reset",
    `Channel: ${markup}/Releases Modified Set for this repository · default: none Reset`,
    "Mention the whole channel: on Modified Set for this repository · default: off Reset",
  ]);
  assert.equal(row(API).querySelector("img"), null);
  assert.deepEqual(row(API).querySelectorAll("button").map((b) => b.getAttribute("aria-label")), [
    `Reset Messages of ${API}`, `Reset Channel of ${API}`, `Reset Mention the whole channel of ${API}`,
    `Edit… messages of ${API}`, `Turn off messages of ${API}`,
  ]);
  // On, with nothing sent: the first limit in its state, the others under it, each once.
  const limited = row("github.com/acme/limited");
  assert.match(limited.querySelector(".approval-state").className, /warn-text/);
  assert.match(words(limited), /Also limited by: the daily budget is used up/);
  assert.equal(words(limited).split("the tenant's policy refuses it").length, 2);
  assert.match(words(row("github.com/acme/away")), /Limited by: no connected peer .* devbox/);

  // The last messages, as the agent words them. Only https addresses are links.
  assert.equal(row(API).querySelector(".approval-last"), null);
  const teams = "https://teams.microsoft.com/l/message/1";
  await show(repository(API, { on: true, channel: RELEASES, messages: [
    { state: "cant-send", at_ms: 1750020000000, text: `Can't send: ${markup}.`, pulls: [{ number: 8, url: "javascript:alert(1)" }] },
    { state: "sent", at_ms: 1750000000000, text: "Sent: asked Ana Silva for approval in Payments/Releases.", link: teams,
      pulls: [{ number: 6, url: "https://github.com/acme/api/pull/6" }, { number: 7, url: "https://github.com/acme/api/pull/7" }] },
  ] }));
  const last = row(API).querySelectorAll(".approval-last li");
  assert.equal(last.length, 2);
  assert.equal(words(row(API).querySelector(".approval-last p")), `Last messages · last sent ${sandbox.stamp(1750000000000)}`);
  assert.match(words(last[0]), /#8 Can't send: <img src=x onerror=alert\(1\)>\./);
  assert.deepEqual([last[0].querySelectorAll("a").length, last[0].querySelectorAll("img").length], [0, 0]);
  assert.match(words(last[1]), /#6.*#7.*Sent: asked Ana Silva for approval in Payments\/Releases\. Open in Teams/);
  assert.deepEqual(last[1].querySelectorAll("a").map((a) => a.getAttribute("href")), [
    "https://github.com/acme/api/pull/6", "https://github.com/acme/api/pull/7", teams,
  ]);

  // While the last messages can't be read, that is said above the rows, which still show.
  const unread = "Nothing is sent now, and no last messages show: line 1 can't be read";
  answers.set("GET /api/approval-messages", list([repository(API, { messages: [] })], { messages_unread: unread }));
  await sandbox.loadApprovalMessages();
  assert.equal(words($("#approval-messages-unread")), unread);
  assert.ok(button(API, "edit"));

  await show(repository(API, { on: true, channel: RELEASES }));
  assert.doesNotMatch(words(card), /can't be read/);
  // A later read that fails keeps the rows.
  answers.set("GET /api/approval-messages", refuse("the agent is busy"));
  await sandbox.loadApprovalMessages();
  assert.match(words(card), /Couldn't read these settings: the agent is busy/);
  assert.ok(row(API));

  // Turn off applies at once, says so meanwhile, and keeps the focus in the row.
  await show(repository(API, { on: true, channel: RELEASES }));
  const turning = later();
  answers.set("PUT /api/approval-messages", turning.answer);
  button(API, "off").focus();
  fire(button(API, "off"), "click");
  await tick();
  assert.equal(words(button(API, "off")), "Turning off…");
  assert.equal(button(API, "edit").getAttribute("aria-disabled"), "true");
  assert.ok(!$("#confirm-dialog").open);
  await fire(button(API, "off"), "click");
  assert.deepEqual(sent().map((r) => r.body), [{ repo: API, on: false }]);
  turning.give({ ...repository(API, { on: false, channel: RELEASES }), warnings: [], unknown: null });
  await tick();
  assert.equal(button(API, "off"), null);
  assert.equal(document.activeElement, button(API, "edit"));

  // Each value's Reset takes away that one alone. A refusal shows in its row, which stays as it was.
  requests.length = 0;
  await show(repository(API, { on: true, channel: RELEASES, mention_channel: true }));
  const needed = "messages to code owners need a Teams channel or mail while they are on: choose a channel, turn mail on, or turn them off";
  answers.set("PUT /api/approval-messages", refuse(needed));
  await fire(button(API, "reset-channel"), "click");
  assert.equal(words(row(API).querySelector('[role="alert"]')), needed);
  assert.match(words(row(API)), /Channel: Payments\/Releases/);
  const resetting = later();
  answers.set("PUT /api/approval-messages", resetting.answer);
  button(API, "reset-mention_channel").focus();
  fire(button(API, "reset-mention_channel"), "click");
  await tick();
  assert.equal(words(button(API, "reset-mention_channel")), "Resetting…");
  assert.equal(button(API, "reset-on").getAttribute("aria-disabled"), "true");
  resetting.give({ ...repository(API, { on: true, channel: RELEASES }), warnings: [], unknown: null });
  await tick();
  assert.equal(button(API, "reset-mention_channel"), null);
  assert.equal(row(API).querySelector('[role="alert"]'), null);
  assert.equal(document.activeElement, button(API, "edit"), "its line goes with its value");
  answers.set("PUT /api/approval-messages", () => ({ ...repository(API, { channel: RELEASES }), warnings: [], unknown: null }));
  button(API, "reset-on").focus();
  await fire(button(API, "reset-on"), "click");
  assert.equal(document.activeElement, row(API).querySelector('[data-origin-key="on"]'));
  assert.equal(words(document.activeElement), "Messages: off Default: off");
  assert.ok(!$("#confirm-dialog").open);
  assert.deepEqual(sent().map((r) => r.body), [
    { repo: API, channel: null }, { repo: API, mention_channel: null }, { repo: API, on: null },
  ]);

  // A change whose answer was lost says so until the list, read again at once, shows whether it
  // was saved. A refusal outlasts a read.
  const alert = () => row(API).querySelector('[role="alert"]');
  for (const lost of [{ unanswered: true }, { late: true }]) {
    await show(repository(API, { on: true, channel: RELEASES }));
    const again = later();
    answers.set("PUT /api/approval-messages", refuse("No answer came", lost));
    answers.set("GET /api/approval-messages", again.answer);
    await fire(button(API, "off"), "click");
    await tick();
    assert.equal(words(alert()), "No answer came");
    again.give(list([repository(API, { on: false, channel: RELEASES })]));
    await tick();
    assert.match(words(row(API)), /Off: nothing is sent/);
    assert.equal(alert(), null);
  }
  await show(repository(API, { on: true, channel: RELEASES }));
  answers.set("PUT /api/approval-messages", refuse(needed));
  await fire(button(API, "reset-channel"), "click");
  await sandbox.loadApprovalMessages();
  assert.equal(words(alert()), needed);

  // Where nothing can be changed, the card says why once, and has no buttons.
  answers.set("GET /api/approval-messages", list([repository(WEB), repository(API)], { can_change: false, why_not: "Only on the owner's machine" }));
  await sandbox.loadApprovalMessages();
  assert.equal(words(card).split("Only on the owner's machine").length, 2);
  assert.equal(card.querySelectorAll("button").length, 0);

  // A read that a later one overtook changes nothing.
  const slow = later();
  answers.set("GET /api/approval-messages", slow.answer);
  const first = sandbox.loadApprovalMessages();
  await show(repository(WEB));
  slow.give(list([]));
  await first;
  assert.ok(row(WEB));
}

// ---------- dialog ----------
async function dialogCases() {
  const TEAMS = "GET /api/approval-messages/teams";
  await show(repository(WEB), repository(API, { on: true, channel: RELEASES }));
  preview("<script>alert(1)</script> Please approve");
  put();
  // The teams can't be read: said, with Try again, and the channel can still be typed.
  answers.set(TEAMS, refuse("Work IQ isn't signed in"));
  await open(WEB);
  assert.equal(document.activeElement, $("#approval-messages-on"));
  assert.ok($("#approval-messages-on").checked && $("#approval-messages-way-pick").checked);
  const said = $("#approval-messages-teams-said");
  assert.match(words(said), /Couldn't list your teams: Work IQ isn't signed in/);
  // Without a team to choose, Save and Send a test say what is missing where it shows: at the
  // choice to pick one, while the Team field is hidden. Also while the teams load.
  const noTeam = async () => {
    for (const press of [save, () => fire($("#approval-messages-test"), "click").then(tick)]) {
      $("#approval-messages-on").focus();
      await press();
      assert.ok($("#approval-messages-team-field").hidden);
      assert.equal(problem("approval-messages-way-pick"), "Choose from my teams: no team is listed to choose from: type the channel instead");
      assert.equal(problem("approval-messages-team"), "");
      assert.equal(document.activeElement, $("#approval-messages-way-pick"));
    }
    assert.deepEqual(sent(), []);
  };
  await noTeam();
  const loading = later();
  answers.set(TEAMS, loading.answer);
  fire(said.querySelector("button"), "click");
  await tick();
  assert.match(words(said), /Loading your teams…/);
  await noTeam();
  loading.give({ teams: [{ id: "t1", name: "Payments" }, { id: "t2", name: "<b>Web</b>" }], more: true });
  await tick();
  assert.equal(problem("approval-messages-way-pick"), "");
  assert.match(words(said), /Only the first 2 teams are listed/);
  assert.deepEqual($("#approval-messages-team").querySelectorAll("option").map((o) => o.textContent),
    ["Choose a team…", "Payments", "<b>Web</b>"]);
  // The preview shows before a channel is chosen, as plain text.
  assert.equal($("#approval-messages-preview").textContent, "<script>alert(1)</script> Please approve");
  assert.equal($("#approval-messages-preview").children.length, 0);
  assert.match(words($("#approval-messages-preview-note")), /^No channel is chosen yet\. This is an example/);

  // Save with no channel names what is missing, and sends nothing.
  await save();
  assert.match(problem("approval-messages-team"), /^Team: choose one, turn mail on, or turn the messages off here$/);
  assert.equal(document.activeElement, $("#approval-messages-team"));
  assert.deepEqual(sent(), []);

  // The channels of a team chosen before are dropped when they come late.
  const slow = later();
  answers.set("GET /api/approval-messages/teams/t2/channels", slow.answer);
  answers.set("GET /api/approval-messages/teams/t1/channels", { channels: [{ id: RELEASES.channel_id, name: "Releases" }], more: false });
  await choose("approval-messages-team", "t2");
  assert.match(words(said), /Loading the channels of <b>Web<\/b>…/);
  // Saved meanwhile, the team, which shows, says what is missing.
  await save();
  assert.match(problem("approval-messages-team"), /^Team: its channels aren't listed yet/);
  assert.equal(document.activeElement, $("#approval-messages-team"));
  assert.deepEqual(sent(), []);
  await choose("approval-messages-team", "t1");
  slow.give({ channels: [{ id: "19:other", name: "Other" }], more: false });
  await tick();
  assert.deepEqual($("#approval-messages-channel").querySelectorAll("option").map((o) => o.textContent), ["Choose a channel…", "Releases"]);
  await choose("approval-messages-channel", RELEASES.channel_id);
  await pause();
  assert.match(words($("#approval-messages-preview-note")), /^In Payments\/Releases\./);

  // A preview that a later one overtook is dropped.
  const old = later();
  answers.set("POST /api/approval-messages/preview", old.answer);
  $("#approval-messages-mention").checked = true;
  await fire($("#approval-messages-mention"), "input");
  await pause();
  preview("Newest");
  $("#approval-messages-mention").checked = false;
  await fire($("#approval-messages-mention"), "input");
  await pause();
  old.give({ text: "Old", html: "", to: null, note: "" });
  await tick();
  assert.equal($("#approval-messages-preview").textContent, "Newest");

  // Only a changed form asks before it is closed.
  await fire($("#approval-messages-cancel"), "click");
  assert.equal((await confirmed(true)).title, "Discard your changes?");
  assert.ok(!$("#approval-messages-dialog").open);
  assert.equal(document.activeElement, button(WEB, "edit"));

  // A saved channel shows typed. Nothing changed: Save closes, and sends nothing.
  await open(API);
  assert.ok($("#approval-messages-way-type").checked && $("#approval-messages-pick-fields").hidden);
  assert.equal($("#approval-messages-type-team").value, "Payments");
  await save();
  assert.ok(!$("#approval-messages-dialog").open);
  assert.deepEqual(sent(), []);

  // A name without its team is refused at the field.
  await open(API);
  await type("approval-messages-type-team", "");
  await type("approval-messages-type-channel", "General");
  await save();
  assert.equal(problem("approval-messages-type-team"), "Team: give the team the channel is in");
  assert.deepEqual(sent(), []);
  // An ID needs no team. The agent's refusal shows in its words, at the channel, keeping it.
  await type("approval-messages-type-channel", "19:x@thread.tacv2");
  assert.equal(problem("approval-messages-type-team"), "");
  answers.set("PUT /api/approval-messages", refuse("no channel has this ID", { body: { error: "no channel has this ID", field: "channel" } }));
  await save();
  assert.deepEqual(sent().at(-1).body, { repo: API, channel: { channel_id: "19:x@thread.tacv2" } });
  assert.match(words($("#approval-messages-error")), /no channel has this ID/);
  assert.equal($("#approval-messages-type-channel").getAttribute("aria-invalid"), "true");
  assert.equal($("#approval-messages-type-channel").value, "19:x@thread.tacv2");
  assert.equal(document.activeElement, $("#approval-messages-type-channel"));
  // Corrected, it saves only the channel, says Saving… meanwhile, and closes.
  await type("approval-messages-type-team", "Payments");
  await type("approval-messages-type-channel", "General");
  assert.equal(words($("#approval-messages-error")), "");
  const saving = later();
  answers.set("PUT /api/approval-messages", saving.answer);
  await save();
  assert.equal(words($("#approval-messages-save")), "Saving…");
  await save();
  assert.equal(sent().length, 2);
  assert.deepEqual(sent().at(-1).body, { repo: API, channel: { team: "Payments", channel: "General" } });
  saving.give({ ...repository(API, { on: true, channel: { ...RELEASES, channel: "General" } }), warnings: [], unknown: null });
  await tick();
  assert.ok(!$("#approval-messages-dialog").open);
  assert.match(words(row(API)), /Channel: Payments\/General/);
  assert.equal(document.activeElement, button(API, "edit"));
}

// ---------- confirms ----------
async function confirmsCases() {
  const PUT = "PUT /api/approval-messages";
  const effect = (repo, channel) => `Pull requests in ${repo} will post in ${channel} as Ada (ada@acme.example), without asking you about each.`;
  const outside = "Payments/Releases: people outside your organization can read it.";
  const last = () => sent().at(-1).body;
  await show(repository(WEB), repository(API, { on: true, channel: RELEASES }));
  preview();
  answers.set("GET /api/approval-messages/teams", { teams: [], more: false });
  put({ warnings: [outside], unknown: "whether the tenant's policy allows it" });
  let agree = [effect(WEB, "Payments/Releases"), `Warning: ${outside}`];
  asksFirst(PUT, () => agree);

  // The agent checked the channel and saved nothing: its words, with who else can read the
  // channel, are asked before anything is, on Cancel, which keeps what was typed.
  await open(WEB);
  assert.match(words($("#approval-messages-teams-said")), /member of no team/);
  await way("type");
  await type("approval-messages-type-team", "Payments");
  await type("approval-messages-type-channel", "Releases");
  const change = { repo: WEB, on: true, channel: { team: "Payments", channel: "Releases" } };
  await save();
  const on = await confirmed(false);
  assert.equal(on.title, `Turn on messages to the code owners of ${WEB}?`);
  assert.equal(on.ok, "Turn on messages");
  assert.equal(on.focus, "confirm-cancel");
  assert.equal(on.body, agree.join(" "));
  assert.deepEqual(sent().map((r) => r.body), [change], "it isn't sent again");
  assert.ok($("#approval-messages-dialog").open);
  assert.equal($("#approval-messages-type-channel").value, "Releases");
  assert.equal(words($("#approval-messages-error")), "");
  assert.equal(words($("#approval-messages-save")), "Save changes");

  // Agreed to, it is sent again with exactly that. What changed since is asked anew.
  await save();
  const first = agree;
  agree = [effect(WEB, "Payments/Releases"), `Warning: ${outside}`, "Guests joined."];
  assert.equal((await confirmed(true)).body, first.join(" "));
  assert.deepEqual(last(), { ...change, agreed: first });
  assert.equal((await confirmed(true)).body, ["This changed since you looked.", ...agree].join(" "));
  assert.deepEqual(last(), { ...change, agreed: agree });
  // Its row keeps the warning, until messages are off.
  assert.ok(!$("#approval-messages-dialog").open);
  assert.match(words(row(WEB)), /Warning: Payments\/Releases: people outside your organization can read it\./);
  assert.match(words(row(WEB)), /Not known yet: whether the tenant's policy allows it/);
  assert.match(toasts.at(-1).text, /with a warning in its row/);

  // While messages are on, another channel asks too, and so does mentioning the whole one.
  for (const [edit, title, ok, body] of [
    [() => type("approval-messages-type-channel", "General"), `Change the channel for messages of ${API}?`, "Change the channel",
      { channel: { team: "Payments", channel: "General" } }],
    [() => check("approval-messages-mention", true), `Mention the whole channel for ${API}?`, "Mention the whole channel",
      { mention_channel: true }],
  ]) {
    await show(repository(API, { on: true, channel: RELEASES }));
    put();
    asksFirst(PUT, () => agree);
    await open(API);
    await edit();
    await save();
    const asked = await confirmed(true);
    assert.equal(asked.title, title);
    assert.equal(asked.ok, ok);
    assert.equal(asked.focus, "confirm-cancel");
    assert.deepEqual(last(), { repo: API, ...body, agreed: agree });
    assert.ok(!$("#approval-messages-dialog").open);
  }

  // Closed while the agent checked the channel, it asks nothing, and nothing is sent again.
  await show(repository(API, { on: true, channel: RELEASES }));
  const checking = later();
  answers.set(PUT, checking.answer);
  await open(API);
  await check("approval-messages-mention", true);
  await save();
  requests.length = 0;
  $("#approval-messages-dialog").close();
  checking.give(Promise.reject(Object.assign(new Error("asked"), { status: 409, body: { agree } })));
  await tick();
  assert.ok(!$("#confirm-dialog").open);
  assert.deepEqual(sent(), []);

  // What the agent doesn't ask about, as turning either off, applies at once.
  await show(repository(API, { on: true, channel: RELEASES, mention_channel: true }));
  put();
  await open(API);
  await check("approval-messages-mention", false);
  await check("approval-messages-on", false);
  await save();
  assert.ok(!$("#confirm-dialog").open);
  assert.deepEqual(sent().map((r) => r.body), [{ repo: API, on: false, mention_channel: false }]);
  assert.ok(!$("#approval-messages-dialog").open);
}

// ---------- history ----------
async function historyCases() {
  const RESTORE = "POST /api/settings/history/restore";
  const APP = `${WEB}.app`;
  sandbox.stamp = () => "10:30";
  const setting = (repo, field, label, ...changes) => ({
    setting: `approval_messages.${repo}.${field}`, label: `Messages to code owners of ${repo}: ${label}`, changes,
  });
  const change = (id, before, after, more = {}) => ({
    id, at_ms: Date.now() - 1000 + id, by_shown: "you", via_shown: "CLI", before, after,
    restores: null, restorable: true, why_not: null, ...more,
  });
  answers.set("GET /api/settings/history", { keep: 20, settings: [
    setting(WEB, "channel", "channel", change(1, null, RELEASES)),
    setting(WEB, "on", "on or off", change(2, true, false)),
    setting(APP, "on", "on or off", change(3, null, true)),
  ] });
  await show(repository(WEB, { on: false, channel: RELEASES }), repository(APP, { on: true, channel: RELEASES }));
  await sandbox.loadSettingsHistory();

  // The last change of the repository, with History…, which keeps the focus as the row is drawn
  // again. acme/web.app's changes aren't acme/web's.
  const opener = () => row(WEB).querySelector("[data-history-open]");
  assert.equal(words(row(WEB).querySelector(".settings-history-line")), "On or off changed by you at 10:30 · CLI History…");
  assert.equal(opener().getAttribute("aria-label"), `History… of the messages to the code owners of ${WEB}`);
  opener().focus();
  await sandbox.loadApprovalMessages();
  assert.equal(document.activeElement, opener());
  await fire(opener(), "click");
  await tick();
  const items = () => $("#settings-history-list").children;
  assert.deepEqual(items().map((li) => words(li.querySelector(".settings-history-who"))),
    ["On or off changed by you at 10:30 · CLI", "Channel changed by you at 10:30 · CLI"]);

  // A restore that turns messages on asks in the agent's words, as Save does.
  const agree = [`Pull requests in ${WEB} will post in Payments/Releases as Ada.`, "Warning: people outside can read it."];
  const restored = setting(WEB, "on", "on or off", change(4, false, true, { restores: 2 }));
  answers.set(RESTORE, () => ({ keep: 20, settings: [restored] }));
  asksFirst(RESTORE, () => agree);
  const restore = () => fire(items()[0].querySelector("[data-history-restore]"), "click");
  restore();
  await tick();
  const no = await confirmed(false);
  assert.equal(no.title, `Restore the previous value of Messages to code owners of ${WEB}: on or off?`);
  assert.equal(no.body, agree.join(" "));
  assert.equal(no.focus, "confirm-cancel");
  const asked = { setting: `approval_messages.${WEB}.on`, change: 2 };
  assert.deepEqual(sent(RESTORE).map((r) => r.body), [asked]);
  assert.match(words(row(WEB)), /Off: nothing is sent/);
  // Agreed to, it is sent with that, and the row is read again.
  answers.set("GET /api/approval-messages", list([repository(WEB, { on: true, channel: RELEASES })]));
  restore();
  await tick();
  await confirmed(true);
  assert.deepEqual(sent(RESTORE).at(-1).body, { ...asked, agreed: agree });
  assert.match(words(row(WEB)), /On, in Payments\/Releases/);
  assert.equal(words(row(WEB).querySelector(".settings-history-when")), "On or off restored by you at 10:30 · CLI");

  // The agent checks the channel first, which can take longer than 15 s. A restore whose answer
  // was lost may have been saved, so the row is read again.
  assert.equal(sandbox.requestLimit("/api/settings/history/restore"), 10 * 60 * 1000);
  answers.set(RESTORE, refuse("No answer came", { unanswered: true }));
  answers.set("GET /api/approval-messages", list([repository(WEB, { on: false, channel: RELEASES })]));
  restore();
  await tick();
  assert.equal(words($("#settings-history-error")), "No answer came");
  assert.match(words(row(WEB)), /Off: nothing is sent/);
  await fire($("#settings-history-close"), "click");
  assert.equal(document.activeElement, opener());
}

// ---------- live ----------
async function liveCases() {
  const CARD = "GET /api/approval-messages";
  const HISTORY = "GET /api/settings/history";
  // The part of ui/settings.js that says which reads the page made, and which it uses now.
  const settingsPage = { reads: new Map(), used: true };
  Object.assign(sandbox, {
    settingsPage,
    settingsDefer: () => !settingsPage.used,
    settingsRead: (key) => {
      const read = { "approval-messages": "loadApprovalMessages", history: "loadSettingsHistory" }[key];
      settingsPage.reads.set(key, true);
      return sandbox[read]();
    },
  });
  answers.set(HISTORY, { keep: 20, settings: [] });
  await show(repository(WEB, { on: true, channel: RELEASES }));
  for (const key of ["approval-messages", "history"]) settingsPage.reads.set(key, true);
  button(WEB, "edit").focus();
  requests.length = 0;

  answers.set(CARD, list([repository(WEB, { channel: RELEASES })]));
  sandbox.applyEvent({ type: "approval-messages" });
  await tick();
  assert.match(words(row(WEB)), /Off: nothing is sent/);
  assert.equal(document.activeElement, button(WEB, "edit"));
  assert.deepEqual([sent(CARD).length, sent(HISTORY).length], [1, 1]);

  // While Settings doesn't use them, nothing is read.
  settingsPage.used = false;
  requests.length = 0;
  sandbox.applyEvent({ type: "approval-messages" });
  await tick();
  assert.deepEqual(requests, []);
}

// ---------- test-message ----------
async function testMessageCases() {
  const TEST = "POST /api/approval-messages/test";
  await show(repository(API, { on: true, channel: RELEASES }));
  preview();
  await open(API);
  const press = async () => {
    fire($("#approval-messages-test"), "click");
    await tick();
  };
  const said = $("#approval-messages-test-said");
  // Without a channel it asks for one, and sends nothing.
  await type("approval-messages-type-team", "");
  await type("approval-messages-type-channel", "");
  await press();
  assert.match(problem("approval-messages-type-channel"), /^Channel: choose one first/);
  assert.deepEqual(sent(), []);
  // It sends what is typed, which stays unsaved, and says what came of it.
  await type("approval-messages-type-team", "Web");
  await type("approval-messages-type-channel", "General");
  await check("approval-messages-mention", true);
  const waiting = later();
  answers.set(TEST, waiting.answer);
  await press();
  assert.equal(words($("#approval-messages-test")), "Sending…");
  await press();
  assert.deepEqual(sent(), [{ at: TEST, body: { repo: API, channel: { team: "Web", channel: "General" }, mention_channel: true, mail: false } }]);
  waiting.give({ result: "sent", to: "ada@acme.example", line: "Sent to ada@acme.example only." });
  await tick();
  assert.equal(words(said), "Sent to ada@acme.example only.");
  assert.doesNotMatch(said.className, /warn-text/);
  assert.ok($("#approval-messages-dialog").open);
  // An edit takes the answer away; one made while it is sent is told apart.
  await type("approval-messages-type-channel", "Other");
  assert.equal(words(said), "");
  const slow = later();
  answers.set(TEST, slow.answer);
  await press();
  await type("approval-messages-type-channel", "Another");
  slow.give({ result: "sent", to: "ada@acme.example", line: "Sent." });
  await tick();
  assert.equal(words(said), "With the values before your last change: Sent.");
  // Refused, or with no clear answer, it says so as a warning.
  answers.set(TEST, { result: "refused", to: "ada@acme.example", line: "Refused, so nothing was sent: the policy." });
  await press();
  assert.equal(words(said), "Refused, so nothing was sent: the policy.");
  assert.match(said.className, /warn-text/);
  answers.set(TEST, refuse("The agent didn't answer.", { unanswered: true }));
  await press();
  assert.match(words(said), /It isn't known whether the test was sent: look in your inbox/);
  // A refused request shows as the form's error.
  answers.set(TEST, refuse("the team has no such channel", { body: { error: "the team has no such channel", field: "channel" } }));
  await press();
  assert.match(words($("#approval-messages-error")), /the team has no such channel/);
  assert.equal(document.activeElement, $("#approval-messages-type-channel"));
  assert.ok(sent().every((r) => r.at === TEST), "a test saves nothing");
}

// ---------- channel-check ----------
async function channelCheckCases() {
  const CHECK = "POST /api/workiq/channel-check";
  const POST = "POST /api/workiq/channel-check/post";
  answers.set("GET /api/workiq", {
    own: true, signed_in: true, line: "ada@acme.example", usage: { today: 3, per_day: 100, per_run: 10 }, notices: null,
  });
  await sandbox.loadWorkiq();
  const opener = () => $('#workiq button[data-action="channel-check"]');
  assert.equal(words(opener()), "Check a channel…");
  const submit = () => fire($("#workiq-channel-form"), "submit");
  const message = {
    marker: "PK-1", account: "ada@acme.example", team: "Payments", team_id: "t1", channel: "Releases",
    channel_id: "19:rel", text: "<b>Proofkin check</b> PK-1", body: "<p></p>", unknown: "whether the policy allows it.",
  };
  await fire(opener(), "click");
  assert.equal(document.activeElement, $("#workiq-channel-name"));
  assert.ok($("#workiq-channel-post").hidden && $("#workiq-channel-shown").hidden);
  await submit();
  assert.match(words($("#workiq-channel-error")), /^Channel: give its team and its name/);
  assert.deepEqual(sent(), []);
  // A refusal shows in the agent's words, keeping what was typed.
  await type("workiq-channel-name", "Payments/Releases");
  answers.set(CHECK, refuse("no team is named Payments"));
  await submit();
  assert.equal(words($("#workiq-channel-error")), "no team is named Payments");
  assert.equal($("#workiq-channel-name").value, "Payments/Releases");

  // It shows where, as whom and exactly what it will post, as text, and has posted nothing.
  answers.set(CHECK, message);
  await submit();
  assert.match(words($("#workiq-channel-where")), /^In Payments\/Releases, as ada@acme\.example, once\. Everyone who can read the channel sees it\./);
  assert.equal($("#workiq-channel-text").textContent, message.text);
  assert.equal($("#workiq-channel-text").children.length, 0);
  assert.equal(document.activeElement, $("#workiq-channel-shown-h"));
  assert.ok(!$("#workiq-channel-post").hidden && $("#workiq-channel-show").hidden);
  // Enter in the field doesn't post, and another channel takes the message away.
  await submit();
  assert.deepEqual(sent(POST), []);
  assert.equal(sent(CHECK).length, 2);
  await type("workiq-channel-name", "Payments/General");
  assert.ok($("#workiq-channel-post").hidden && $("#workiq-channel-shown").hidden);
  // A lookup for an earlier channel is dropped.
  const slow = later();
  answers.set(CHECK, slow.answer);
  submit();
  await tick();
  assert.equal(words($("#workiq-channel-show")), "Looking it up…");
  await type("workiq-channel-name", "Payments/Releases");
  slow.give(message);
  await tick();
  assert.ok($("#workiq-channel-post").hidden);

  // Post posts that message once, and says what Work IQ answered.
  answers.set(CHECK, message);
  await submit();
  const posting = later();
  answers.set(POST, posting.answer);
  fire($("#workiq-channel-post"), "click");
  await tick();
  assert.equal(words($("#workiq-channel-post")), "Posting…");
  assert.ok($("#workiq-channel-name").readOnly);
  await fire($("#workiq-channel-post"), "click");
  assert.deepEqual(sent(POST).map((r) => r.body), [{ marker: "PK-1" }]);
  const reads = sent("GET /api/workiq").length;
  posting.give({ result: "posted", line: "Posted in Payments/Releases." });
  await tick();
  assert.equal(words($("#workiq-channel-said")), "Posted in Payments/Releases.");
  assert.doesNotMatch($("#workiq-channel-said").className, /warn-text/);
  assert.ok($("#workiq-channel-post").hidden && !$("#workiq-channel-name").readOnly);
  assert.equal(words($("#workiq-channel-cancel")), "Close");
  assert.equal(document.activeElement, $("#workiq-channel-cancel"));
  assert.equal(sent("GET /api/workiq").length, reads + 1, "today's calls are read again");

  // With no answer, it says how to find out, and offers no second post.
  await type("workiq-channel-name", "Payments/Releases");
  await submit();
  answers.set(POST, refuse("The agent didn't answer.", { unanswered: true }));
  await fire($("#workiq-channel-post"), "click");
  assert.match(words($("#workiq-channel-said")), /It isn't known whether the message was posted: look for PK-1 in Payments\/Releases/);
  assert.ok($("#workiq-channel-post").hidden);
  // Refused, Close still closes at once, with the focus back on the card.
  await submit();
  answers.set(POST, refuse("this check was used already"));
  await fire($("#workiq-channel-post"), "click");
  assert.equal(words($("#workiq-channel-said")), "this check was used already");
  assert.match($("#workiq-channel-said").className, /warn-text/);
  await fire($("#workiq-channel-cancel"), "click");
  assert.ok(!$("#workiq-channel-dialog").open && !$("#confirm-dialog").open);
  assert.equal(document.activeElement, opener());

  // A channel typed and not looked up asks before it is lost (rule 9).
  await fire(opener(), "click");
  await type("workiq-channel-name", "Payments/Releases");
  await fire($("#workiq-channel-cancel"), "click");
  assert.equal((await confirmed(true)).title, "Discard your changes?");

  // Closed while it posts, the result shows as a toast.
  await fire(opener(), "click");
  await type("workiq-channel-name", "Payments/Releases");
  await submit();
  const last = later();
  answers.set(POST, last.answer);
  fire($("#workiq-channel-post"), "click");
  await tick();
  $("#workiq-channel-dialog").close();
  last.give({ result: "posted", line: "Posted late." });
  await tick();
  assert.equal(toasts.at(-1).text, "Posted late.");
}

// ---------- card ----------
/// The cases of a step's card; with `mailed`, those of its mail, and with `reminded`, those of its
/// reminder.
async function cardCases({ mailed = false, reminded = false } = {}) {
  const LEAVE = "POST /api/approval-messages/leave-out";
  const markup = "<img src=x onerror=alert(1)>";
  run([statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const openRounds =")].join("\n"), "app.js");
  Object.assign(sandbox, {
    state: { tasks: [], runs: [] }, openPlans: new Map(), ICONS: {}, icon: () => null, promptNode: () => null,
    resumeOffer: () => ({}), resumeCardLine: () => null, planResumeParts: () => ({ actions: [], line: null }),
  });
  const page = document.createElement("ol");
  document.body.append(page);
  const pull = { number: 7, url: "https://GitHub.com/acme/web/pull/7" };
  const needed = { needed: { number: 7, url: pull.url, head: "a1", title: markup } };
  const step = (more = {}, progress = {}) => ({
    id: 70, step: "ship", plan: 3, provider: "copilot", target: "devbox:web", pull_request: true, started_ms: 1,
    status: "running", progress: { phase: "pull_request", text: "waiting", pull, approval: needed, ...progress }, ...more,
  });
  const READ = `GET /api/approval-messages/pull?repo=${encodeURIComponent(WEB)}&number=7`;
  // Draws the step's card as Tasks does, and waits for what it reads.
  const draw = async (t) => {
    sandbox.state.tasks = [t];
    page.replaceChildren(sandbox.taskNode(t));
    await tick();
  };
  const line = () => page.querySelector(".approval-line");
  const notThis = () => page.querySelector('[data-focus="approval-not-this:70"]');
  const alert = () => page.querySelector('.approval-card [role="alert"]');
  const told = async (card) => {
    answers.set(READ, card);
    sandbox.applyEvent({ type: "approval-messages" });
    await tick();
  };
  const waiting = { state: "waiting", text: "Waiting to send: it asks for approval in Shop/Reviews.", to: "Shop/Reviews", at_ms: Date.now() + 300_000 };

  if (mailed) {
    const lines = () => page.querySelectorAll(".approval-line").map(words);
    const message = { state: "sent", text: "Sent: asked Ana in Shop/Reviews.", at_ms: 1 };
    answers.set(READ, { ...message, mail: { ...waiting, text: `Waiting to send: it asks for approval by mail to ${markup}.` } });
    await draw(step());
    assert.equal(lines().length, 2);
    assert.match(lines()[0], /^Sent: asked Ana in Shop\/Reviews\./);
    assert.match(lines()[1], /by mail to <img src=x onerror=alert\(1\)>\. It goes out at .+ or later\./);
    assert.equal(page.querySelectorAll("img").length, 0);
    // Not this one is for the mail that still waits.
    answers.set(LEAVE, { ...message, mail: { state: "left-out", text: "You left it out." } });
    fire(notThis(), "click");
    await confirmed(true);
    await tick();
    assert.deepEqual(sent(LEAVE).map((r) => r.body), [{ repo: WEB, number: 7 }]);
    assert.equal(notThis(), null);
    assert.match(lines()[1], /^You left it out\./);
    // One that failed shows beside the other, which was sent.
    await told({ ...message, mail: { state: "cant-send", text: "Can't send by mail: it was refused." } });
    assert.match(lines()[0], /^Sent/);
    assert.match(lines()[1], /^Can't send by mail: it was refused\./);
    assert.match(page.querySelectorAll(".approval-line")[1].className, /warns/);
    return;
  }
  if (reminded) {
    const DONT = "POST /api/approval-messages/dont-remind";
    const lines = () => page.querySelectorAll(".approval-line").map(words);
    const dont = () => page.querySelector('[data-focus="approval-dont-remind:70"]');
    const teams = "https://teams.microsoft.com/l/message/2";
    const day = 86_400_000;
    const noon = new Date();
    noon.setHours(12, 0, 0, 0);
    const reminder = { state: "waiting", text: "Reminds them once, unless the approval comes first.", at_ms: noon.getTime() + day };
    const message = (then, more = {}) => ({ state: "sent", text: "Sent: asked Ana in Shop/Reviews.", at_ms: 1, reminder: then, ...more });
    const mailed = (then) => ({ state: "sent", text: "Sent: mailed Ana.", at_ms: 1, left_out: [], reminder: then });

    // When it is due, in the message's own line under it, for each way the message went, with one
    // Don't remind for both.
    answers.set(READ, message(reminder, { mail: mailed({ ...reminder, at_ms: noon.getTime() + 3 * day }) }));
    await draw(step());
    assert.equal(lines().length, 4);
    assert.match(lines()[1], /^Reminds them tomorrow at .+, unless the approval comes first\. Don't remind$/);
    assert.match(lines()[3], /^Reminds them by mail on .+ at .+, unless the approval comes first\.$/);
    assert.equal(page.querySelectorAll('[data-focus="approval-dont-remind:70"]').length, 1);
    assert.equal(dont().getAttribute("aria-label"), "Don't remind for pull request #7");
    // Overdue, or without a time, it is the agent's own sentence.
    await told(message({ ...reminder, at_ms: Date.now() - 1000 }));
    assert.equal(lines()[1], "Reminds them once, unless the approval comes first. Don't remind");

    // It asks first, on Cancel, and a refusal keeps the button.
    requests.length = 0;
    dont().focus();
    fire(dont(), "click");
    const said = await confirmed(false);
    assert.equal(said.title, "Send no reminder for pull request #7?");
    assert.match(said.body, /get no reminder for it, in the channel or by mail, and this can't be undone/);
    assert.deepEqual([said.ok, said.focus], ["Don't remind for #7", "confirm-cancel"]);
    assert.deepEqual(sent(), []);
    assert.equal(document.activeElement, dont());
    answers.set(DONT, refuse("Only the owner at this machine may do this."));
    fire(dont(), "click");
    await confirmed(true);
    assert.equal(words(alert()), "Only the owner at this machine may do this.");
    assert.ok(dont());
    // While it runs it says so; stopped, its line has the focus and the refusal is gone.
    const stopping = later();
    answers.set(DONT, stopping.answer);
    requests.length = 0;
    dont().focus();
    fire(dont(), "click");
    await confirmed(true);
    assert.equal(words(dont()), "Stopping it…");
    assert.equal(dont().getAttribute("aria-disabled"), "true");
    stopping.give(message({ state: "off", text: "No reminder follows: you stopped it." }));
    await tick();
    assert.deepEqual(sent(DONT).map((r) => r.body), [{ repo: WEB, number: 7 }]);
    assert.equal(alert(), null);
    assert.equal(lines()[1], "No reminder follows: you stopped it.");
    assert.equal(document.activeElement, page.querySelector("[data-reminder]"));

    // Sent while it asked: nothing is stopped, and the page says so.
    await told(message(reminder));
    requests.length = 0;
    fire(dont(), "click");
    const went = { state: "sent", text: `Sent: reminded ${markup} of the approval.`, at_ms: Date.now(), link: teams };
    await told(message(went));
    await confirmed(true);
    assert.deepEqual(sent(), []);
    assert.match(toasts.at(-1).text, /^The reminder for pull request #7 wasn't stopped\. Sent: reminded/);
    // The others, as text, each said once as it changes.
    assert.match(lines()[1], /^Sent: reminded <img src=x onerror=alert\(1\)> of the approval\. \(.+\) Open in Teams$/);
    assert.equal(page.querySelectorAll("img").length, 0);
    document.activeElement = document.body;
    await told(message({ state: "cant-send", text: "Can't send the reminder: it was refused." }));
    assert.equal(document.getElementById("undo-status").textContent, "Pull request #7: Can't send the reminder: it was refused.");
    assert.match(page.querySelector("[data-reminder]").className, /warns/);
    // A refused one is over, and nothing is left to stop. One that waits for what stops it does.
    assert.equal(dont(), null);
    const blocked = { state: "cant-send", text: "Can't send the reminder by mail: who they are couldn't be checked.", pending: true };
    await told(message(went, { mail: mailed(blocked) }));
    assert.match(lines()[3], /couldn't be checked\. Don't remind$/);
    answers.set(DONT, message(went, { mail: mailed({ state: "off", text: "No reminder follows: you stopped it." }) }));
    requests.length = 0;
    fire(dont(), "click");
    await confirmed(true);
    await tick();
    assert.deepEqual(sent(DONT).map((r) => r.body), [{ repo: WEB, number: 7 }]);
    assert.equal(lines()[3], "No reminder follows: you stopped it.");
    assert.equal(dont(), null);

    // While the message itself still waits, Not this one is all there is.
    await told({ ...waiting });
    assert.equal(dont(), null);
    assert.ok(notThis());
    return;
  }

  // Not on: no line. As the boss queues a moment after the page has the step's report, it is
  // read twice more, and then no more, however often the card is drawn again.
  answers.set(READ, { state: "none" });
  await draw(step());
  assert.equal(line(), null);
  assert.equal(page.querySelector(".approval-card").hidden, true);
  await pause();
  await pause();
  assert.equal(timers.size, 0);
  await draw(step());
  await draw(step({}, { text: "waiting still" }));
  assert.equal(sent(READ).length, 3);
  // Only a running pull request step of the boss's own plan has one, on GitHub or Azure Repos.
  requests.length = 0;
  for (const other of [step({ status: "done" }), step({ for_peer: "ann" }), step({ pull_request: false }), step({ plan: null }),
    step({}, { pull: { number: 7, url: "http://github.com/acme/web/pull/7" } }), step({}, { pull: null })]) await draw(other);
  assert.equal(page.querySelector(".approval-card"), null);
  assert.deepEqual(requests, []);
  const AZURE = `GET /api/approval-messages/pull?repo=${encodeURIComponent("dev.azure.com/acme/My Shop/web")}&number=7`;
  answers.set(AZURE, { state: "none" });
  await draw(step({}, { pull: { number: 7, url: "https://dev.azure.com/acme/My%20Shop/_git/web/pullrequest/7" } }));
  assert.equal(sent(AZURE).length, 1);

  // Waiting: until when, and Not this one. A read that says the same keeps the elements.
  answers.set(READ, waiting);
  await draw(step());
  assert.match(words(line()), /^Waiting to send: it asks for approval in Shop\/Reviews\. It goes out at .+ or later\. Not this one$/);
  assert.equal(notThis().getAttribute("aria-label"), "Not this one pull request #7");
  const kept = notThis();
  kept.focus();
  await told(waiting);
  assert.equal(notThis(), kept);

  // Each other state, in the agent's words: names and reasons are text, only https is a link.
  const teams = "https://teams.microsoft.com/l/message/1";
  await told({ state: "sending", text: "The message is being sent." });
  assert.equal(words(line()), "The message is being sent.");
  assert.equal(document.activeElement, line(), "the focus of a button that is gone goes to the line");
  document.activeElement = document.body;
  await told({ state: "sent", text: `Sent: asked Ana Silva and Ben Okafor for approval in ${markup}.`, at_ms: Date.now(), to: markup, link: teams });
  assert.match(words(line()), /^Sent: asked Ana Silva and Ben Okafor for approval in <img src=x onerror=alert\(1\)>\. \(.+\) Open in Teams$/);
  assert.deepEqual(line().querySelectorAll("a").map((a) => a.getAttribute("href")), [teams]);
  assert.match(document.getElementById("undo-status").textContent, /^Pull request #7: Sent: /, "a change is said once");
  await told({ state: "sent", text: "Sent: asked Ana Silva for approval in Shop/Reviews.", at_ms: 1, link: "javascript:alert(1)" });
  assert.equal(line().querySelector("a"), null);
  const why = "Can't send: the pull request has no known link. To change that: open its step's folder again.";
  await told({ state: "cant-send", text: why, why: "the pull request has no known link", fix: "open its step's folder again" });
  assert.equal(words(line()), why);
  assert.match(line().className, /warns/);
  await told({ state: "may-have-been-sent", text: "May have been sent: no answer came. Look in Shop/Reviews before asking again.", at_ms: Date.now() });
  assert.match(words(line()), /^May have been sent: no answer came\. Look in Shop\/Reviews before asking again\. \(.+\)$/);
  await told({ state: "unreported", text: "Its worker runs an older release of Proofkin: upgrade it." });
  assert.equal(words(line()), "Its worker runs an older release of Proofkin: upgrade it.");
  assert.equal(page.querySelector(".approval-card").querySelectorAll("img, button").length, 0);

  // Another report of the step is read at once; meanwhile the card keeps what it said.
  requests.length = 0;
  const slow = later();
  answers.set(READ, slow.answer);
  await draw(step({}, { approval: { needed: { ...needed.needed, head: "b2" } } }));
  assert.match(words(line()), /older release/);
  // An event during the read has it read once more after it, not beside it.
  sandbox.applyEvent({ type: "approval-messages" });
  sandbox.applyEvent({ type: "approval-messages" });
  assert.equal(sent(READ).length, 1);
  answers.set(READ, waiting);
  slow.give({ state: "none" });
  await tick();
  assert.equal(sent(READ).length, 2);
  assert.ok(notThis());

  // A read that fails keeps the line, says so, and Try again reads again.
  await told(refuse("the log can't be read"));
  assert.ok(notThis());
  assert.match(words(alert()), /^Couldn't read what became of the message for its approval: the log can't be read Try again$/);
  answers.set(READ, waiting);
  await fire(alert().querySelector("button"), "click");
  await tick();
  assert.equal(alert(), null);

  // Not this one asks first, on Cancel, as it can't be undone.
  requests.length = 0;
  notThis().focus();
  fire(notThis(), "click");
  const said = await confirmed(false);
  assert.equal(said.title, "Send no message for pull request #7?");
  assert.match(said.body, new RegExp(`code owners of ${WEB}, and this can't be undone\\.`));
  assert.deepEqual([said.ok, said.focus], ["Leave out #7", "confirm-cancel"]);
  assert.deepEqual(sent(), []);
  assert.equal(document.activeElement, notThis());
  // A refusal shows in the agent's words, and the button stays.
  answers.set(LEAVE, refuse("Only the owner at this machine may do this."));
  fire(notThis(), "click");
  await confirmed(true);
  assert.equal(words(alert()), "Only the owner at this machine may do this.");
  assert.equal(document.activeElement, notThis());
  // Without an answer, what became of it is read.
  answers.set(LEAVE, refuse("No answer came", { status: 0, unanswered: true }));
  requests.length = 0;
  fire(notThis(), "click");
  await confirmed(true);
  assert.equal(sent(READ).length, 1);
  assert.equal(alert(), null);
  // While it runs the button says so, also once drawn again, and an older read doesn't win.
  const leaving = later();
  const old = later();
  answers.set(LEAVE, leaving.answer);
  answers.set(READ, old.answer);
  requests.length = 0;
  sandbox.applyEvent({ type: "approval-messages" });
  fire(notThis(), "click");
  await confirmed(true);
  await draw(step({}, { approval: { needed: { ...needed.needed, head: "b2" } }, text: "still waiting" }));
  notThis().focus();
  assert.equal(words(notThis()), "Leaving it out…");
  assert.equal(notThis().getAttribute("aria-disabled"), "true");
  await fire(notThis(), "click");
  assert.ok(!$("#confirm-dialog").open);
  leaving.give({ state: "left-out", text: "Left out: no message asks for this approval." });
  await tick();
  old.give(waiting);
  await tick();
  assert.equal(words(line()), "Left out: no message asks for this approval.");
  assert.equal(document.activeElement, line());
  assert.deepEqual(sent().map((r) => r.body), [{ repo: WEB, number: 7 }]);

  // Sent while it asked: nothing is left out, and the page says so.
  await told(waiting);
  requests.length = 0;
  fire(notThis(), "click");
  await told({ state: "sent", text: "Sent: asked Ana Silva for approval in Shop/Reviews.", at_ms: Date.now(), link: null });
  await confirmed(true);
  assert.deepEqual(sent(), []);
  assert.match(toasts.at(-1).text, /^Pull request #7 wasn't left out\. Sent: /);
  assert.equal(document.activeElement, line());

  // A step that ended is read no more.
  sandbox.state.tasks = [step({ status: "done" })];
  requests.length = 0;
  sandbox.applyEvent({ type: "approval-messages" });
  await pause();
  assert.deepEqual(requests, []);
  assert.equal(timers.size, 0);

  // A first read that fails is said only once the step reports that it waits for an approval,
  // or can't tell, also when it fails the same way again.
  answers.set(READ, refuse("no such route"));
  for (const approval of [needed, { unread: "its policy can't be read" }]) {
    requests.length = 0;
    await draw(step({}, { approval: undefined }));
    assert.equal(sent(READ).length, 1);
    assert.equal(page.querySelector(".approval-card").hidden, true);
    assert.equal(page.querySelector(".approval-card button"), null);
    await draw(step({}, { approval }));
    assert.match(words(alert()), /: no such route Try again$/);
  }
}

// ---------- ask, ask-ends and ask-menu ----------
const ASK = "POST /api/approval-messages/ask";
const CONFIRM = "POST /api/approval-messages/ask/confirm";
const LINK = "https://github.com/acme/web/pull/7";
const asked = (more = {}) => ({
  id: "p1", repo: WEB, to: "Payments/Releases", posts_as: "ada@acme.example", mentions_channel: false,
  html: "<p>Please approve</p>", text: "Please approve <b>#7</b>", pulls: [{ number: 7, url: LINK, people: ["Ana <i>Silva</i>", "Ben"] }],
  not_ready: [], earlier: [], warnings: [], ...more,
});
const notReady = { number: 8, url: "javascript:alert(1)", why: "its <b>checks</b> still run" };
const askOpener = () => $("#approval-ask-open");
const askSaid = () => words($("#approval-ask-said"));
const askError = () => words($("#approval-ask-error"));
async function askShow() {
  // Pressing it gives it the focus, as in the browser.
  if (!$("#approval-ask-show").hidden) $("#approval-ask-show").focus();
  fire($("#approval-ask-form"), "submit");
  await tick();
}
async function askSend() {
  fire($("#approval-ask-send"), "click");
  await tick();
}
async function askOpened(links = LINK) {
  await fire(askOpener(), "click");
  await type("approval-ask-links", links);
  await askShow();
}

async function askCases() {
  await show(repository(WEB));
  await fire(askOpener(), "click");
  assert.equal(document.activeElement, $("#approval-ask-links"));
  assert.ok($("#approval-ask-shown").hidden && $("#approval-ask-send").hidden);
  await askShow();
  assert.equal(problem("approval-ask-links"), "Pull requests: give the link of an open pull request");
  assert.deepEqual(sent(), []);

  // A refusal about the links shows in the agent's words, with what was typed kept.
  await type("approval-ask-links", "nonsense");
  answers.set(ASK, refuse("that isn't a link", { body: { error: "that isn't a link", field: "links" } }));
  await askShow();
  assert.equal(askError(), "that isn't a link");
  assert.equal($("#approval-ask-links").value, "nonsense");
  assert.equal($("#approval-ask-links").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, $("#approval-ask-links"));

  // While it looks it says so; an answer for links changed since is dropped.
  const slow = later();
  answers.set(ASK, slow.answer);
  await type("approval-ask-links", LINK);
  assert.equal(askError(), "");
  await askShow();
  assert.equal(words($("#approval-ask-show")), "Looking…");
  assert.match(askSaid(), /Nothing is sent/);
  await type("approval-ask-links", `${LINK}\n\n https://github.com/acme/web/pull/8 `);
  slow.give(asked());
  await tick();
  assert.ok($("#approval-ask-shown").hidden);
  assert.equal(askSaid(), "");

  // An answer cut short, which reads as {}, or without all of the preview is said, and shows none.
  for (const incomplete of [{}, asked({ warnings: undefined }), asked({ pulls: [{ number: 7, url: LINK }] }), asked({ text: null })]) {
    answers.set(ASK, incomplete);
    await askShow();
    assert.equal(askError(), "Proofkin's answer was incomplete, so there is no message to show. Nothing was sent: try again.");
    assert.equal(askSaid(), "");
    assert.ok($("#approval-ask-shown").hidden && $("#approval-ask-send").hidden);
    assert.equal(words($("#approval-ask-show")), "Show the message");
    assert.equal(document.activeElement, $("#approval-ask-show"));
  }

  // The preview: each link once sent, and everything in it as text.
  requests.length = 0;
  const teams = "https://teams.microsoft.com/l/message/1";
  answers.set(ASK, asked({
    not_ready: [notReady], warnings: ["people outside can read it"], mentions_channel: true,
    earlier: [{ state: "sent", text: "Sent: asked Ana.", at_ms: 1, pulls: [7], link: teams }],
  }));
  await askShow();
  assert.deepEqual(sent().map((r) => [r.at, r.body]), [[ASK, { links: [LINK, "https://github.com/acme/web/pull/8"] }]]);
  const parts = $("#approval-ask-parts");
  const text = words(parts);
  assert.match(text, /^In Payments\/Releases, as ada@acme\.example, once\. It mentions the whole channel\. Warning: people outside can read it/);
  assert.match(text, /Not ready, so left out #8 its <b>checks<\/b> still run/);
  assert.match(text, /Asked before .+#7: Sent: asked Ana\. Open in Teams/);
  assert.match(text, /Who it asks #7 Ana <i>Silva<\/i>, Ben/);
  assert.equal(parts.querySelector(".message-preview").textContent, "Please approve <b>#7</b>");
  assert.equal(parts.querySelectorAll("b, i").length, 0);
  assert.deepEqual(parts.querySelectorAll("a").map((a) => a.getAttribute("href")), [teams, LINK], "only https is a link");
  assert.equal(document.activeElement, $("#approval-ask-shown-h"));
  assert.ok(!$("#approval-ask-send").hidden && $("#approval-ask-show").hidden);
  // Enter in the form sends nothing, and other links take the message away.
  await askShow();
  assert.equal(sent().length, 1);
  await type("approval-ask-links", LINK);
  assert.ok($("#approval-ask-send").hidden && $("#approval-ask-shown").hidden);

  // Nothing ready: why, and no Send.
  answers.set(ASK, asked({ id: null, html: null, text: null, pulls: [], not_ready: [notReady] }));
  await askShow();
  assert.equal(words($("#approval-ask-shown-h")), "Nothing to send yet");
  assert.match(words(parts), /Not ready #8 its <b>checks<\/b> still run$/);
  assert.ok($("#approval-ask-send").hidden);
  assert.equal(words($("#approval-ask-show")), "Look again");

  // Looked up, it closes at once; typed and not looked up, it asks first.
  await fire($("#approval-ask-cancel"), "click");
  assert.ok(!$("#approval-ask-dialog").open && !$("#confirm-dialog").open);
  assert.equal(document.activeElement, askOpener());
  await fire(askOpener(), "click");
  assert.equal($("#approval-ask-links").value, "");
  await type("approval-ask-links", LINK);
  await fire($("#approval-ask-cancel"), "click");
  assert.equal((await confirmed(true)).title, "Discard your changes?");

  // Who can't change the messages here can't ask either.
  answers.set("GET /api/approval-messages", list([repository(WEB)], { can_change: false, why_not: "Not here." }));
  await sandbox.loadApprovalMessages();
  assert.ok(askOpener().closest("[hidden]"));
}

async function askEndsCases() {
  await show(repository(WEB));
  answers.set(ASK, asked());
  await askOpened();
  assert.deepEqual(sent(CONFIRM), []);

  // Changed since: nothing was sent, the new message shows, and Send sends that one.
  answers.set(CONFIRM, { state: "changed", text: "Nothing was sent: it changed.", preview: asked({ id: "p2", text: "Another message" }) });
  await askSend();
  assert.equal(askSaid(), "Nothing was sent: it changed.");
  assert.match($("#approval-ask-said").className, /warn-text/);
  assert.equal($("#approval-ask-parts").querySelector(".message-preview").textContent, "Another message");
  assert.equal(document.activeElement, $("#approval-ask-shown-h"), "Enter again doesn't send it");

  // Sent once, however often it is pressed.
  const sending = later();
  answers.set(CONFIRM, sending.answer);
  await askSend();
  assert.equal(words($("#approval-ask-send")), "Sending…");
  assert.ok($("#approval-ask-links").readOnly);
  await askSend();
  assert.deepEqual(sent(CONFIRM).map((r) => r.body), [{ id: "p1" }, { id: "p2" }]);
  const reads = sent("GET /api/approval-messages").length;
  sending.give({ state: "sent", text: "Sent: asked Ana.", link: "https://teams.microsoft.com/l/message/1" });
  await tick();
  assert.equal(askSaid(), "Sent: asked Ana. Open in Teams");
  assert.doesNotMatch($("#approval-ask-said").className, /warn-text/);
  assert.ok($("#approval-ask-send").hidden && $("#approval-ask-show").hidden && !$("#approval-ask-links").readOnly);
  assert.equal(words($("#approval-ask-cancel")), "Close");
  assert.equal(document.activeElement, $("#approval-ask-cancel"));
  assert.equal(sent("GET /api/approval-messages").length, reads + 1, "the last messages are read again");

  // It may have been sent, as the agent says or as no answer says how it ended: no second send is
  // offered, nor one of a new message that can't be shown whole.
  const unknown = "It isn't known whether the message was sent: look in Payments/Releases before you ask again.";
  const changed = (preview) => ({ state: "changed", text: "Nothing was sent: it changed.", preview });
  const incomplete = [
    {}, { state: "sent" }, { state: "later", text: "Later." }, changed(undefined), changed({ id: "p2" }),
    changed(asked({ id: "p2", text: null })), changed(asked({ id: "p2", not_ready: [null] })),
    changed(asked({ id: "p2", mentions_channel: undefined })), { ...changed(asked({ id: "p2" })), text: undefined },
  ];
  for (const [answer, says] of [
    [{ state: "may-have-been-sent", text: "May have been sent: look first." }, "May have been sent: look first."],
    [refuse("No answer came.", { unanswered: true }), `No answer came. ${unknown}`],
    [refuse("a task failed", { status: 500 }), `a task failed. ${unknown}`],
    ...incomplete.map((answer) => [answer, `Proofkin's answer was cut short. ${unknown}`]),
  ]) {
    await type("approval-ask-links", LINK);
    assert.equal(words($("#approval-ask-cancel")), "Cancel");
    await askShow();
    answers.set(CONFIRM, answer);
    await askSend();
    assert.equal(askSaid(), says);
    assert.match($("#approval-ask-said").className, /warn-text/);
    assert.ok($("#approval-ask-send").hidden && $("#approval-ask-show").hidden && $("#approval-ask-shown").hidden);
  }

  // Nothing was sent: why, and Look again.
  await type("approval-ask-links", LINK);
  await askShow();
  answers.set(CONFIRM, { state: "cant-send", text: "Can't send: no channel." });
  await askSend();
  assert.equal(askSaid(), "Can't send: no channel.");
  assert.equal(document.activeElement, $("#approval-ask-show"));
  assert.equal(words($("#approval-ask-show")), "Look again");
  await askShow();
  answers.set(CONFIRM, refuse("nothing was sent: ask again"));
  await askSend();
  assert.equal(askError(), "nothing was sent: ask again");
  assert.ok($("#approval-ask-send").hidden && !$("#approval-ask-show").hidden);

  // None of them can be asked for any more: why, and no Send.
  await askShow();
  const none = asked({ id: null, html: null, text: null, pulls: [], not_ready: [notReady] });
  answers.set(CONFIRM, { state: "changed", text: "Nothing was sent: none is left.", preview: none });
  await askSend();
  assert.equal(askSaid(), "Nothing was sent: none is left.");
  assert.equal(askError(), "");
  assert.equal(words($("#approval-ask-shown-h")), "Nothing to send yet");
  assert.match(words($("#approval-ask-parts")), /Not ready #8 its <b>checks<\/b> still run$/);
  assert.ok($("#approval-ask-send").hidden);
  assert.equal(words($("#approval-ask-show")), "Look again");

  // Closed while it sends, a toast says how it ended.
  await askShow();
  const last = later();
  answers.set(CONFIRM, last.answer);
  await askSend();
  $("#approval-ask-dialog").close();
  last.give({ state: "sent", text: "Sent late." });
  await tick();
  assert.equal(toasts.at(-1).text, "Sent late.");
}

async function askMenuCases() {
  installPopovers();
  run(fs.readFileSync(path.join(ui, "menu.js"), "utf8"), "menu.js");
  sandbox.requestAnimationFrame = () => {};
  Object.assign(sandbox, { innerWidth: 1000, innerHeight: 800 });
  const page = document.createElement("div");
  document.body.append(page);
  const step = (more = {}) => ({ id: 70, plan: 3, pull_request: true, status: "running", pull: { number: 7, url: LINK }, ...more });
  for (const other of [{ status: "done" }, { for_peer: "ann" }, { pull_request: false }, { plan: null }, { pull: null },
    { pull: { number: 7, url: "http://github.com/acme/web/pull/7" } }]) {
    assert.equal(sandbox.approvalAskMenu(step(other)), null);
  }
  assert.ok(sandbox.approvalAskMenu(step({ status: "failed" })), "its pull request may still be open");
  // A worker reports the address: only the pull request's own page is filled in.
  const reported = { number: 7, url: `${LINK}/files https://github.com/acme/web/pull/8` };
  assert.equal(sandbox.approvalPullNamed(step({ pull: reported })).url, LINK);

  page.append(sandbox.approvalAskMenu(step()));
  const more = $("#step-more-70");
  assert.equal(words(more), "More…");
  assert.equal(more.getAttribute("aria-label"), "More… for pull request #7");
  $("#step-more-70-menu").showPopover();
  const item = page.querySelector(".menu-item");
  assert.match(words(item), /^Ask for approval… .*You see the message first\.$/);
  await show(repository(WEB));
  requests.length = 0;
  answers.set(ASK, asked());
  await fire(item, "click");
  await tick();
  assert.equal($("#approval-ask-links").value, LINK);
  assert.deepEqual(sent().map((r) => [r.at, r.body]), [[ASK, { links: [LINK] }]], "looked up, and not sent");
  assert.equal(document.activeElement, $("#approval-ask-shown-h"));
  await fire($("#approval-ask-cancel"), "click");
  assert.ok(!$("#approval-ask-dialog").open);
  assert.equal(document.activeElement, more);
}

// ---------- mail ----------
async function mailCases() {
  // A row says that mail is on and where that comes from, with its own Reset.
  await show(repository(WEB), repository(API, { on: true, channel: RELEASES, mail: true }));
  assert.doesNotMatch(words(row(WEB)), /Mail/);
  assert.match(words(row(API)), /Mail: on/);
  assert.match(words(button(API, "edit")), /Edit…/);
  put({ on: true, channel: RELEASES, channel_shown: "Payments/Releases" });
  await fire(button(API, "reset-mail"), "click");
  await tick();
  assert.deepEqual(sent().map((r) => r.body), [{ repo: API, mail: null }]);

  // In the dialog it is off, and is enough without a channel, for Save and for the test. Saving
  // it asks first, in the agent's words.
  requests.length = 0;
  preview();
  put();
  await show(repository(WEB));
  answers.set("GET /api/approval-messages/teams", { teams: [], more: false });
  await open(WEB);
  assert.equal($("#approval-messages-mail").checked, false);
  await save();
  assert.match(problem("approval-messages-way-pick"), /no team is listed/);
  await check("approval-messages-mail", true);
  answers.set("POST /api/approval-messages/preview", (body) => ({
    html: "<b>x</b>", text: "x", to: null, note: "This is an example, and nothing was sent.",
    ...(body.mail ? { subject: "Approval needed: <b>acme</b>/web PR 101" } : {}),
  }));
  await check("approval-messages-mention", true);
  await pause();
  assert.equal(words($("#approval-messages-preview-note")), "No channel: only by mail. The mail's subject: "
    + "Approval needed: <b>acme</b>/web PR 101. This is an example, and nothing was sent.");
  const TEST = "POST /api/approval-messages/test";
  answers.set(TEST, { result: "sent", to: "ada@acme.example", line: "Sent to ada@acme.example only." });
  await fire($("#approval-messages-test"), "click");
  await tick();
  assert.deepEqual(sent(TEST).map((r) => r.body), [{ repo: WEB, channel: null, mention_channel: true, mail: true }]);
  await check("approval-messages-mention", false);
  const effects = ["Pull requests in acme/web will send mail as Ada, without asking you about each."];
  asksFirst("PUT /api/approval-messages", () => effects);
  await save();
  const asks = await confirmed(true);
  assert.match(asks.body, /will send mail as Ada/);
  const puts = sent("PUT /api/approval-messages").map((r) => r.body);
  assert.deepEqual(puts, [{ repo: WEB, on: true, mail: true }, { repo: WEB, on: true, mail: true, agreed: effects }]);

  // Ask for approval… shows the mail too: who gets it, who doesn't and why, its subject and text.
  const mail = {
    to: [{ name: "Ana <i>Silva</i>", address: "ana@acme.example" }, { name: "Ben", address: "ben@acme.example" }],
    left_out: [{ name: "Cy", why: "you haven't confirmed who they are" }], why_not: null,
    subject: "Approval needed: acme/web PR 7", html: "<p>x</p>", text: "Please approve <b>#7</b> by mail", pulls: [7],
  };
  const parts = $("#approval-ask-parts");
  await show(repository(WEB, { channel: RELEASES, mail: true }));
  // Cut short, it shows none.
  for (const incomplete of [{ ...mail, to: undefined }, { ...mail, subject: null, why_not: null }]) {
    answers.set(ASK, asked({ mail: incomplete }));
    await askOpened();
    assert.match(askError(), /incomplete/);
    await fire($("#approval-ask-cancel"), "click");
    if ($("#confirm-dialog").open) await confirmed(true);
  }
  answers.set(ASK, asked({ mail }));
  await askOpened();
  assert.match(words(parts), /^In Payments\/Releases, as ada@acme\.example, once\..+By mail to 2 people, as ada@acme\.example, once\./);
  assert.match(words(parts), /Who gets the mail Ana <i>Silva<\/i>, ana@acme\.example Ben, ben@acme\.example/);
  assert.match(words(parts), /Not mailed Cy: you haven't confirmed who they are/);
  assert.match(words(parts), /The mail Subject: Approval needed: acme\/web PR 7 Please approve <b>#7<\/b> by mail$/);
  assert.equal(parts.querySelectorAll(".message-preview").length, 2);
  assert.equal(parts.querySelectorAll("b, i").length, 0);
  // Without an answer it says both places to look in.
  answers.set(CONFIRM, refuse("The agent didn't answer", { unanswered: true }));
  await askSend();
  assert.match(askSaid(), /look in Payments\/Releases and in your Sent Items before you ask again/);
  await fire($("#approval-ask-cancel"), "click");

  // The mail alone, where the channel can't take the message, and the message alone.
  answers.set(ASK, asked({ html: null, text: null, to: "mail to Ana", no_post: "it was posted there", mail: { ...mail, to: [mail.to[0]] } }));
  await askOpened();
  assert.match(words(parts), /^By mail to 1 person, as ada@acme\.example, once\. Not in the channel: it was posted there/);
  assert.ok(!$("#approval-ask-send").hidden);
  await fire($("#approval-ask-cancel"), "click");
  answers.set(ASK, asked({ mail: { to: [], left_out: mail.left_out, why_not: "no one who can approve it gets mail", subject: null, html: null, text: null, pulls: [] } }));
  await askOpened();
  assert.match(words(parts), /Not by mail: no one who can approve it gets mail/);
  assert.equal(parts.querySelectorAll(".message-preview").length, 1);
}

// ---------- the reminder ----------
async function reminderCases() {
  // A row says when it reminds and within which hours, each with where it comes from.
  const PUT = "PUT /api/approval-messages";
  const on = { on: true, channel: RELEASES };
  await show(repository(WEB, on), repository(API, { ...on, remind: "1h", working_hours: "sun,mon 08:30-24:00 Asia/Jerusalem" }));
  assert.doesNotMatch(words(row(WEB)), /Reminder|Working hours/);
  assert.match(words(row(API)), /Reminder: after 1 working hour Modified/);
  assert.match(words(row(API)), /Working hours: sun,mon 08:30-24:00 Asia\/Jerusalem Modified/);
  put({ ...on });
  await fire(button(API, "reset-working_hours"), "click");
  assert.doesNotMatch(words(row(API)), /Reminder|Working hours/);
  await show(repository(API, { ...on, remind: "off" }));
  assert.match(words(row(API)), /Reminder: off Modified Set for this repository/);
  await fire(button(API, "reset-remind"), "click");
  assert.deepEqual(sent().map((r) => r.body), [{ repo: API, working_hours: null }, { repo: API, remind: null }]);

  // Off at first, with its fields hidden; turned on as it stands, only that is saved.
  requests.length = 0;
  preview();
  answers.set("GET /api/approval-messages/teams", { teams: [], more: false });
  await show(repository(WEB, on));
  await open(WEB);
  const fields = $("#approval-messages-remind-fields");
  assert.deepEqual([$("#approval-messages-remind").checked, fields.hidden], [false, true]);
  await check("approval-messages-remind", true);
  assert.equal(fields.hidden, false);
  assert.equal($("#approval-messages-remind-after").value, "8");
  assert.deepEqual(fields.querySelectorAll("input:checked").map((n) => n.value), ["mon", "tue", "wed", "thu", "fri"]);
  put({ ...on, remind: "8h" });
  await save();
  assert.deepEqual(sent(PUT).map((r) => r.body), [{ repo: WEB, remind: "8h" }]);
  assert.match(words(row(WEB)), /Reminder: after 8 working hours/);

  // Each wrong field says what it needs, and nothing is sent.
  requests.length = 0;
  await open(WEB);
  await type("approval-messages-remind-after", "41");
  for (const day of ["mon", "tue", "wed", "thu", "fri"]) await check(`approval-messages-day-${day}`, false);
  await type("approval-messages-from", "9");
  await type("approval-messages-to", "24:30");
  await save();
  assert.match(problem("approval-messages-remind-after"), /a whole number from 1 to 40/);
  assert.match(problem("approval-messages-day-mon"), /choose this or another working day/);
  assert.match(problem("approval-messages-from"), /a time such as 09:00/);
  assert.match(problem("approval-messages-to"), /a time such as 17:00/);
  assert.equal(document.activeElement.id, "approval-messages-remind-after");
  await type("approval-messages-remind-after", "40");
  assert.equal(problem("approval-messages-remind-after"), "");
  await check("approval-messages-day-sat", true);
  assert.equal(problem("approval-messages-day-mon"), "");
  await type("approval-messages-from", "9:00");
  await type("approval-messages-to", "09:30");
  await save();
  assert.match(problem("approval-messages-to"), /at least an hour after From/);
  assert.deepEqual(sent(PUT), []);
  // The agent alone knows the time zones: its refusal is at that field, which keeps its text.
  await type("approval-messages-to", "24:00");
  await type("approval-messages-zone", "Mars/Base");
  const unknown = "this machine knows no time zone “Mars/Base”: give its IANA name";
  answers.set(PUT, refuse(unknown, { body: { error: unknown, field: "working_hours" } }));
  await save();
  assert.deepEqual(sent(PUT).map((r) => r.body), [{ repo: WEB, remind: "40h", working_hours: "sat 09:00-24:00 Mars/Base" }]);
  assert.equal(words($("#approval-messages-error")), unknown);
  assert.equal(document.activeElement.id, "approval-messages-zone");
  assert.equal($("#approval-messages-zone").getAttribute("aria-invalid"), "true");

  // Turned off, its fields are hidden and no longer count, wrong or not.
  requests.length = 0;
  await type("approval-messages-from", "");
  await check("approval-messages-remind", false);
  assert.equal(fields.hidden, true);
  put({ ...on });
  await save();
  assert.deepEqual(sent(PUT).map((r) => r.body), [{ repo: WEB, remind: "off" }]);
}

// ---------- who the code owners are ----------
async function peopleCases() {
  const READ = `GET /api/approval-messages/people?repo=${encodeURIComponent(WEB)}`;
  const PUT = "PUT /api/approval-messages/people";
  const markup = "<img src=x onerror=alert(1)>";
  const ana = { host: "github.com", login: "ana", name: markup, address: "ana@acme.example", mentioned: true, why_not: null };
  const ben = { host: "github.com", login: "ben", name: "Ben", address: null, mentioned: false, why_not: "no address is confirmed for them" };
  const away = { ...ana, host: "corp.ghe.com", login: "away" };
  const owners = (more = {}) => ({
    repo: WEB, people: 3, confirmed: 2, without_address: ["ben"], unconfirmed: ["cy"], teams: ["@acme/core"], unread: null, text: "", ...more,
  });
  const people = (more = {}) => ({ people: [ana, ben, away], owners: owners(), can_change: true, why_not: null, ...more });
  const said = () => words($("#approval-messages-people-said"));
  const box = $("#approval-people-list");
  const act = (key) => box.querySelector(`[data-person="${key}"]`);
  const submit = async () => {
    fire($("#approval-people-form"), "submit");
    await tick();
  };
  preview();
  answers.set("GET /api/approval-messages/teams", { teams: [], more: false });
  await show(repository(WEB));

  // The count says that it loads, that it failed, with Try again, and what CODEOWNERS covers.
  const slow = later();
  answers.set(READ, slow.answer);
  await open(WEB);
  assert.equal(said(), "Looking up its code owners…");
  slow.give(people());
  await tick();
  assert.equal(said(), "CODEOWNERS: 2 confirmed, 1 of them without an address, 1 not confirmed.");
  for (const [answer, text] of [
    [people({ owners: owners({ people: 0, confirmed: 0, unconfirmed: [], without_address: [] }) }), "CODEOWNERS names only teams, not a person."],
    [people({ owners: owners({ people: 0, confirmed: 0, unconfirmed: [], without_address: [], teams: [] }) }), "CODEOWNERS names no one."],
    [people({ owners: owners({ unread: "its default branch has none", text: `The CODEOWNERS of ${WEB} couldn't be read: its default branch has none` }) }),
      `The CODEOWNERS of ${WEB} couldn't be read: its default branch has none. You can still confirm people by their login.`],
  ]) {
    $("#approval-messages-dialog").close();
    answers.set(READ, answer);
    await open(WEB);
    assert.equal(said(), text);
  }
  $("#approval-messages-dialog").close();
  answers.set(READ, refuse("the agent is busy"));
  await open(WEB);
  assert.equal(said(), "Couldn't look up its code owners: the agent is busy Try again");
  answers.set(READ, people());
  await fire($("#approval-messages-people-said").querySelector("button"), "click");
  await tick();
  assert.match(said(), /^CODEOWNERS: 2 confirmed/);

  // The list: who isn't confirmed first, then those of this host alone, and the teams, as text.
  await fire($("#approval-messages-people"), "click");
  assert.ok($("#approval-people-dialog").open);
  assert.equal(document.activeElement, act("confirm:cy"));
  assert.match(words(box), /Not confirmed cy Confirm… Confirmed on github\.com ana : <img src=x onerror=alert\(1\)>, ana@acme\.example Edit… Remove… ben : Ben, no address Edit… Remove…/);
  assert.match(words(box), /Teams are only named, as their members aren't looked up: @acme\/core\.$/);
  assert.equal(box.querySelectorAll("img").length, 0);
  assert.equal(act("edit:away"), null);

  // Confirm… fills in the login; what is missing is said, and what is typed isn't lost unasked.
  await fire(act("confirm:cy"), "click");
  assert.equal($("#approval-person-login").value, "cy");
  assert.equal(document.activeElement.id, "approval-person-name");
  await submit();
  assert.match(problem("approval-person-name"), /give the person's name/);
  await type("approval-person-name", "Cy Young");
  fire(act("edit:ana"), "click");
  await tick();
  assert.match((await confirmed(false)).title, /^Discard/);
  assert.equal($("#approval-person-name").value, "Cy Young");

  // A refusal is at its field. Then it asks in the agent's words, on Cancel, and saves just that.
  await type("approval-person-address", "cy@other.example");
  const outside = "cy@other.example isn't the address of a member";
  answers.set(PUT, refuse(outside, { body: { error: outside, field: "address" } }));
  await submit();
  assert.equal(words($("#approval-people-error")), outside);
  assert.equal(document.activeElement.id, "approval-person-address");
  await type("approval-person-address", "cy@acme.example");
  assert.equal(words($("#approval-people-error")), "");
  const cy = { host: "github.com", login: "cy", name: "Cy Young", address: "cy@acme.example", mentioned: true, why_not: null };
  const agree = ["cy on github.com is Cy Young, with the address cy@acme.example: Cy Young in your organization's directory."];
  answers.set(PUT, () => cy);
  asksFirst(PUT, () => agree);
  requests.length = 0;
  await submit();
  const no = await confirmed(false);
  assert.deepEqual([no.title, no.body, no.ok, no.focus], ["Is cy Cy Young?", agree[0], "Confirm cy", "confirm-cancel"]);
  assert.equal(sent(PUT).length, 1);
  assert.equal($("#approval-person-name").value, "Cy Young");
  await submit();
  answers.set(READ, people({ people: [ana, ben, cy, away], owners: owners({ confirmed: 3, unconfirmed: [] }) }));
  await confirmed(true);
  const given = { host: "github.com", login: "cy", name: "Cy Young", address: "cy@acme.example" };
  assert.deepEqual(sent(PUT).slice(1).map((r) => r.body), [given, { ...given, agreed: agree }]);
  assert.equal(act("confirm:cy"), null);
  assert.equal(document.activeElement, act("edit:cy"));
  assert.equal($("#approval-person-login").value, "");
  assert.match(said(), /3 confirmed, 1 of them without an address, 0 not confirmed/);

  // Remove… asks first, on Cancel, says that it runs, and the person is gone.
  const REMOVE = "DELETE /api/approval-messages/people?host=github.com&login=ben";
  fire(act("remove:ben"), "click");
  await tick();
  const removal = await confirmed(false);
  assert.equal(removal.focus, "confirm-cancel");
  assert.match(removal.body, /Their address is deleted, also from the settings history/);
  assert.deepEqual(sent(REMOVE), []);
  answers.set(REMOVE, refuse("the file is locked"));
  fire(act("remove:ben"), "click");
  await tick();
  await confirmed(true);
  assert.equal(words($("#approval-people-error")), "the file is locked");
  const removing = later();
  answers.set(REMOVE, removing.answer);
  act("remove:ben").focus();
  fire(act("remove:ben"), "click");
  await tick();
  await confirmed(true);
  assert.equal(words(act("remove:ben")), "Removing…");
  answers.set(READ, people({ people: [ana, cy, away], owners: owners({ unconfirmed: ["ben"], without_address: [] }) }));
  removing.give({ removed: { host: "github.com", login: "ben", name: "Ben" } });
  await tick();
  assert.equal(act("edit:ben"), null);
  assert.ok(act("confirm:ben"));

  // Closed, the focus goes back to what opened it, and nothing of the settings was saved.
  await fire($("#approval-people-cancel"), "click");
  assert.ok(!$("#approval-people-dialog").open && $("#approval-messages-dialog").open);
  assert.equal(document.activeElement.id, "approval-messages-people");
  assert.deepEqual(sent("PUT /api/approval-messages"), []);
}

const CASES = {
  reminder: reminderCases, people: peopleCases, "reminder-card": () => cardCases({ reminded: true }),
  ask: askCases, "ask-ends": askEndsCases, "ask-menu": askMenuCases,
  mail: mailCases, "mail-card": () => cardCases({ mailed: true }),
  rows: rowsCases, dialog: dialogCases, confirms: confirmsCases, history: historyCases, live: liveCases,
  "test-message": testMessageCases, "channel-check": channelCheckCases, card: cardCases,
};
CASES[part]().then(() => console.log(`ok: ${part}`), (err) => {
  console.error(err);
  process.exitCode = 1;
});
