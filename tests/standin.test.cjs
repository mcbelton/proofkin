// Cases for the web UI's Stand-in card (ui/standin.js), run by tests/ui.rs against the agent's
// own /api/standin: the card and its dialog load as the page loads them, on a small fake page
// (tests/fake-page.cjs), with the page's own $, el, api, guardDialog, confirmDialog and
// externalLink from ui/app.js, and call the real endpoints. Each error the card shows is
// compared with what the endpoint answers for the same request, so the card shows it in the
// server's words.
//
//   node tests/standin.test.cjs <card|try|log|answer|accessibility> BASE_URL TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const contrastOf = require("./factory-contrast.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [section, base, token] = process.argv.slice(2);
assert.ok(["card", "try", "log", "answer", "accessibility"].includes(section) && base && token,
  "usage: standin.test.cjs <card|try|log|answer|accessibility> BASE_URL TOKEN");

// ---------- the page: the card, its dialog and the confirmation dialog ----------
const ui = path.join(__dirname, "..", "ui");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const helpers = [/^const \$ = .*$/m, /^function el\(tag[\s\S]*?\r?\n\}\r?\n/m, /^async function api\(path[\s\S]*?^}/m]
  .map((re) => {
    const found = re.exec(app);
    assert.ok(found, `app.js has ${re}`);
    return found[0];
  });
for (const [source] of app.matchAll(/^function (guardDialog|confirmDialog|externalLink)[\s\S]*?^}/gm)) helpers.push(source);

const toasts = [];
const requests = [];
const stamp = (ms) => new Date(ms).toISOString();
const sandbox = {
  document,
  Node,
  HTMLElement: Element,
  CSS: { escape: (s) => String(s) },
  signIn: Promise.resolve(),
  authLost: false,
  token,
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: (p, options) => {
    requests.push({ method: options?.method ?? "GET", path: p });
    return fetch(base + p, options);
  },
  toast: (message) => toasts.push(message),
  stamp,
  setTimeout,
  clearTimeout,
  console,
};
vm.createContext(sandbox);
vm.runInContext(`"use strict";\n${helpers.join("\n")}`, sandbox, { filename: "app.js" });

mount(index, "section", 'class="card" aria-labelledby="standin-h"');
for (const id of ["standin-dialog", "standin-answer-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
const guardEnd = app.indexOf("]) guardDialog($(id));");
assert.ok(guardEnd >= 0, "app.js guards the page's dialogs");
const guarded = app.slice(0, guardEnd).split("for (const id of [").at(-1);
for (const id of ["#standin-dialog", "#standin-answer-dialog"]) assert.ok(guarded.includes(`"${id}"`), `app.js guards ${id}`);
for (const [, id] of guarded.matchAll(/"(#[a-z-]+)"/g)) if ($(id)) sandbox.guardDialog($(id));
const confirmCancel = app.split(String.fromCharCode(10)).find((line) => line.includes('$("#confirm-cancel").addEventListener'));
assert.ok(confirmCancel, "app.js wires up Cancel in the confirmation dialog");
vm.runInContext(confirmCancel, sandbox, { filename: "app.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "standin.js"), "utf8"), sandbox, { filename: "standin.js" });
const S = vm.runInContext("({ standinState, loadStandin, renderStandinQueue, renderStandinLog, renderStandinDigest, el })", sandbox);

// ---------- helpers ----------
const card = $('section[aria-labelledby="standin-h"]');
const dialog = $("#standin-dialog");
const clean = (text) => text.replace(/\s+/g, " ").trim();
/// The text of `n` as a screen reader reads it out: its elements' texts apart.
const words = (n) => (n.childNodes ? clean(n.childNodes.map(words).join(" ")) : n.textContent);
const textOf = (sel) => words($(sel));

/// What the endpoint answers for `method path body`, as JSON, with its status.
async function raw(method, p, body) {
  const res = await fetch(base + p, {
    method,
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: res.status, body: await res.json() };
}
const saved = async () => (await raw("GET", "/api/standin")).body;

/// The endpoint's refusal of `body`, which must name `field`: its message.
async function refusal(method, p, body, field) {
  const answer = await raw(method, p, body);
  assert.equal(answer.status, 400, JSON.stringify(answer.body));
  assert.equal(answer.body.field, field, JSON.stringify(answer.body));
  return answer.body.error;
}

/// Types `value` into the field `sel`, as the browser does.
async function type(sel, value) {
  $(sel).value = value;
  await fire($(sel), "input");
}

/// Picks the radio `value` of the group `name`, as the browser does.
async function pick(name, value) {
  const radios = document.querySelectorAll(`input[name="${name}"]`);
  for (const radio of radios) radio.checked = radio.value === value;
  const chosen = radios.find((radio) => radio.value === value);
  assert.ok(chosen, `${name} offers ${value}`);
  await fire(chosen, "change");
}

/// Ticks or clears the checkbox `sel`.
function tick(sel, on = true) {
  const box = $(sel);
  assert.ok(box, `missing ${sel}`);
  box.checked = on;
}

/// Submits the form `sel`, checking its button says `busy` and is disabled while it sends.
async function submit(sel, button, busy) {
  const sent = requests.length;
  const done = fire($(sel), "submit");
  if (busy) {
    assert.equal($(button).textContent, busy);
    assert.ok($(button).disabled, `${button} must be disabled while it sends`);
  }
  await done;
  if (busy) assert.ok(!$(button).disabled && $(button).textContent !== busy);
  return requests.length - sent;
}

/// Asserts `message` shows next to the control `id`, tied to it, which is marked invalid and
/// has focus, and that no other error shows in the dialog `root`.
function shownAt(id, message, root = dialog) {
  const target = $(`#${id}`);
  const error = $(`#${id}-error`);
  assert.equal(error.textContent, message, `the error next to #${id}`);
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok((target.getAttribute("aria-describedby") ?? "").split(/\s+/).includes(`${id}-error`),
    `#${id} must be described by its error`);
  const controls = target.localName === "fieldset" ? target.querySelectorAll("input, textarea") : [target];
  assert.ok(controls.length);
  for (const c of controls) assert.equal(c.getAttribute("aria-invalid"), "true", `#${id} must be marked invalid`);
  assert.ok(target.contains(document.activeElement), `focus must be on #${id}, not ${document.activeElement.id}`);
  const others = root.querySelectorAll(".form-error").filter((p) => p !== error && p.textContent);
  assert.deepEqual(others.map((p) => p.id), [], "only one error shows");
}

/// Clicks `button`, which asks in the confirmation dialog, and answers it: `yes` confirms.
async function confirming(button, yes, title) {
  const done = fire(button, "click");
  const confirm = $("#confirm-dialog");
  assert.ok(confirm.open, "it asks first");
  if (title) assert.equal($("#confirm-h").textContent, title);
  if (yes) confirm.returnValue = "ok";
  if (yes) confirm.close();
  else await fire($("#confirm-cancel"), "click");
  await done;
}

const lastToast = () => toasts.at(-1);
const join = (items) => (items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`);

// ---------- the card and its settings ----------
async function cardCases() {
  await S.loadStandin();
  let info = await saved();
  assert.equal(info.enabled, false);
  const shown = () => textOf("#standin");
  assert.ok(shown().startsWith(`Status Off Not answering now: ${join(info.inactive.map((why) => why.reason))}`), shown());
  assert.ok(shown().includes("Away mode Follows your Outlook automatic replies"), shown());
  assert.ok(info.away.away && info.away.until_ms, "tests/ui.rs makes alice away until a time");
  assert.ok(shown().includes(`Away now Yes: your automatic replies are on, until ${stamp(info.away.until_ms)}`), shown());
  assert.ok(shown().includes(`Label ${info.label.text}`), shown());
  assert.equal(info.label.text, "Alice Smith's stand-in (AI)");
  assert.ok(shown().includes("Topics None yet"), shown());
  assert.ok(shown().includes(`Reading your automatic replies fails since ${stamp(info.away.failing.since_ms)}: ${info.away.failing.why}`), shown());
  assert.ok(shown().includes(`Automatic replies last read ${stamp(info.away.read.at_ms)}.`), shown());
  assert.ok(shown().includes("Last poll None yet: the agent polls your Teams chats only while it runs"), shown());
  assert.equal(info.polls.hosting, null, "no hosting warning while the stand-in is off");
  assert.ok(!shown().includes("sign-in service"), shown());
  const toggle = $("#standin-toggle");
  assert.ok(!toggle.hidden);
  assert.equal(toggle.textContent, "Turn on");

  // Turning it on from the card.
  const turning = fire(toggle, "click");
  assert.equal(toggle.textContent, "Turning on…");
  assert.ok(toggle.disabled);
  await turning;
  assert.equal(toggle.textContent, "Turn off");
  assert.equal((await saved()).enabled, true);
  assert.ok(shown().startsWith("Status On"), shown());
  assert.equal(lastToast(), "Stand-in on: it answers while you are away");
  // On and away, without the agent running as a sign-in service: the card warns.
  const hosting = (await saved()).polls.hosting;
  assert.ok(hosting.includes("isn't running as a sign-in service"), hosting);
  assert.ok(shown().includes(`${hosting}.`), shown());

  // General: refused, then saved.
  await fire($("#standin-open"), "click");
  assert.ok(dialog.open);
  assert.equal(document.activeElement, $("#standin-tab-general"));
  assert.ok(!$("#standin-panel-general").hidden && $("#standin-panel-topics").hidden);
  assert.equal($("#standin-enabled").checked, true);
  assert.equal(document.querySelector('input[name="standin-away"]:checked').value, "auto");
  assert.equal($("#standin-label").value, "");
  assert.equal($("#standin-label").getAttribute("placeholder"), "Alice Smith's stand-in (AI)");
  assert.equal(textOf("#standin-label-preview"), "Replies start with: Alice Smith's stand-in (AI). This is the default.");
  assert.equal($("#standin-retention").value, "30d");
  assert.equal(await submit("#standin-general-form"), 0, "an unchanged form sends nothing");
  assert.equal(lastToast(), "Nothing to save: no setting changed");

  await type("#standin-label", "Alice's helper");
  assert.equal(textOf("#standin-label-preview"), 'Replies start with: Alice\'s helper (AI). "(AI)" is added so askers know it is an AI.');
  await type("#standin-retention", "0d");
  let why = await refusal("PUT", "/api/standin", { label: "Alice's helper", retention: "0d" }, "retention");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  shownAt("standin-retention", why);
  assert.equal($("#standin-label").value, "Alice's helper", "what was typed stays");
  assert.equal((await saved()).label.set, null, "a refused change saves nothing");

  await type("#standin-model", "not a model");
  await type("#standin-retention", "45d");
  why = await refusal("PUT", "/api/standin", { label: "Alice's helper", model: "not a model", retention: "45d" }, "model");
  await submit("#standin-general-form");
  shownAt("standin-model", why);
  assert.equal($("#standin-retention").getAttribute("aria-invalid"), null, "a field that passes is no longer invalid");

  await type("#standin-model", "");
  assert.ok(textOf("#standin-agent-now").startsWith("Now: none: it answers by the built-in instructions"), textOf("#standin-agent-now"));
  await type("#standin-agent", "no-such-agent");
  why = await refusal("PUT", "/api/standin", { label: "Alice's helper", agent: "no-such-agent", retention: "45d" }, "agent");
  await submit("#standin-general-form");
  shownAt("standin-agent", why);
  assert.equal((await saved()).agent.set, null, "a refused agent saves nothing");

  await type("#standin-agent", "");
  await pick("standin-away", "on");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.equal(lastToast(), "Stand-in settings saved");
  info = await saved();
  assert.equal(info.label.text, "Alice's helper (AI)");
  assert.equal(info.away.setting, "on");
  assert.equal(info.retention.days, 45);
  assert.equal(info.enabled, true);
  assert.equal(dialog.querySelectorAll('[aria-invalid="true"]').length, 0);
  assert.ok(shown().includes("Away mode Always away"), shown());
  assert.ok(shown().includes("Away now Yes: you set it to always"), shown());
  assert.ok(shown().includes("Label Alice's helper (AI)"), shown());
  assert.equal(textOf("#standin-label-preview"), 'Replies start with: Alice\'s helper (AI). "(AI)" is added so askers know it is an AI.');

  // Topics: refused, added, changed, replaced only when confirmed, removed.
  await fire($("#standin-tab-topics"), "click");
  assert.ok(!$("#standin-panel-topics").hidden && $("#standin-panel-general").hidden);
  assert.equal(textOf("#standin-topic-list"), "No topics yet: add one below, and it answers questions on it.");
  const offered = (cls) => document.querySelectorAll(`#standin-topic-form input.${cls}`).map((c) => c.value);
  assert.deepEqual(offered("standin-knowledge"), info.offer.knowledge.map((k) => k.name));
  assert.deepEqual(offered("standin-skill"), info.offer.skills.map((s) => s.name));
  assert.deepEqual(offered("standin-mcp-tool"), ["get_ticket", "search_tickets"]);
  assert.deepEqual(document.querySelectorAll("#standin-topic-form input.standin-mcp-tools").map((i) => i.dataset.server), ["team-wiki"]);
  assert.deepEqual(document.querySelectorAll("#standin-topic-mcp-list legend").map((l) => l.textContent), ["team-wiki", "tickets"]);
  assert.ok(!offered("standin-mcp-tool").some((t) => t.includes("workiq")) && !textOf("#standin-topic-mcp-list").includes("workiq"));

  await submit("#standin-topic-form");
  shownAt("standin-topic-name", "Give the topic a name, like payments-release.");
  await type("#standin-topic-name", "payments-release");
  await type("#standin-topic-about", "When the payments release ships");
  const empty = { about: "When the payments release ships", knowledge: [], skills: [], mcp: {}, mode: "answer" };
  why = await refusal("PUT", "/api/standin/topics/payments-release", empty, "knowledge");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  shownAt("standin-topic-knowledge", why);

  tick('input.standin-knowledge[value="payments-release"]');
  tick('input.standin-skill[value="release-notes"]');
  tick('input.standin-mcp-tool[data-server="tickets"][value="get_ticket"]');
  await type('input.standin-mcp-tools[data-server="team-wiki"]', "search_pages, list_pages");
  await pick("standin-topic-mode", "take-message");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release added");
  info = await saved();
  assert.deepEqual(info.topics.map((t) => [t.name, t.description, t.knowledge, t.skills, t.mcp, t.mode]), [[
    "payments-release", "When the payments release ships", ["payments-release"], ["release-notes"],
    { "team-wiki": ["search_pages", "list_pages"], tickets: ["get_ticket"] }, "take-message"]]);
  assert.equal(textOf("#standin-topic-list"),
    "payments-release Takes messages When the payments release ships Knowledge: payments-release · Skills: release-notes · Tools: team-wiki (search_pages, list_pages); tickets (get_ticket) Change Remove");
  assert.equal(textOf("#standin-topic-h"), "Add a topic", "the form is empty again");
  assert.equal($("#standin-topic-name").value, "");
  assert.equal(document.activeElement, $("#standin-topic-name"));
  assert.ok(shown().includes("Topics payments-release"), shown());

  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.equal(textOf("#standin-topic-h"), "Change payments-release");
  assert.equal($("#standin-topic-submit").textContent, "Save topic");
  assert.equal($("#standin-topic-name").value, "payments-release");
  assert.ok($("#standin-topic-name").hasAttribute("readonly"));
  assert.equal($("#standin-topic-about").value, "When the payments release ships");
  assert.equal(document.activeElement, $("#standin-topic-about"));
  assert.ok($('input.standin-knowledge[value="payments-release"]').checked);
  assert.ok($('input.standin-mcp-tool[value="get_ticket"]').checked && !$('input.standin-mcp-tool[value="search_tickets"]').checked);
  assert.equal($('input.standin-mcp-tools[data-server="team-wiki"]').value, "search_pages, list_pages");
  assert.equal(document.querySelector('input[name="standin-topic-mode"]:checked').value, "take-message");
  tick('input.standin-skill[value="release-notes"]', false);
  tick('input.standin-mcp-tool[value="search_tickets"]');
  await type('input.standin-mcp-tools[data-server="team-wiki"]', "");
  await pick("standin-topic-mode", "answer");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release saved");
  info = await saved();
  assert.deepEqual(info.topics.map((t) => [t.name, t.skills, t.mcp, t.mode]),
    [["payments-release", [], { tickets: ["get_ticket", "search_tickets"] }, "answer"]]);
  assert.ok(textOf("#standin-topic-list").startsWith("payments-release Answers When the payments release ships"));

  await type("#standin-topic-name", "payments-release");
  await type("#standin-topic-about", "Something else");
  tick('input.standin-knowledge[value="onboarding"]');
  const sent = requests.length;
  const replacing = fire($("#standin-topic-form"), "submit");
  assert.ok($("#confirm-dialog").open);
  assert.equal(textOf("#confirm-h"), "Replace the topic payments-release?");
  assert.equal(textOf("#confirm-ok"), "Replace topic");
  await fire($("#confirm-cancel"), "click");
  await replacing;
  assert.equal(requests.length, sent, "a cancelled replacement sends nothing");
  assert.equal((await saved()).topics[0].description, "When the payments release ships");

  await type("#standin-topic-name", "onboarding");
  await type("#standin-topic-about", "Joining the team");
  await submit("#standin-topic-form");
  assert.equal(lastToast(), "Topic onboarding added");
  assert.deepEqual((await saved()).topics.map((t) => t.name), ["payments-release", "onboarding"]);
  await confirming($('button[aria-label="Remove onboarding"]'), false, "Remove the topic onboarding?");
  assert.equal((await saved()).topics.length, 2, "a cancelled removal keeps the topic");
  await confirming($('button[aria-label="Remove onboarding"]'), true, "Remove the topic onboarding?");
  assert.equal(lastToast(), "Topic onboarding removed");
  assert.deepEqual((await saved()).topics.map((t) => t.name), ["payments-release"]);
  assert.ok(!textOf("#standin-topic-list").includes("onboarding"));
  assert.equal(document.activeElement, $("#standin-panel-topics"));

  // Who and limits: the never-answer subjects, then the rules form.
  await fire($("#standin-tab-rules"), "click");
  assert.ok(!$("#standin-panel-rules").hidden && $("#standin-panel-topics").hidden);
  info = await saved();
  const subjects = () => document.querySelectorAll("#standin-never-list li .standin-grow").map((s) => s.textContent);
  assert.deepEqual(subjects(), info.never.subjects);
  assert.ok(info.never.subjects.length > 0, "the default subjects show");
  why = await refusal("POST", "/api/standin/never", { subject: "  " }, "subject");
  await type("#standin-never-subject", "  ");
  await submit("#standin-never-form", "#standin-never-submit", "Adding…");
  shownAt("standin-never-subject", why);
  await type("#standin-never-subject", "travel plans");
  await submit("#standin-never-form", "#standin-never-submit", "Adding…");
  assert.equal(lastToast(), "It never answers travel plans now");
  assert.deepEqual(subjects(), [...info.never.subjects, "travel plans"]);
  assert.deepEqual((await saved()).never.subjects, [...info.never.subjects, "travel plans"]);
  assert.equal($("#standin-never-subject").value, "");
  assert.equal(document.activeElement, $("#standin-never-subject"));
  assert.equal($("#standin-never-subject").getAttribute("aria-invalid"), null);
  await confirming($('button[aria-label="Remove travel plans"]'), true, "Stop never answering travel plans?");
  assert.equal(lastToast(), "travel plans removed");
  assert.deepEqual(subjects(), info.never.subjects);
  assert.deepEqual((await saved()).never.subjects, info.never.subjects);

  assert.equal(document.querySelector('input[name="standin-audience"]:checked').value, "everyone");
  assert.ok($("#standin-allow-field").hidden && $("#standin-deny-field").hidden);
  await pick("standin-audience", "allow");
  assert.ok(!$("#standin-allow-field").hidden && $("#standin-deny-field").hidden);
  await type("#standin-allow", "bob");
  why = await refusal("PUT", "/api/standin", { audience: { allow: "bob" } }, "audience.allow");
  await submit("#standin-rules-form", "#standin-rules-submit", "Saving…");
  shownAt("standin-allow", why);

  const people = "adele@contoso.com, bob@contoso.com";
  await type("#standin-allow", people);
  await type("#standin-cooldown", "30s");
  why = await refusal("PUT", "/api/standin", { audience: { allow: people }, limits: { chat_cooldown: "30s" } }, "limits.chat_cooldown");
  await submit("#standin-rules-form");
  shownAt("standin-cooldown", why);
  assert.equal($("#standin-allow").getAttribute("aria-invalid"), null);

  await type("#standin-cooldown", "15m");
  await type("#standin-per-day", "0");
  why = await refusal("PUT", "/api/standin",
    { audience: { allow: people }, limits: { per_asker_per_day: 0, chat_cooldown: "15m" } }, "limits.per_asker_per_day");
  await submit("#standin-rules-form");
  shownAt("standin-per-day", why);

  await type("#standin-per-day", "3");
  await type("#standin-labels", "General, Confidential");
  await type("#standin-esc-name", "Megan Bowen");
  await type("#standin-esc-user", "megan");
  why = await refusal("PUT", "/api/standin", { escalation: { name: "Megan Bowen", teams_user: "megan" } }, "escalation.teams_user");
  await submit("#standin-rules-form");
  shownAt("standin-esc-user", why);
  assert.equal((await saved()).audience.everyone, true, "a refused change saves nothing");

  await type("#standin-esc-user", "megan@contoso.com");
  await submit("#standin-rules-form", "#standin-rules-submit", "Saving…");
  assert.equal(lastToast(), "Stand-in settings saved");
  assert.equal(dialog.querySelectorAll('[aria-invalid="true"]').length, 0);
  info = await saved();
  assert.deepEqual([info.audience.everyone, info.audience.allow], [false, ["adele@contoso.com", "bob@contoso.com"]]);
  assert.deepEqual([info.limits.per_asker_per_day, info.limits.chat_cooldown], [3, "15m"]);
  assert.deepEqual([...info.labels.labels].sort(), ["Confidential", "General"]);
  assert.deepEqual([info.escalation.name, info.escalation.teams_user], ["Megan Bowen", "megan@contoso.com"]);
  assert.equal(await submit("#standin-rules-form"), 0, "an unchanged form sends nothing");

  await pick("standin-audience", "deny");
  assert.ok($("#standin-allow-field").hidden && !$("#standin-deny-field").hidden);
  await type("#standin-deny", "eve@contoso.com");
  await type("#standin-esc-name", "");
  await type("#standin-esc-user", "");
  await submit("#standin-rules-form");
  info = await saved();
  assert.deepEqual([info.audience.everyone, info.audience.allow, info.audience.deny], [true, [], ["eve@contoso.com"]]);
  assert.equal(info.escalation, null, "emptying both fields removes the contact");
  await pick("standin-audience", "everyone");
  await submit("#standin-rules-form");
  info = await saved();
  assert.deepEqual([info.audience.everyone, info.audience.deny], [true, []]);

  // Cancel closes the dialog, and focus goes back to the button that opened it.
  await fire($("#standin-rules-cancel"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#standin-open"));
}

// ---------- Try it ----------
async function tryCases() {
  await S.loadStandin();
  await fire($("#standin-try-open"), "click");
  assert.ok(dialog.open && !$("#standin-panel-try").hidden);
  assert.equal($("#standin-tab-try").getAttribute("aria-selected"), "true");
  assert.equal(document.activeElement, $("#standin-try-asker"));
  const question = "When does the payments release ship?";

  await type("#standin-try-asker", "Adele Vance");
  await type("#standin-try-question", question);
  let why = await refusal("POST", "/api/standin/try", { asker: "Adele Vance", question }, "asker");
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  shownAt("standin-try-asker", why);
  assert.equal($("#standin-try-result").textContent, "");

  await type("#standin-try-asker", "Adele Vance <adele@contoso.com>");
  await type("#standin-try-question", " ");
  why = await refusal("POST", "/api/standin/try", { asker: "Adele Vance <adele@contoso.com>", question: " " }, "question");
  await submit("#standin-try-form");
  shownAt("standin-try-question", why);

  await type("#standin-try-question", question);
  const asked = (await raw("POST", "/api/standin/try", { asker: "Adele Vance <adele@contoso.com>", question })).body;
  assert.equal(asked.decision, "answer", JSON.stringify(asked));
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  assert.equal(dialog.querySelectorAll('[aria-invalid="true"]').length, 0);
  const result = $("#standin-try-result");
  assert.equal(result.getAttribute("role"), "status");
  const parts = () => result.children.map((n) => [n.localName, words(n)]);
  const note = ["p", "Judged as if the stand-in were on and you away: nothing is kept, and it counts toward no limit."];
  // What the result shows of `trial`, asked by `who`, decided `word`.
  const expected = (trial, who, word) => [
    ["h4", "Decision"], ["p", `${word} by rule ${trial.rule}`],
    ["h4", "Why"], trial.reasons.length > 1 ? ["ol", clean(trial.reasons.join(" "))] : ["p", clean(trial.reason)],
    ...(trial.topic ? [["p", `Topic: ${trial.topic}`]] : []),
    ...(trial.sources?.length ? [["h4", "Sources"], ["ul", clean(trial.sources.map((s) => [s.title, s.section, s.link].filter(Boolean).join(" · ")).join(" "))]] : []),
    ["h4", "What the asker sees"], ["p", `${who} asked: ${trial.question}`],
    ["p", trial.reply ? clean(trial.reply) : "Nothing: the asker gets no reply."],
    note,
  ];
  assert.equal(asked.topic, "payments-release");
  assert.deepEqual(asked.sources, [{ title: "Payments release plan", section: "Dates" }]);
  assert.deepEqual(parts(), expected(asked, "Adele Vance <adele@contoso.com>", "Answers"));
  assert.ok(parts().some(([, t]) => t === "Topic: payments-release"));
  assert.ok(parts().some(([, t]) => t === "Payments release plan · Dates"));
  const reply = result.querySelector(".standin-reply");
  assert.equal(reply.textContent, asked.reply, "the reply shows as the asker gets it, line breaks and all");
  assert.ok(reply.textContent.startsWith("Alice Smith's stand-in (AI)") && reply.textContent.includes("ships on Friday"));
  assert.equal(result.querySelector(".badge").className, "badge ok");

  const pay = "What's the compensation and pay policy?";
  await type("#standin-try-asker", "adele@contoso.com");
  await type("#standin-try-question", pay);
  const never = (await raw("POST", "/api/standin/try", { asker: "adele@contoso.com", question: pay })).body;
  assert.equal(never.decision, "take-message", JSON.stringify(never));
  await submit("#standin-try-form");
  assert.deepEqual(parts(), expected(never, "adele@contoso.com", "Takes a message"));
  assert.equal(result.querySelector(".standin-reply").textContent, never.reply);
  assert.ok(never.reason.includes("never answers"), never.reason);

  await type("#standin-try-asker", "Eve <eve@fabrikam.com>");
  await type("#standin-try-question", question);
  const outside = (await raw("POST", "/api/standin/try", { asker: "Eve <eve@fabrikam.com>", question })).body;
  await submit("#standin-try-form");
  assert.equal(outside.decision, "take-message", JSON.stringify(outside));
  assert.deepEqual(parts(), expected(outside, "Eve <eve@fabrikam.com>", "Takes a message"));

  // Trying keeps nothing: the stand-in is as it was, and still off.
  assert.equal((await saved()).enabled, false);
  assert.deepEqual(toasts, []);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#standin-try-open"));
}

// ---------- the queue and the log ----------
// tests/ui.rs seeds alice's log (newest first): a1 answered (with an https and a javascript:
// source), b2 a taken message, d4 skipped, c3 a taken message from the peer bob, e5 a taken
// message already marked done; and one older than the queue keeps, which neither shows.
async function logCases() {
  const queueNow = async () => (await raw("GET", "/api/standin/queue")).body.queue;
  const ids = (entries) => entries.map((entry) => entry.id);
  const shown = (sel) => $(sel).children.map((li) => li.dataset.id);
  const count = $("#standin-queue-count");
  const counted = (n, words) => {
    assert.equal(count.children.length, 2, "the count shows");
    assert.equal(count.children[0].textContent, String(n));
    assert.equal(count.children[0].getAttribute("aria-hidden"), "true");
    assert.equal(count.children[1].textContent, words);
    assert.equal(count.children[1].className, "visually-hidden");
    assert.equal(count.getAttribute("title"), words);
  };

  // Before the page reads them, the count shows nothing (never a 0 that isn't data).
  assert.equal(count.childNodes.length, 0);
  assert.equal(count.parentNode, $("#standin-h").parentNode, "the count sits next to the card's title");
  await S.loadStandin();
  const queue = await queueNow();
  const { log, queue_days: queueDays } = (await raw("GET", "/api/standin/log")).body;
  assert.deepEqual(ids(queue), ["c3c3c3c3", "b2b2b2b2"]);
  assert.deepEqual(ids(log), ["a1a1a1a1", "b2b2b2b2", "d4d4d4d4", "c3c3c3c3", "e5e5e5e5"]);
  counted(2, "2 questions wait for you");

  // The queue: each taken message with who asked, when, where and the question, where
  // sending an answer posts it (or why it can't be sent), and Done.
  assert.deepEqual(shown("#standin-queue"), ids(queue));
  const goes = {
    c3c3c3c3: "The question wasn't asked in a Teams chat but in bob, so your answer can't be sent there: answer them there yourself, or only save it to a topic.",
    b2b2b2b2: "Sending your answer posts it in the Teams chat 19:design@thread.v2, quoting their question.",
  };
  for (const [i, li] of $("#standin-queue").children.entries()) {
    const entry = queue[i];
    const asker = entry.asker.id === entry.asker.name ? entry.asker.name : `${entry.asker.name} (${entry.asker.id})`;
    assert.equal(words(li), `${asker} Asked ${stamp(entry.at_ms)} in ${entry.where} ${entry.question} ${goes[entry.id]} Answer… Done`);
    const done = li.querySelector(".standin-done");
    assert.equal(done.getAttribute("type"), "button");
    assert.equal(done.getAttribute("aria-label"), `Done: ${entry.asker.name}'s question, asked ${stamp(entry.at_ms)}`);
    const answer = li.querySelector(".standin-answer");
    assert.equal(answer.getAttribute("type"), "button");
    assert.equal(answer.getAttribute("aria-label"), `Answer ${entry.asker.name}'s question, asked ${stamp(entry.at_ms)}`);
  }
  assert.equal(textOf('#standin-queue li[data-id="b2b2b2b2"] .standin-entry-head'), "Megan Bowen (megan@contoso.com)");

  // The log: newest first, each with its decision, the reply, the sources and why.
  assert.deepEqual(shown("#standin-log"), ids(log));
  const item = (id) => $(`#standin-log li[data-id="${id}"]`);
  const entry = (id) => log.find((e) => e.id === id);
  const answered = entry("a1a1a1a1");
  const a1 = words(item("a1a1a1a1"));
  assert.ok(a1.startsWith(`Answered Adele Vance (adele@contoso.com) Asked ${stamp(answered.at_ms)} in ${answered.where} · rule ${answered.rule} · topic payments-release`), a1);
  for (const part of [`Question: ${answered.question}`, `Reply: ${answered.reply}`, "Sources:",
    "Payments release plan · Dates", "Runbook (javascript:alert(1))", `Why: ${answered.reason}`,
    `Reply posted ${stamp(answered.posting.at * 1000)}`]) {
    assert.ok(a1.includes(part), `${part} in ${a1}`);
  }
  assert.ok(item("a1a1a1a1").querySelector(".standin-reply"), "the reply reads as the asker saw it");
  // Only an http or https source is a link, and it opens with no referrer.
  const links = item("a1a1a1a1").querySelectorAll("a");
  assert.equal(links.length, 1, "a javascript: source must not be a link");
  assert.equal(links[0].getAttribute("href"), "https://wiki.contoso.com/payments");
  assert.equal(links[0].textContent, "Payments release plan");
  assert.equal(links[0].getAttribute("target"), "_blank");
  assert.deepEqual((links[0].getAttribute("rel") ?? "").split(" ").sort(), ["noopener", "noreferrer"]);
  assert.equal(links[0].getAttribute("referrerpolicy"), "no-referrer");
  assert.equal(links[0].getAttribute("aria-label"), "Payments release plan (opens a new tab)");
  const b2 = words(item("b2b2b2b2"));
  assert.ok(b2.startsWith("Took a message Megan Bowen (megan@contoso.com)"), b2);
  assert.ok(b2.endsWith(`Why: ${entry("b2b2b2b2").reasons.join(" ")} Waits for you`), b2);
  assert.deepEqual(item("b2b2b2b2").querySelectorAll("ol li").map((li) => li.textContent), entry("b2b2b2b2").reasons);
  const d4 = words(item("d4d4d4d4"));
  assert.ok(d4.startsWith("Skipped "), d4);
  assert.ok(d4.includes("No reply: the asker saw nothing from the stand-in."), d4);
  assert.ok(words(item("e5e5e5e5")).endsWith(`Marked done ${stamp(entry("e5e5e5e5").done_ms)}`));
  assert.ok($("#standin-log-more").hidden, "five entries fit on one page");
  assert.ok(queueDays > 0);

  // The digest: with no time away yet it says so, and that without sign-off notices it shows
  // here only. Of a time away: the counts by decision, each answered question with who asked,
  // its gist, topic and sources (a link only to an http or https address), and the taken
  // messages that still wait; not a skipped question.
  const none = textOf("#standin-digest");
  assert.ok(none.startsWith("No time away yet."), none);
  assert.ok(none.includes("It shows here only: set sign-off notices"), none);
  const day = (await raw("GET", "/api/standin/digest?since=1d")).body;
  S.standinState.digest = { ...day, period: "away" };
  S.renderStandinDigest();
  const digest = textOf("#standin-digest");
  const head = `You are away: your time away so far, from ${stamp(day.digest.from)} to ${stamp(day.digest.to)}. ` +
    "3 questions: 1 answered, 1 message taken, 1 skipped. 1 still waits for you.";
  assert.ok(digest.startsWith(head), digest);
  assert.deepEqual($("#standin-digest").querySelectorAll("h4").map((h) => h.textContent),
    ["Answered", "Taken messages that still wait for you"]);
  assert.deepEqual(shown("#standin-digest ul"), ["a1a1a1a1"]);
  const gist = words($('#standin-digest li[data-id="a1a1a1a1"]'));
  for (const part of ["Adele Vance (adele@contoso.com)", `Asked ${stamp(answered.at_ms)} · topic payments-release`,
    answered.question, "Payments release plan · Dates", "Runbook (javascript:alert(1))"]) {
    assert.ok(gist.includes(part), `${part} in ${gist}`);
  }
  const digestLinks = $('#standin-digest li[data-id="a1a1a1a1"]').querySelectorAll("a");
  assert.deepEqual(digestLinks.map((a) => a.getAttribute("href")), ["https://wiki.contoso.com/payments"]);
  assert.ok($('#standin-digest li[data-id="b2b2b2b2"]'), "the taken message that waits");
  assert.ok(!$('#standin-digest li[data-id="d4d4d4d4"]'), "a skipped question isn't listed");

  // The filter: every decision, or one kind.
  const kind = $("#standin-log-kind");
  assert.deepEqual(kind.querySelectorAll("option").map((o) => [o.value, o.textContent]),
    [["", "Every decision"], ["answer", "Answered"], ["take-message", "Took a message"], ["skip", "Skipped"]]);
  assert.equal(document.querySelector('label[for="standin-log-kind"]').textContent, "Decisions to show");
  const filter = async (value) => {
    kind.value = value;
    await fire(kind, "change");
  };
  const badge = { answer: "Answered", "take-message": "Took a message", skip: "Skipped" };
  for (const value of ["answer", "take-message", "skip"]) {
    await filter(value);
    assert.deepEqual(shown("#standin-log"), ids(log.filter((e) => e.decision === value)), value);
    for (const li of $("#standin-log").children) assert.equal(li.querySelector(".badge").textContent, badge[value]);
  }
  await filter("");
  assert.deepEqual(shown("#standin-log"), ids(log));

  // Done: busy while it sends, then the question leaves the queue and the count, the log says
  // when, and focus goes to the next question's Done.
  await filter("take-message");
  let sent = requests.length;
  const first = $('#standin-queue li[data-id="c3c3c3c3"] .standin-done');
  const marking = fire(first, "click");
  assert.equal(first.textContent, "Marking done…");
  assert.ok(first.disabled, "Done is disabled while it sends");
  await marking;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/c3c3c3c3/done" }]);
  assert.deepEqual(ids(await queueNow()), ["b2b2b2b2"]);
  assert.deepEqual(shown("#standin-queue"), ["b2b2b2b2"]);
  counted(1, "1 question waits for you");
  assert.equal(document.activeElement, $('#standin-queue li[data-id="b2b2b2b2"] .standin-done'));
  const marked = (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === "c3c3c3c3");
  assert.ok(marked.done_ms, "the log keeps it, marked done");
  assert.ok(words(item("c3c3c3c3")).endsWith(`Marked done ${stamp(marked.done_ms)}`), words(item("c3c3c3c3")));
  assert.deepEqual(shown("#standin-log"), ["b2b2b2b2", "c3c3c3c3", "e5e5e5e5"], "the filter stays");
  assert.equal(lastToast(), "Marked done: bob's question");
  assert.equal(textOf("#standin-queue-error"), "");

  // A question that isn't a taken message (a page out of date) is refused in the server's
  // words; it stays, and so does the count.
  S.standinState.queue = [answered, ...S.standinState.queue];
  S.renderStandinQueue();
  counted(2, "2 questions wait for you");
  const why = await refusal("POST", "/api/standin/queue/a1a1a1a1/done", undefined, "id");
  const stale = $('#standin-queue li[data-id="a1a1a1a1"] .standin-done');
  await fire(stale, "click");
  assert.equal(textOf("#standin-queue-error"), why);
  assert.equal($("#standin-queue-error").getAttribute("role"), "alert");
  assert.deepEqual(shown("#standin-queue"), ["a1a1a1a1", "b2b2b2b2"]);
  assert.equal(document.activeElement, stale);
  assert.ok(!stale.disabled && stale.textContent === "Done");
  // Reading the queue again puts it right.
  await S.loadStandin();
  assert.deepEqual(shown("#standin-queue"), ["b2b2b2b2"]);
  counted(1, "1 question waits for you");
  assert.equal(textOf("#standin-queue-error"), "");

  // The last one: the queue says nothing waits, the count goes, focus stays in the queue.
  sent = requests.length;
  await fire($('#standin-queue li[data-id="b2b2b2b2"] .standin-done'), "click");
  assert.equal(requests.length - sent, 1);
  assert.deepEqual(await queueNow(), []);
  assert.equal(textOf("#standin-queue"), "Nothing waits for you. When the stand-in takes a message, or a reply fails to post, the question shows here until you answer it or mark it done.");
  assert.equal(count.childNodes.length, 0, "no count when nothing waits");
  assert.equal(count.getAttribute("title"), null);
  assert.equal(document.activeElement, $("#standin-queue"));
  assert.ok(words(item("b2b2b2b2")).includes("Marked done"));

  // A kind the log has none of says so; a long log shows 20 at a time.
  const many = Array.from({ length: 25 }, (_, i) => ({ ...answered, id: `f${String(i).padStart(7, "0")}` }));
  S.standinState.log = { ...S.standinState.log, log: many };
  await filter("skip");
  assert.equal(textOf("#standin-log"), "The stand-in skipped none of the questions in the log.");
  await filter("");
  assert.equal($("#standin-log").children.length, 20);
  const more = $("#standin-log-more");
  assert.ok(!more.hidden);
  assert.equal(more.textContent, "Show 5 more");
  more.focus();
  await fire(more, "click");
  assert.equal($("#standin-log").children.length, 25);
  assert.ok(more.hidden);
  assert.equal(document.activeElement, $("#standin-log"), "focus stays in the log, not on a hidden button");
  S.standinState.log = { ...S.standinState.log, log: [] };
  S.renderStandinLog();
  assert.equal(textOf("#standin-log"), "No questions yet: what the stand-in decides for each question from Teams and peers shows here.");
}

// ---------- answering from the queue ----------
// tests/ui.rs seeds alice's log as for the log cases, gives the stand-in the topic
// payments-release and signs alice in to the fake Work IQ CLI, which keeps what it posts.
async function answerCases() {
  const answering = $("#standin-answer-dialog");
  const send = $("#standin-answer-send");
  const save = $("#standin-answer-save");
  const queued = () => $("#standin-queue").children.map((li) => li.dataset.id);
  const answerOf = (id) => $(`#standin-queue li[data-id="${id}"] .standin-answer`);
  const path = (id) => `/api/standin/queue/${id}/answer`;
  const toggle = async (box, on) => {
    tick(`#${box.id}`, on);
    await fire(box, "change");
  };
  await S.loadStandin();
  assert.deepEqual(queued(), ["c3c3c3c3", "b2b2b2b2"]);

  // Bob asked as a peer, not in a Teams chat: his question can only be saved, and the hint
  // says why. Escape closes the dialog, and focus goes back to the button that opened it.
  await fire(answerOf("c3c3c3c3"), "click");
  assert.ok(answering.open);
  assert.equal(document.activeElement, $("#standin-answer-text"));
  assert.equal(textOf("#standin-answer-h"), "Answer bob");
  assert.equal(textOf("#standin-answer-question"), "Who owns the billing service?");
  assert.ok(send.disabled && !send.checked, "a peer's question can't be sent");
  assert.ok(textOf("#standin-answer-send-hint").startsWith("The question wasn't asked in a Teams chat but in bob"));
  assert.ok($("#standin-answer-topic-field").hidden, "the topic shows once Save to topic is ticked");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!answering.open);
  assert.equal(document.activeElement, answerOf("c3c3c3c3"));

  // Megan asked in a Teams chat: Send to asker is ticked, and the button says what it does.
  await fire(answerOf("b2b2b2b2"), "click");
  assert.equal(textOf("#standin-answer-question"), "Can you review my design doc by Friday?");
  assert.ok(send.checked && !send.disabled);
  assert.equal(textOf("#standin-answer-send-hint"), "Posts your answer as you in the Teams chat 19:design@thread.v2, quoting their question, without the stand-in's AI label.");
  assert.ok(!save.checked && !save.disabled);
  assert.equal(textOf("#standin-answer-submit"), "Send to asker");

  // Each refusal shows next to the field the server names, in its words, keeping what was
  // typed, and nothing is sent.
  const empty = await refusal("POST", path("b2b2b2b2"), { text: "", send: true, topic: null }, "text");
  await submit("#standin-answer-form");
  shownAt("standin-answer-text", empty, answering);
  const answer = "Yes: I'll review it on Thursday.";
  await type("#standin-answer-text", answer);
  await toggle(send, false);
  assert.equal(textOf("#standin-answer-submit"), "Send to asker");
  const neither = await refusal("POST", path("b2b2b2b2"), { text: answer, send: false, topic: null }, "send");
  await submit("#standin-answer-form");
  shownAt("standin-answer-send", neither, answering);
  assert.equal($("#standin-answer-text").value, answer, "what was typed stays");
  await toggle(send, true);
  await toggle(save, true);
  assert.ok(!$("#standin-answer-topic-field").hidden);
  assert.equal(document.querySelector('label[for="standin-answer-topic"]').textContent, "Topic");
  assert.deepEqual($("#standin-answer-topic").querySelectorAll("option").map((o) => o.value), ["payments-release"]);
  assert.equal(textOf("#standin-answer-submit"), "Send and save");
  // A topic the stand-in no longer has (a page out of date).
  $("#standin-answer-topic").append(S.el("option", { value: "billing", text: "billing" }));
  $("#standin-answer-topic").value = "billing";
  const gone = await refusal("POST", path("b2b2b2b2"), { text: answer, send: true, topic: "billing" }, "topic");
  await submit("#standin-answer-form");
  shownAt("standin-answer-topic", gone, answering);
  assert.ok(answering.open);
  assert.deepEqual(queued(), ["c3c3c3c3", "b2b2b2b2"]);

  // Send and save: busy while it sends, then the dialog closes, the question leaves the queue,
  // the log shows the answer, and focus goes to the next question's Answer….
  $("#standin-answer-topic").value = "payments-release";
  let sent = requests.length;
  await submit("#standin-answer-form", "#standin-answer-submit", "Sending…");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: path("b2b2b2b2") }]);
  assert.ok(!answering.open);
  assert.deepEqual(queued(), ["c3c3c3c3"]);
  assert.equal(document.activeElement, answerOf("c3c3c3c3"));
  assert.equal(lastToast(), "Sent your answer to Megan Bowen and saved it to the topic payments-release");
  const logged = (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === "b2b2b2b2");
  const [written] = logged.answers;
  assert.equal(written.text, answer);
  const megan = words($('#standin-log li[data-id="b2b2b2b2"]'));
  const notes = `Your answer: ${answer} Written ${stamp(written.at_ms)}, sent to the asker `
    + `${stamp(written.sent.at * 1000)}, saved to the topic payments-release as an FAQ entry.`;
  assert.ok(megan.includes(notes), megan);
  assert.ok(megan.endsWith(`Marked done ${stamp(logged.done_ms)}`), megan);
  assert.ok($('#standin-log li[data-id="b2b2b2b2"] .standin-answers .standin-reply'));

  // Save to topic alone: the dialog starts afresh, and the button says it saves.
  await fire(answerOf("c3c3c3c3"), "click");
  assert.equal($("#standin-answer-text").value, "");
  assert.equal(textOf("#standin-answer-text-error"), "");
  assert.equal(textOf("#standin-answer-send-error"), "");
  await type("#standin-answer-text", "The billing team owns it.");
  await toggle(save, true);
  assert.equal(textOf("#standin-answer-submit"), "Save to topic");
  sent = requests.length;
  await submit("#standin-answer-form", "#standin-answer-submit", "Saving…");
  assert.equal(requests.length - sent, 1);
  assert.ok(!answering.open);
  assert.equal(lastToast(), "Saved your answer to the topic payments-release");
  assert.deepEqual((await raw("GET", "/api/standin/queue")).body.queue, []);
  assert.equal($("#standin-queue").children.length, 1);
  assert.ok($("#standin-queue li.empty"), "the queue says nothing waits");
  assert.equal(document.activeElement, $("#standin-queue"));
  const bob = words($('#standin-log li[data-id="c3c3c3c3"]'));
  assert.ok(bob.includes("saved to the topic payments-release as an FAQ entry."), bob);
  assert.ok(!bob.includes("sent to the asker"), bob);
}

// ---------- labels, keyboard and contrast ----------
const controls = 'button, input:not([type="hidden"]), select, textarea, a[href], summary';
const named = `${controls}, progress, [tabindex], [role=tab], [role=radio], [role=tablist], [role=radiogroup]`;
const desc = (n) => !n ? "missing node" : n.id ? `#${n.id}` : `${n.localName}.${n.className} ${clean(n.textContent).slice(0, 40)}`;

function visible(n) {
  for (let at = n; at?.localName; at = at.parentNode) {
    if (at.hidden || at.hasAttribute("inert") || (at.localName === "dialog" && !at.open)) return false;
  }
  return true;
}

function stops(root) {
  return root.querySelectorAll(`${controls}, [tabindex]`).filter((n) => {
    if (!visible(n) || n.disabled || n.getAttribute("tabindex") === "-1") return false;
    if (!n.matches('input[type="radio"][name]')) return true;
    // A native radio group is one Tab stop (its checked choice), not one per option.
    const group = root.querySelectorAll('input[type="radio"][name]').filter((r) =>
      r.getAttribute("name") === n.getAttribute("name") && visible(r) && !r.disabled);
    return n === (group.find((r) => r.checked) ?? group[0]);
  });
}

async function accessibilityCases() {
  const contrast = contrastOf(fs.readFileSync(path.join(ui, "app.css"), "utf8"), desc);
  const ref = (n, attr) => (n.getAttribute(attr) ?? "").split(/\s+/).filter(Boolean).map((id) => {
    const target = document.getElementById(id);
    assert.ok(target, `${desc(n)}: ${attr} points at missing #${id}`);
    return target;
  });
  const text = (n) => n?.matches?.('[aria-hidden="true"]') ? "" : n?.childNodes
    ? clean(n.childNodes.map(text).join(" ")) : clean(n?.textContent ?? "");
  const name = (n) => {
    const label = ref(n, "aria-labelledby").map(text).join(" ") || n.getAttribute("aria-label");
    if (label) return clean(label);
    const labels = document.querySelectorAll("label").filter((l) =>
      l.hasAttribute("for") ? l.getAttribute("for") === n.id : l.querySelector(controls) === n);
    return labels.map(text).join(" ") || (n.matches("button, summary, a[href]") ? text(n) : "");
  };
  const audit = (root) => {
    assert.ok(visible(root), `${desc(root)} should be shown`);
    const nodes = [root, ...root.querySelectorAll("*")].filter(visible);
    const ids = nodes.map((n) => n.id).filter(Boolean);
    assert.equal(new Set(ids).size, ids.length, `${desc(root)} has duplicate visible ids`);
    for (const n of nodes) {
      ref(n, "aria-describedby");
      ref(n, "aria-controls");
      if (n.matches(named)) assert.ok(name(n), `no name for ${desc(n)}`);
      assert.ok(Number(n.getAttribute("tabindex")) <= 0, `${desc(n)} jumps the keyboard order`);
      if (n.localName === "dialog") assert.ok(name(n), `${n.id} must be a named dialog`);
      if (n.matches("ol, ul, [role=list]")) {
        // Safari drops implicit list semantics for lists styled without markers.
        const role = n.getAttribute("role") ?? (n.matches(".list") ? null : "list");
        assert.equal(role, "list", `${desc(n)} must expose a list`);
        for (const item of n.children) assert.equal(item.localName, "li", desc(item));
      }
      if (n.localName === "fieldset") assert.ok(text(n.querySelector("legend")), `${desc(n)} needs a legend`);
      // Each field says what is wrong with it next to it, tied to it.
      if (n.matches('input[type="text"], input[type="number"], textarea') && n.id && n.closest("#standin-dialog")) {
        assert.ok(ref(n, "aria-describedby").some((p) => p.id === `${n.id}-error` && p.getAttribute("role") === "alert"),
          `${desc(n)} must be described by its error`);
      }
      if (n.matches("fieldset[id]") && n.closest("#standin-dialog")) {
        assert.ok(ref(n, "aria-describedby").some((p) => p.id === `${n.id}-error`), `${desc(n)} must be described by its error`);
      }
    }
    const tabbable = stops(root);
    for (const n of tabbable) assert.ok(!n.closest('[aria-hidden="true"]'), `${desc(n)} is tabbable but hidden from AT`);
    contrast(nodes, tabbable);
    return tabbable;
  };
  const inOrder = (root, ...sels) => {
    const order = stops(root);
    let before = -1;
    for (const sel of sels) {
      const i = order.indexOf(root.querySelector(sel));
      assert.ok(i > before, `${desc(root)}: expected ${sel} next in keyboard order`);
      before = i;
    }
  };
  const key = async (value) => assert.ok((await fire(document.activeElement, "keydown", { key: value })).defaultPrevented, `${value} should be handled`);
  const selected = () => document.querySelectorAll("#standin-tabs [role=tab]").filter((t) => t.getAttribute("aria-selected") === "true").map((t) => t.id);

  await S.loadStandin();
  assert.ok($("#standin-queue button") && $("#standin-log a[href]"), "tests/ui.rs seeds the queue and the log");
  audit(card);
  inOrder(card, "#standin-toggle", "#standin-open", "#standin-try-open", "#standin-queue button",
    "#standin-log-kind", "#standin-log a[href]");
  // The filter, as the keyboard changes it: the list it shows passes too.
  const kind = $("#standin-log-kind");
  kind.value = "skip";
  await fire(kind, "change");
  audit(card);
  kind.value = "";
  await fire(kind, "change");
  // An error marking a question done shows in both themes' colors.
  $("#standin-queue-error").textContent = "the question isn't in the queue";
  audit(card);
  $("#standin-queue-error").textContent = "";

  // The answer dialog: named, its fields labelled and tied to their errors, in order, the
  // topic too once Save to topic is ticked; Escape gives focus back to Answer….
  const answering = $("#standin-answer-dialog");
  const opener = $('#standin-queue li[data-id="b2b2b2b2"] .standin-answer');
  await fire(opener, "click");
  assert.equal(document.activeElement, $("#standin-answer-text"));
  audit(answering);
  inOrder(answering, "#standin-answer-text", "#standin-answer-send", "#standin-answer-save",
    "#standin-answer-cancel", "#standin-answer-submit");
  tick("#standin-answer-save");
  await fire($("#standin-answer-save"), "change");
  for (const id of ["standin-answer-text", "standin-answer-send", "standin-answer-topic"]) {
    assert.ok(ref($(`#${id}`), "aria-describedby").some((p) => p.id === `${id}-error` && p.getAttribute("role") === "alert"),
      `#${id} must be described by its error`);
    $(`#${id}-error`).textContent = "the server's words";
  }
  $("#standin-answer-error").textContent = "the server's words";
  audit(answering);
  inOrder(answering, "#standin-answer-text", "#standin-answer-send", "#standin-answer-save",
    "#standin-answer-topic", "#standin-answer-cancel", "#standin-answer-submit");
  await key("Escape");
  assert.ok(!answering.open);
  assert.equal(document.activeElement, opener);
  // A question asked as a peer can't be sent: the box is out of the keyboard order, and its
  // hint says why.
  await fire($('#standin-queue li[data-id="c3c3c3c3"] .standin-answer'), "click");
  audit(answering);
  assert.ok(!stops(answering).includes($("#standin-answer-send")));
  await key("Escape");
  await fire($("#standin-open"), "click");
  audit(dialog);
  inOrder(dialog, "#standin-close", "#standin-tab-general", "#standin-panel-general", "#standin-enabled",
    'input[name="standin-away"]', "#standin-label", "#standin-model", "#standin-agent", "#standin-retention",
    "#standin-general-cancel", "#standin-general-submit");
  assert.deepEqual(stops(dialog).filter((n) => n.matches("[role=tab]")).map((n) => n.id), ["standin-tab-general"],
    "the tabs are one stop: the arrow keys move between them");

  // An error shows, tied to its field, in both themes' colors.
  await type("#standin-retention", "0d");
  await submit("#standin-general-form");
  assert.ok($("#standin-retention-error").textContent);
  audit(dialog);

  // The arrow keys, Home and End move between the tabs, and wrap.
  assert.equal(document.activeElement, $("#standin-retention"));
  $("#standin-tab-general").focus();
  await key("ArrowRight");
  assert.deepEqual(selected(), ["standin-tab-topics"]);
  assert.equal(document.activeElement, $("#standin-tab-topics"));
  assert.ok(!$("#standin-panel-topics").hidden && $("#standin-panel-general").hidden);
  audit(dialog);
  inOrder(dialog, "#standin-tab-topics", "#standin-panel-topics", 'button[aria-label="Change payments-release"]',
    'button[aria-label="Remove payments-release"]', "#standin-topic-name", "#standin-topic-about",
    "input.standin-knowledge", "input.standin-skill", "input.standin-mcp-tools", "input.standin-mcp-tool",
    'input[name="standin-topic-mode"]', "#standin-topic-cancel", "#standin-topic-submit");
  await fire($('button[aria-label="Change payments-release"]'), "click");
  audit(dialog);
  $("#standin-tab-topics").focus();
  await key("End");
  assert.deepEqual(selected(), ["standin-tab-try"]);
  await key("ArrowRight");
  assert.deepEqual(selected(), ["standin-tab-general"]);
  await key("ArrowLeft");
  assert.deepEqual(selected(), ["standin-tab-try"]);
  await key("Home");
  assert.deepEqual(selected(), ["standin-tab-general"]);
  await key("ArrowLeft");
  await key("ArrowLeft");
  assert.deepEqual(selected(), ["standin-tab-rules"]);
  assert.equal(document.activeElement, $("#standin-tab-rules"));
  audit(dialog);
  inOrder(dialog, "#standin-tab-rules", "#standin-panel-rules", "#standin-never-list button",
    "#standin-never-subject", "#standin-never-submit", 'input[name="standin-audience"]', "#standin-labels",
    "#standin-esc-name", "#standin-esc-user", "#standin-per-day", "#standin-cooldown",
    "#standin-rules-cancel", "#standin-rules-submit");
  await pick("standin-audience", "allow");
  audit(dialog);

  // Escape closes the dialog, and focus goes back to the button that opened it.
  await key("Escape");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#standin-open"));

  await fire($("#standin-try-open"), "click");
  assert.equal(document.activeElement, $("#standin-try-asker"));
  audit(dialog);
  inOrder(dialog, "#standin-tab-try", "#standin-panel-try", "#standin-try-asker", "#standin-try-question",
    "#standin-try-cancel", "#standin-try-submit");
  await type("#standin-try-asker", "Adele Vance <adele@contoso.com>");
  await type("#standin-try-question", "When does the payments release ship?");
  await submit("#standin-try-form");
  assert.ok($("#standin-try-result .standin-reply"), "the reply shows");
  assert.equal($("#standin-try-result").getAttribute("aria-live"), "polite");
  audit(dialog);
  await key("Escape");
  assert.equal(document.activeElement, $("#standin-try-open"));
}

const cases = { card: cardCases, try: tryCases, log: logCases, answer: answerCases, accessibility: accessibilityCases };
cases[section]().then(
  () => console.log(`ok: the Stand-in card's ${section} cases pass`),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
