// Cases for the web UI's Stand-in card (ui/standin.js), run by tests/ui.rs against the agent's
// own /api/standin: the card and its dialog load as the page loads them, on a small fake page
// (tests/fake-page.cjs), with the page's own functions from ui/app.js ($, el, api,
// guardDialog, confirmDialog, externalLink...: tests/app-loader.cjs), and call the real
// endpoints. Each error the card shows is
// compared with what the endpoint answers for the same request, so the card shows it in the
// server's words.
//
//   node tests/standin.test.cjs <card|general|general-kept|general-name|skills|try|try-missing|try-place|log|digest|answer|listening|accessibility|confidence|thresholds|label|drafts|marks|sources|writing|practice|going-live|evals|learning|learning-stop|a-topic-is-added-with-no-knowledge-then-given-sources|the-knowledge-field-offers-an-import-named-for-the-topic-when-none-fits|a-knowledge-refusal-shows-the-web-apis-words|a-topic-with-knowledge-keeps-its-card-and-change|questions|formatted|messages|reading|compose|draft-sources> BASE_URL TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const contrastOf = require("./factory-contrast.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const SECTIONS = ["card", "general", "general-kept", "general-name", "skills", "try", "try-missing", "try-place", "log",
  "digest", "answer", "listening", "accessibility", "confidence", "thresholds", "label", "drafts", "marks", "sources", "writing",
  "practice", "going-live", "evals", "learning", "learning-stop", "a-topic-is-added-with-no-knowledge-then-given-sources",
  "the-knowledge-field-offers-an-import-named-for-the-topic-when-none-fits", "a-knowledge-refusal-shows-the-web-apis-words",
  "a-topic-with-knowledge-keeps-its-card-and-change", "questions", "formatted", "messages", "reading", "compose",
  "draft-sources"];
const [section, base, token] = process.argv.slice(2);
assert.ok(SECTIONS.includes(section) && base && token, `usage: standin.test.cjs <${SECTIONS.join("|")}> BASE_URL TOKEN`);

// ---------- the page: the card, its dialog and the confirmation dialog ----------
const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

const toasts = [];
const requests = [];
// What each request sent, as `requests` lists them.
const bodies = [];
// The Idempotency-Key each request sent, if any, as `requests` lists them (#2670).
const keys = [];
/// Whether `button` is held while it sends (#2670): it says so to screen readers and ignores
/// clicks, but isn't disabled, so it keeps its focus.
const held = (button) => button.getAttribute("aria-disabled") === "true" && !button.disabled;
/// Whether `button` can be used: neither disabled nor held.
const free = (button) => !button.disabled && !button.hasAttribute("aria-disabled");
const stamp = (ms) => new Date(ms).toISOString();
const sandbox = Object.assign(loadApp({}), {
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
    bodies.push(options?.body === undefined ? undefined : JSON.parse(options.body));
    keys.push(options?.headers?.["Idempotency-Key"]);
    return fetch(base + p, options);
  },
  toast: (message) => toasts.push(message),
  stamp,
  btoa,
  crypto: globalThis.crypto,
  setTimeout,
  clearTimeout,
  console,
});

mount(index, "section", 'class="card" aria-labelledby="standin-h"');
for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog", "kb-import-dialog"]) {
  mount(index, "dialog", `id="${id}"`, { ready: false });
}
const guardEnd = app.indexOf("]) guardDialog($(id));");
assert.ok(guardEnd >= 0, "app.js guards the page's dialogs");
const guarded = app.slice(0, guardEnd).split("for (const id of [").at(-1);
for (const id of ["#standin-dialog", "#standin-setup-dialog", "#standin-gap-dialog", "#standin-grade-dialog"]) assert.ok(guarded.includes(`"${id}"`), `app.js guards ${id}`);
for (const [, id] of guarded.matchAll(/"(#[a-z-]+)"/g)) if ($(id)) sandbox.guardDialog($(id));
const confirmCancel = app.split(String.fromCharCode(10)).find((line) => line.includes('$("#confirm-cancel").addEventListener'));
assert.ok(confirmCancel, "app.js wires up Cancel in the confirmation dialog");
sandbox.onDialogReady("#confirm-dialog", () => vm.runInContext(confirmCancel, sandbox, { filename: "app.js" }));
// Knowledge › Import from Microsoft 365, which Try it's Why opens: its state.
vm.runInContext(`${statement("let kbImported")}\n${statement("const KB_IMPORT_FIELDS")}`, sandbox, { filename: "app.js" });
// Try it's + menu and the renderer for text from outside load before ui/standin.js.
vm.runInContext(fs.readFileSync(path.join(ui, "menu.js"), "utf8"), sandbox, { filename: "menu.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "markdown.js"), "utf8"), sandbox, { filename: "markdown.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "standin.js"), "utf8"), sandbox, { filename: "standin.js" });
// Set up answering here, which each place's row in Where it listens opens.
vm.runInContext(fs.readFileSync(path.join(ui, "standin-setup.js"), "utf8"), sandbox, { filename: "standin-setup.js" });
const S = vm.runInContext("({ standinState, loadStandin, renderStandinQueue, renderStandinLog, renderStandinDigest, renderStandinListened, renderStandinRead, el })", sandbox);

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

/// Picks the option `value` of the select `sel`, which must offer it, as the browser does.
async function pickFrom(sel, value) {
  assert.ok($(sel).querySelectorAll("option").some((o) => o.value === value), `${sel} offers ${value}`);
  $(sel).value = value;
  await fire($(sel), "change");
}

/// The options of the select `sel`: each one's value and text.
const optionsOf = (sel) => $(sel).querySelectorAll("option").map((o) => [o.value, o.textContent]);

/// Submits the form `sel`, checking its button says `busy` and is held while it sends, then
/// given back (the button itself: a reply's form goes once it is sent).
async function submit(sel, button, busy) {
  const sent = requests.length;
  const pressed = button ? $(button) : null;
  const done = fire($(sel), "submit");
  if (busy) {
    assert.equal(pressed.textContent, busy);
    assert.ok(held(pressed), `${button} must be held, keeping its focus, while it sends`);
  }
  await done;
  if (busy) assert.ok(free(pressed) && pressed.textContent !== busy);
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

async function discardChanges() {
  const confirm = $("#confirm-dialog");
  assert.ok(confirm.open && $("#standin-dialog").open, "it asks before closing");
  assert.equal($("#confirm-h").textContent, "Discard your changes?");
  assert.equal(document.activeElement, $("#confirm-cancel"));
  confirm.returnValue = "ok";
  confirm.close();
  await new Promise((resolve) => setImmediate(resolve));
}

const lastToast = () => toasts.at(-1);

/// The messages Messages lists, as it shows them: each one's ID.
const rows = () => $("#standin-messages").querySelectorAll("li.standin-row").map((li) => li.dataset.id);
/// The row of the message `id` in Messages: the button that shows it.
const rowOf = (id) => $(`#standin-messages .standin-row-open[data-id="${id}"]`);
/// Shows Messages' view `name` (waiting or all), as pressing its button does.
async function view(name) {
  const button = $(`#standin-view-${name}`);
  if (button.getAttribute("aria-pressed") !== "true") await fire(button, "click");
}
/// Shows the message `id` in the reading pane, as clicking its row does: in All messages if
/// the view shown doesn't list it.
async function openMessage(id) {
  if (!rowOf(id)) await view("all");
  assert.ok(rowOf(id), `Messages lists ${id}`);
  await fire(rowOf(id), "click");
}
/// The question `id` that waits for you, as the reading pane shows it, with its buttons.
const waitingIn = (id) => $(`#standin-reader .standin-waiting[data-id="${id}"]`);
/// What the stand-in decided for `id`, as the reading pane shows it.
const loggedIn = (id) => $(`#standin-reader .standin-logged[data-id="${id}"]`);
/// Shows the question `id` that waits for you, and gives its card in the reading pane.
async function waitingCard(id) {
  await openMessage(id);
  assert.ok(waitingIn(id), `${id} waits for you`);
  return waitingIn(id);
}
/// Shows the message `id`, and gives what the stand-in decided for it in the reading pane.
async function loggedCard(id) {
  await openMessage(id);
  assert.ok(loggedIn(id), `the log has ${id}`);
  return loggedIn(id);
}

const join = (items) => (items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`);

// How a score's signals and where a threshold comes from read on the page.
const SIGNAL_NAMES = { routing: "Routing", coverage: "Coverage", grounding: "Grounding", sources: "Sources", history: "History" };
const SET_BY = { topic: "the topic's", place: "the place's", default: "the default" };
/// A signal of a score as the server gives it, in the page's words.
const signalWords = (s) => clean(`${SIGNAL_NAMES[s.signal]} ${s.points} of ${s.weight}: ${s.why}`);
/// The thresholds that applied, as the server gives them, in the page's words.
const appliedWords = (a) =>
  `Post at ${a.post_at} (${SET_BY[a.post_at_from]}), draft at ${a.draft_at} (${SET_BY[a.draft_at_from]}).`;
/// What Try it's result shows of a trial's score (as POST /api/standin/try gives it), after its
/// sources: the score, each signal and the thresholds that applied, then a draft it would hold.
function tryScoreParts(trial) {
  const parts = [];
  if (trial.confidence) {
    parts.push(["h4", "Confidence"], ["p", `Score: ${trial.confidence.score} of 100 (${trial.confidence.level})`],
      ["div", clean(trial.confidence.signals.map(signalWords).join(" "))]);
    if (trial.thresholds) parts.push(["p", appliedWords(trial.thresholds)]);
  }
  if (trial.draft) {
    parts.push(["h4", "Draft for you"],
      ["p", "It would hold this answer under Waiting for you, for you to send, edit or discard, and take a message meanwhile:"],
      ["p", clean(trial.draft.answer)]);
  }
  return parts;
}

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
  assert.ok(held(toggle));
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
  // Its footer (#1849) holds Cancel and Save changes, and says nothing while nothing changed;
  // once a field changes, it says so in words, until the change is saved. Adding a place, in
  // Where it listens, is open while none is listed.
  const footer = $("#standin-general-submit").closest(".form-footer");
  assert.ok(footer && footer.contains($("#standin-general-cancel")) && footer.contains($("#standin-general-unsaved")));
  assert.equal($("#standin-general-unsaved").getAttribute("role"), "status");
  assert.equal(textOf("#standin-general-unsaved"), "");
  assert.ok($("#standin-find-section").open, "adding a place is open while none is listed");

  await type("#standin-label", "Alice's helper");
  assert.equal(textOf("#standin-label-preview"), 'Replies start with: Alice\'s helper (AI). "(AI)" is added so askers know it is an AI.');
  assert.equal(textOf("#standin-general-unsaved"), "Unsaved changes on this tab");
  await type("#standin-retention", "0d");
  let why = await refusal("PUT", "/api/standin", { label: "Alice's helper", retention: "0d" }, "retention");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  shownAt("standin-retention", why);
  assert.equal($("#standin-label").value, "Alice's helper", "what was typed stays");
  assert.equal((await saved()).label.set, null, "a refused change saves nothing");

  // The pickers: what the lists offer comes later (the general cases); a refusal of what is
  // picked shows next to it, like an agent gone from the factory after the list was made.
  await S.standinState.choosing;
  assert.equal($("#standin-model").value, "");
  assert.equal($("#standin-agent").value, "");
  assert.ok(textOf("#standin-agent-now").startsWith("Now: none: it answers by the built-in instructions"), textOf("#standin-agent-now"));
  $("#standin-agent").append(S.el("option", { value: "gone-helper", text: "gone-helper 1.0.0" }));
  await pickFrom("#standin-agent", "gone-helper");
  await type("#standin-retention", "45d");
  why = await refusal("PUT", "/api/standin", { label: "Alice's helper", agent: "gone-helper", retention: "45d" }, "agent");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  shownAt("standin-agent", why);
  assert.equal($("#standin-retention").getAttribute("aria-invalid"), null, "a field that passes is no longer invalid");
  assert.equal((await saved()).agent.set, null, "a refused agent saves nothing");

  await pickFrom("#standin-agent", "");
  await pick("standin-away", "on");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.equal(lastToast(), "Stand-in settings saved");
  assert.equal(textOf("#standin-general-unsaved"), "", "once saved, nothing is unsaved");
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
  assert.equal(textOf("#standin-topic-unsaved"), "");
  const offered = (cls) => document.querySelectorAll(`#standin-topic-form input.${cls}`).map((c) => c.value);
  assert.deepEqual(offered("standin-knowledge"), info.offer.knowledge.map((k) => k.name));
  assert.deepEqual(offered("standin-skill").sort(), info.offer.skills.map((s) => s.name).sort());
  assert.deepEqual(offered("standin-mcp-tool"), ["get_ticket", "search_tickets"]);
  assert.deepEqual(document.querySelectorAll("#standin-topic-form input.standin-mcp-tools").map((i) => i.dataset.server), ["team-wiki"]);
  assert.deepEqual(document.querySelectorAll("#standin-topic-mcp-list legend").map((l) => l.textContent), ["team-wiki", "tickets"]);
  assert.ok(!offered("standin-mcp-tool").some((t) => t.includes("workiq")) && !textOf("#standin-topic-mcp-list").includes("workiq"));

  await submit("#standin-topic-form");
  shownAt("standin-topic-name", "Give the topic a name, like payments-release.");
  await type("#standin-topic-name", "payments-release");
  assert.equal(textOf("#standin-topic-unsaved"), "Unsaved changes to this topic");
  await type("#standin-topic-about", "When the payments release ships");

  tick('input.standin-knowledge[value="payments-release"]');
  // release-notes isn't for answering questions: the search finds it.
  await type("#standin-skill-search", "release-notes");
  tick('input.standin-skill[value="release-notes"]');
  tick('input.standin-mcp-tool[data-server="tickets"][value="get_ticket"]');
  await type('input.standin-mcp-tools[data-server="team-wiki"]', "search_pages, list_pages");
  await pick("standin-topic-mode", "take-message");
  await type("#standin-topic-expert", "Megan Bowen");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release added");
  info = await saved();
  assert.deepEqual(info.topics.map((t) => [t.name, t.description, t.knowledge, t.skills, t.mcp, t.mode, t.expert]), [[
    "payments-release", "When the payments release ships", ["payments-release"], ["release-notes"],
    { "team-wiki": ["search_pages", "list_pages"], tickets: ["get_ticket"] }, "take-message", "Megan Bowen"]]);
  // Each topic is a card (#1849): its name and mode, what it covers, what it answers from, then
  // Change and Remove.
  assert.equal(textOf("#standin-topic-list"),
    "payments-release Takes messages When the payments release ships Knowledge payments-release Skills release-notes Tools team-wiki (search_pages, list_pages); tickets (get_ticket) Who knows it Megan Bowen Change Remove");
  const topicCard = $("#standin-topic-list li");
  assert.equal(textOf("#standin-topic-list li h4"), "payments-release");
  assert.deepEqual(topicCard.querySelectorAll("dl dt").map((n) => n.textContent), ["Knowledge", "Skills", "Tools", "Who knows it"]);
  assert.equal(textOf("#standin-topic-unsaved"), "", "the form is new again, and nothing is unsaved");
  assert.equal(textOf("#standin-topic-h"), "Add a topic", "the form is empty again");
  assert.equal($("#standin-topic-name").value, "");
  assert.equal($("#standin-topic-expert").value, "");
  assert.equal(document.activeElement, $("#standin-topic-name"));
  assert.ok(shown().includes("Topics payments-release"), shown());

  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.equal(textOf("#standin-topic-h"), "Change payments-release");
  assert.equal($("#standin-topic-submit").textContent, "Save topic");
  assert.equal($("#standin-topic-name").value, "payments-release");
  assert.ok($("#standin-topic-name").hasAttribute("readonly"));
  assert.equal($("#standin-topic-about").value, "When the payments release ships");
  assert.equal($("#standin-topic-expert").value, "Megan Bowen");
  assert.equal(document.activeElement, $("#standin-topic-about"));
  assert.ok($('input.standin-knowledge[value="payments-release"]').checked);
  assert.ok($('input.standin-mcp-tool[value="get_ticket"]').checked && !$('input.standin-mcp-tool[value="search_tickets"]').checked);
  assert.equal($('input.standin-mcp-tools[data-server="team-wiki"]').value, "search_pages, list_pages");
  assert.equal(document.querySelector('input[name="standin-topic-mode"]:checked').value, "take-message");
  assert.equal(textOf("#standin-topic-unsaved"), "", "filled with the topic as it is");
  tick('input.standin-skill[value="release-notes"]', false);
  tick('input.standin-mcp-tool[value="search_tickets"]');
  await type('input.standin-mcp-tools[data-server="team-wiki"]', "");
  await pick("standin-topic-mode", "answer");
  assert.equal(textOf("#standin-topic-unsaved"), "Unsaved changes to this topic");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release saved");
  info = await saved();
  assert.deepEqual(info.topics.map((t) => [t.name, t.skills, t.mcp, t.mode, t.expert]),
    [["payments-release", [], { tickets: ["get_ticket", "search_tickets"] }, "answer", "Megan Bowen"]],
    "changing a topic keeps its expert");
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
  // The subjects are chips (#1849), each with a button that removes it as its row's Remove did,
  // named by it; the field under them adds one.
  const subjects = () => document.querySelectorAll("#standin-never-list li.form-chip .form-chip-text").map((s) => s.textContent);
  assert.deepEqual(subjects(), info.never.subjects);
  assert.ok(info.never.subjects.length > 0, "the default subjects show");
  for (const chip of $("#standin-never-list").children) {
    const remove = chip.querySelector("button");
    assert.equal(remove.getAttribute("aria-label"), `Remove ${chip.querySelector(".form-chip-text").textContent}`);
    assert.equal(remove.getAttribute("type"), "button");
  }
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
  assert.equal(textOf("#standin-rules-unsaved"), "");
  await pick("standin-audience", "allow");
  assert.equal(textOf("#standin-rules-unsaved"), "Unsaved changes on this tab");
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
  assert.equal(textOf("#standin-rules-unsaved"), "", "once saved, nothing is unsaved");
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
    ...tryScoreParts(trial),
    ["h4", "What the asker sees"], ["p", `${who} asked: ${trial.question}`],
    ["p", trial.reply ? clean(trial.reply) : "Nothing: the asker gets no reply."],
    // What the writing step did with the reply: this model writes none, so the template goes.
    ...(trial.reply && trial.writing?.shown ? [["p", clean(`Written: ${trial.writing.shown}.`)]] : []),
    note,
  ];
  assert.equal(asked.topic, "payments-release");
  assert.deepEqual(asked.sources, [{ title: "Payments release plan", section: "Dates" }]);
  assert.ok(asked.confidence && asked.thresholds, "an answer has a score");
  assert.ok(asked.writing.template.startsWith("the writing step: "), JSON.stringify(asked.writing));
  assert.deepEqual(parts(), expected(asked, "Adele Vance <adele@contoso.com>", "Answers"));
  assert.ok(parts().some(([, t]) => t === "Post at 80 (the default), draft at 50 (the default)."), "the defaults applied");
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

// ---------- Try it's Why: what is missing ----------
// tests/ui.rs gives the stand-in no topic: a question takes a message, and Why says what is
// missing for an answer, with a button to each place to add it.
async function tryMissingCases() {
  const asker = "adele@contoso.com";
  const allowed = await raw("PUT", "/api/standin", {
    audience: { allow: `${asker}, eve@fabrikam.com` },
    // A contact name with angle brackets can't be used in Name <email>. Offer the address alone.
    escalation: { name: "Adele <lead>", teams_user: asker },
  });
  assert.equal(allowed.status, 200, JSON.stringify(allowed.body));
  const question = "Where is the Onboarding guide?";
  const trial = (await raw("POST", "/api/standin/try", { asker, question })).body;
  assert.equal(trial.decision, "take-message", JSON.stringify(trial));
  const missing = trial.missing;
  assert.equal(missing.what, "topics", JSON.stringify(missing));
  assert.equal(missing.subject, "Onboarding");
  assert.deepEqual(missing.add_topic, { name: "onboarding", about: "Onboarding", knowledge: ["onboarding"] });

  await S.loadStandin();
  await fire($("#standin-try-open"), "click");
  const result = $("#standin-try-result");
  const picker = "#standin-try-askers";
  assert.match(words($("#standin-try-asker-hint")), /only the 2 people on your allow list/);
  auditing().inOrder(dialog, "#standin-try-asker", picker, "#standin-try-place", "#standin-try-question");
  await type("#standin-try-question", "What is the salary band for the widget team lead?");
  await type("#standin-try-asker", "bob@contoso.com");
  await submit("#standin-try-form");
  assert.match(words(result), /Takes a message by rule 6 .*isn't on it/);
  assert.ok(!result.querySelector(".standin-missing"));

  $(picker).focus();
  await pickFrom(picker, "eve@fabrikam.com");
  assert.equal(document.activeElement, $(picker));
  await submit("#standin-try-form");
  assert.match(words(result), /Takes a message by rule 6 .*outside your organization/);
  await pickFrom(picker, asker);
  assert.equal($("#standin-try-asker").value, asker);
  await submit("#standin-try-form");
  assert.match(words(result), /Takes a message by rule 7/);
  assert.match(words(result.querySelector(".standin-missing")), /may be about "compensation and pay"/);
  assert.ok(result.querySelector(".standin-add-suggested"), "a guess keeps Add a topic…");
  await type("#standin-try-question", "Who sets pay and compensation?");
  await submit("#standin-try-form");
  assert.match(words(result.querySelector(".standin-missing")), /may be about "compensation and pay"/);
  assert.ok(!result.querySelector(".standin-missing button"), "the subject's own words get only the warning");

  await type("#standin-try-question", question);
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  // Under Why, before what the asker sees: the server's words, then a button to each view
  // they name, Add a topic… first.
  const why = result.querySelector(".standin-missing");
  assert.ok(why, "Why says what is missing");
  const at = (text) => result.children.findIndex((n) => n.localName === "h4" && n.textContent === text);
  const placed = result.children.indexOf(why);
  assert.ok(placed > at("Why") && placed < at("What the asker sees"), "it shows under Why");
  assert.equal(words(why.querySelector("p")), clean(missing.shown));
  const buttons = () => result.querySelector(".standin-missing").querySelectorAll("button");
  assert.deepEqual(buttons().map((b) => b.textContent),
    ["Add a topic…", "Go to Topics", "Go to Knowledge › Import from Microsoft 365"]);
  assert.ok(buttons().every((b) => b.getAttribute("type") === "button"), "no button submits Try it");

  // Go to Topics opens the Topics tab.
  await fire(buttons()[1], "click");
  assert.ok(!$("#standin-panel-topics").hidden && $("#standin-panel-try").hidden);
  assert.equal(document.activeElement, $("#standin-tab-topics"));

  // Go to Knowledge › Import from Microsoft 365 opens the import over the dialog, prefilled
  // with the topic and the subject; closing it gives focus back to the button.
  await fire($("#standin-tab-try"), "click");
  const importing = buttons()[2];
  await fire(importing, "click");
  const imports = $("#kb-import-dialog");
  assert.ok(imports.open && dialog.open);
  assert.equal($("#kb-import-topic").value, "onboarding");
  assert.equal($("#kb-import-query").value, "Onboarding");
  assert.equal(document.activeElement, $("#kb-import-topic"));
  imports.close();
  assert.equal(document.activeElement, importing);

  // Add a topic… opens a new topic, named and described from the subject, answering from the
  // knowledge base topic named for it; nothing is saved until Add topic.
  const sent = requests.length;
  await fire(buttons()[0], "click");
  assert.equal(requests.length, sent, "it saves nothing yet");
  assert.ok(!$("#standin-panel-topics").hidden && $("#standin-panel-try").hidden);
  assert.equal($("#standin-topic-h").textContent, "Add a topic");
  assert.equal($("#standin-topic-name").value, "onboarding");
  assert.equal($("#standin-topic-about").value, "Onboarding");
  const ticked = document.querySelectorAll("#standin-topic-form input.standin-knowledge").filter((b) => b.checked);
  assert.deepEqual(ticked.map((b) => b.value), ["onboarding"]);
  assert.equal(checkedIn("standin-topic-mode"), "answer");
  assert.equal(document.activeElement, $("#standin-topic-name"));
  assert.deepEqual((await saved()).topics, []);
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic onboarding added");
  const topics = (await saved()).topics;
  assert.deepEqual(topics.map((t) => [t.name, t.description, t.knowledge, t.mode]),
    [["onboarding", "Onboarding", ["onboarding"], "answer"]]);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
}

/// The radio of the group `name` that is checked: its value.
function checkedIn(name) {
  return document.querySelectorAll(`input[name="${name}"]`).find((r) => r.checked)?.value ?? null;
}

// ---------- Try it in a place ----------
// tests/ui.rs lists, with the stand-in's topics payments-release and onboarding: the group chat
// Design review, answering any question from onboarding alone, with a brief; the team Payments,
// answering from payments-release; and the channel Platform / Announcements, not looked up.
// The fake model always routes to payments-release.
async function tryPlaceCases() {
  const DESIGN = "19:design@thread.v2";
  const PAYMENTS = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
  const BRIEF = "Designers ask here about <b>dates</b>";
  const asker = "Adele Vance <adele@contoso.com>";
  const question = "When does the payments release ship?";
  const note = ["p", "Judged as if the stand-in were on and you away: nothing is kept, and it counts toward no limit."];
  const why = (trial) => (trial.reasons.length > 1 ? ["ol", clean(trial.reasons.join(" "))] : ["p", clean(trial.reason)]);
  const tried = async (place) => (await raw("POST", "/api/standin/try", { asker, question, ...(place ? { place } : {}) })).body;

  await S.loadStandin();
  await fire($("#standin-try-open"), "click");
  const result = $("#standin-try-result");
  const parts = () => result.children.map((n) => [n.localName, words(n)]);
  // Where it's asked offers anywhere not listed, as before, and each place listed; a channel
  // not looked up yet can't be picked.
  assert.equal(words(document.querySelector('label[for="standin-try-place"]')), "Where it's asked");
  assert.deepEqual($("#standin-try-place").querySelectorAll("option").map((o) => [o.value, o.textContent, o.disabled]), [
    ["", "Anywhere you didn't list, like a 1:1 chat", false],
    [JSON.stringify({ chat: DESIGN }), "Design review (group chat)", false],
    [JSON.stringify({ team: PAYMENTS }), "Payments (team)", false],
    ["", "Platform / Announcements (channel, not looked up yet)", true],
  ]);
  assert.equal($("#standin-try-place").value, "");
  await type("#standin-try-asker", asker);
  await type("#standin-try-question", question);

  // In Design review, routing is offered only onboarding: the question is off its subject, and
  // the place stays quiet. The brief shows as text.
  await pickFrom("#standin-try-place", JSON.stringify({ chat: DESIGN }));
  const quiet = await tried({ chat: DESIGN });
  assert.equal(quiet.decision, "skip", JSON.stringify(quiet));
  assert.equal(quiet.off_subject, "stay-quiet");
  let sent = requests.length;
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  assert.deepEqual(bodies[sent], { asker, question, place: { chat: DESIGN } });
  assert.deepEqual(parts(), [
    ["h4", "Decision"], ["p", `No reply by rule ${quiet.rule}`],
    ["h4", "Where"], ["p", "The group chat \"Design review\": it answers from onboarding there; off-subject questions: stay quiet."],
    ["p", `Its brief: ${BRIEF}`],
    ["h4", "Why"], why(quiet),
    ["p", "Off its subject None of the place's topics covers it: it stays quiet there, so the asker gets no reply and the question isn't queued."],
    ["h4", "What the asker sees"], ["p", `${asker} asked: ${question}`],
    ["p", "Nothing: the asker gets no reply."],
    note,
  ]);
  assert.equal(result.querySelectorAll("b").length, 0, "the brief is text, not markup");

  // In the Payments team, which answers from payments-release, it answers, routed to it.
  await pickFrom("#standin-try-place", JSON.stringify({ team: PAYMENTS }));
  const answered = await tried({ team: PAYMENTS });
  assert.equal(answered.decision, "answer", JSON.stringify(answered));
  sent = requests.length;
  await submit("#standin-try-form");
  assert.deepEqual(bodies[sent], { asker, question, place: { team: PAYMENTS } });
  assert.deepEqual(parts().slice(0, 6), [
    ["h4", "Decision"], ["p", `Answers by rule ${answered.rule}`],
    ["h4", "Where"], ["p", "The team \"Payments\": it answers from payments-release there; off-subject questions: take a message."],
    ["h4", "Why"], why(answered),
  ]);
  assert.equal(result.querySelector(".standin-try-subject").textContent,
    "Routed to: payments-release, one of the topics it answers from there");
  assert.equal(result.querySelector(".standin-reply").textContent, answered.reply);

  // Anywhere not listed, it asks as before: no place sent, and the topic as before.
  await pickFrom("#standin-try-place", "");
  const anywhere = await tried(null);
  sent = requests.length;
  await submit("#standin-try-form");
  assert.deepEqual(bodies[sent], { asker, question });
  assert.ok(!parts().some(([, text]) => text === "Where"));
  assert.ok(parts().some(([, text]) => text === `Topic: ${anywhere.topic}`), JSON.stringify(parts()));

  // A place no longer listed is refused next to Where it's asked, in the server's words.
  await raw("PUT", "/api/standin/listening", { chats: [] });
  await pickFrom("#standin-try-place", JSON.stringify({ chat: DESIGN }));
  const gone = await refusal("POST", "/api/standin/try", { asker, question, place: { chat: DESIGN } }, "place");
  await submit("#standin-try-form");
  shownAt("standin-try-place", gone);
  assert.equal(result.textContent, "");

  assert.deepEqual(toasts, []);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  await discardChanges();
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

  // Messages shows Waiting for you first when something waits, each view with its count; All
  // messages lists each message once.
  assert.equal($("#standin-view-waiting").getAttribute("aria-pressed"), "true");
  assert.equal($("#standin-view-all").getAttribute("aria-pressed"), "false");
  assert.equal(textOf("#standin-view-waiting"), "Waiting for you (2)");
  assert.equal(textOf("#standin-view-all"), "All messages (5)");
  assert.equal(textOf("#standin-messages-status"), "2 messages wait for you.");
  assert.equal(textOf("#standin-reader-h"), "No message picked");

  // Waiting for you: each taken message in a row with who asked, what waits, where (its chat
  // named, never by its raw Teams ID), when and the question; picked, the reading pane shows
  // where sending an answer posts it (or why it can't be sent), Answer… and Done.
  assert.deepEqual(rows(), ids(queue));
  const goes = {
    c3c3c3c3: "The question wasn't asked in a Teams chat but in bob, so your answer can't be sent there: answer them there yourself, or only save it to a topic.",
    b2b2b2b2: "Sending your answer posts it in a group chat with Megan Bowen, quoting their question.",
  };
  const chats = { c3c3c3c3: "bob", b2b2b2b2: "a group chat with Megan Bowen" };
  for (const entry of queue) {
    assert.equal(words(rowOf(entry.id)), `${entry.asker.name} Waits for you ${chats[entry.id]} · ${stamp(entry.at_ms)} ${entry.question}`);
    const li = await waitingCard(entry.id);
    assert.equal(rowOf(entry.id).getAttribute("aria-current"), "true");
    // Who asked, by name only: their ID is under Diagnostics.
    const asker = entry.asker.name || entry.asker.id;
    assert.equal(entry.chat_name, chats[entry.id]);
    // Who asked, when and where, and where an answer goes; the question once; the stand-in's
    // response under it; then the bar with who and where, View reply, Answer… and Done.
    const shown = words(li);
    assert.ok(shown.startsWith(`Took a message ${asker} Asked ${stamp(entry.at_ms)} in ${chats[entry.id]} ${goes[entry.id]} `
      + `Question: ${entry.question} Stand-in (AI) response Replied Its reply went to the asker. Reply: ${entry.reply}`), shown);
    assert.ok(shown.includes("Status: Waits for you"), shown);
    assert.ok(shown.endsWith("View reply Answer… Done"), shown);
    const bar = { c3c3c3c3: "bob, in bob", b2b2b2b2: "Your answer goes to Megan Bowen, in a group chat with Megan Bowen, quoting their question" };
    assert.equal(said(li.querySelector(".standin-message-bar .standin-message-to")), bar[entry.id]);
    const done = li.querySelector(".standin-done");
    assert.equal(done.getAttribute("type"), "button");
    assert.equal(done.getAttribute("aria-label"), `Done: ${entry.asker.name}'s question, asked ${stamp(entry.at_ms)}`);
    const answer = li.querySelector(".standin-answer");
    assert.equal(answer.getAttribute("type"), "button");
    assert.equal(answer.getAttribute("aria-label"), `Answer ${entry.asker.name}'s question, asked ${stamp(entry.at_ms)}`);
    // What the stand-in decided is in the same card: the question shows once.
    assert.equal(loggedIn(entry.id), li);
    assert.equal($("#standin-reader").querySelectorAll(".standin-question").length, 1);
  }
  assert.equal(textOf('#standin-reader .standin-waiting[data-id="b2b2b2b2"] .standin-entry-head'), "Took a message Megan Bowen");

  // All messages: newest first, each with its decision, the reply, the sources and why.
  await view("all");
  assert.deepEqual(rows(), ids(log));
  assert.equal(textOf("#standin-messages-status"), "5 messages.");
  const item = loggedIn;
  const entry = (id) => log.find((e) => e.id === id);
  const answered = entry("a1a1a1a1");
  await openMessage("a1a1a1a1");
  assert.equal(textOf("#standin-reader-h"), "Message 1 of 5");
  const a1 = words(item("a1a1a1a1"));
  assert.ok(a1.startsWith(`Answered Adele Vance Asked ${stamp(answered.at_ms)} in a group chat with Adele Vance Question:`), a1);
  assert.ok(!words($("#standin-workspace")).includes("@thread.v2"), "no chat is named by its raw ID");
  for (const part of [`Question: ${answered.question}`, `Stand-in (AI) response Posted Reply posted ${stamp(answered.posting.at * 1000)}.`,
    `Reply: ${answered.reply}`, `Why ${answered.reason}`, `Sources (${answered.sources.length})`,
    "Payments release plan · Dates", "Runbook (javascript:alert(1))", `Rule: ${answered.rule}`, "Topic: payments-release"]) {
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
  await openMessage("b2b2b2b2");
  const b2 = words(item("b2b2b2b2"));
  assert.ok(b2.startsWith("Took a message Megan Bowen Asked"), b2);
  assert.ok(b2.includes("Diagnostics Asker's ID: megan@contoso.com"), "the asker's ID is under Diagnostics, not beside their name");
  const reasons = entry("b2b2b2b2").reasons;
  assert.ok(b2.includes(`Why (${reasons.length} reasons) ${reasons.join(" ")} Status: Waits for you`), b2);
  assert.deepEqual(item("b2b2b2b2").querySelectorAll(".standin-reasons li").map((li) => li.textContent), reasons);
  await openMessage("d4d4d4d4");
  const d4 = words(item("d4d4d4d4"));
  assert.ok(d4.startsWith("Skipped "), d4);
  assert.ok(d4.includes("Stand-in (AI) response No reply The asker saw nothing from the stand-in."), d4);
  assert.equal(waitingIn("d4d4d4d4"), null, "a skipped question doesn't wait");
  await openMessage("e5e5e5e5");
  assert.ok(words(item("e5e5e5e5")).includes(`Status: Marked done ${stamp(entry("e5e5e5e5").done_ms)}`));
  assert.ok($("#standin-messages-more").hidden, "five entries fit on one page");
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
    ["By place", "Answered", "Taken messages that still wait for you"]);
  // No place is listed: every question counts in the section for everywhere else, which has
  // no status.
  assert.deepEqual($("#standin-digest").querySelectorAll("li.standin-digest-place").map(words),
    ["Everywhere else: 1:1 chats, chats you don't list and peers 3 questions: 1 answered (33%), 1 message taken, 0 stayed quiet, 1 skipped."]);
  assert.equal($("#standin-digest li.standin-digest-place .badge"), null);
  assert.deepEqual($("#standin-digest").querySelectorAll("li.standin-entry[data-id]").map((li) => li.dataset.id),
    ["a1a1a1a1", "b2b2b2b2"]);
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
  const waits = new Set(ids(queue));
  for (const value of ["answer", "take-message", "skip"]) {
    await filter(value);
    const kept = ids(log.filter((e) => e.decision === value));
    assert.deepEqual(rows(), kept, value);
    assert.equal(textOf("#standin-messages-status"), `${kept.length} of 5 messages ${kept.length === 1 ? "matches" : "match"}.`);
    assert.ok(!$("#standin-messages-reset").hidden);
    for (const li of $("#standin-messages").children) {
      assert.equal(li.querySelector(".badge").textContent, waits.has(li.dataset.id) ? "Waits for you" : badge[value]);
    }
  }
  await filter("");
  assert.deepEqual(rows(), ids(log));
  assert.ok($("#standin-messages-reset").hidden);

  // Done: busy while it sends, then the question leaves Waiting for you and the count, the
  // log says when, and the next question shows with focus on its Done.
  await filter("take-message");
  await view("waiting");
  const first = (await waitingCard("c3c3c3c3")).querySelector(".standin-done");
  let sent = requests.length;
  const marking = fire(first, "click");
  assert.equal(first.textContent, "Marking done…");
  assert.ok(held(first), "Done is held while it sends");
  await marking;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/c3c3c3c3/done" }]);
  assert.deepEqual(ids(await queueNow()), ["b2b2b2b2"]);
  assert.deepEqual(rows(), ["b2b2b2b2"]);
  assert.equal(textOf("#standin-view-waiting"), "Waiting for you (1)");
  counted(1, "1 question waits for you");
  assert.equal(document.activeElement, waitingIn("b2b2b2b2").querySelector(".standin-done"));
  assert.equal(rowOf("b2b2b2b2").getAttribute("aria-current"), "true");
  const marked = (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === "c3c3c3c3");
  assert.ok(marked.done_ms, "the log keeps it, marked done");
  await view("all");
  assert.deepEqual(rows(), ["b2b2b2b2", "c3c3c3c3", "e5e5e5e5"], "the filter stays");
  assert.ok(words(await loggedCard("c3c3c3c3")).includes(`Status: Marked done ${stamp(marked.done_ms)}`), words(item("c3c3c3c3")));
  assert.equal(waitingIn("c3c3c3c3"), null);
  assert.equal(lastToast(), "Marked done: bob's question");
  assert.equal(textOf("#standin-queue-error"), "");

  // A question that isn't a taken message (a page out of date) is refused in the server's
  // words; it stays, and so does the count.
  await filter("");
  await view("waiting");
  S.standinState.queue = [answered, ...S.standinState.queue];
  S.standinState.queueAll = 2;
  S.renderStandinQueue();
  counted(2, "2 questions wait for you");
  const why = await refusal("POST", "/api/standin/queue/a1a1a1a1/done", undefined, "id");
  const stale = (await waitingCard("a1a1a1a1")).querySelector(".standin-done");
  await fire(stale, "click");
  assert.equal(textOf("#standin-queue-error"), why);
  assert.equal($("#standin-queue-error").getAttribute("role"), "alert");
  assert.deepEqual(rows(), ["a1a1a1a1", "b2b2b2b2"]);
  assert.equal(document.activeElement, stale);
  assert.ok(free(stale) && stale.textContent === "Done");
  // Reading the queue again puts it right.
  await S.loadStandin();
  assert.deepEqual(rows(), ["b2b2b2b2"]);
  counted(1, "1 question waits for you");
  assert.equal(textOf("#standin-queue-error"), "");

  // The last one: Waiting for you says nothing waits, the count goes, focus stays in the list.
  const last = await waitingCard("b2b2b2b2");
  sent = requests.length;
  await fire(last.querySelector(".standin-done"), "click");
  assert.equal(requests.length - sent, 1);
  assert.deepEqual(await queueNow(), []);
  assert.equal(textOf("#standin-messages"), "Nothing waits for you. When the stand-in takes a message, holds an answer as a draft, a reply fails to post, or it would have answered where it practices, the question shows here until you deal with it.");
  assert.equal(textOf("#standin-view-waiting"), "Waiting for you (0)");
  assert.equal(count.childNodes.length, 0, "no count when nothing waits");
  assert.equal(count.getAttribute("title"), null);
  assert.equal(document.activeElement, $("#standin-messages"));
  assert.ok(words(item("b2b2b2b2")).includes("Marked done"), "the message picked stays, as the log has it");

  // A kind the log has none of says so; a long log shows 20 at a time, and Show 5 more gives
  // focus to the first row it adds. The agent filters and pages the log (#3182): here a long
  // log's pages come from this stand-in for its route, 20 rows a page, filtered by decision.
  const many = Array.from({ length: 25 }, (_, i) => ({ ...answered, id: `f${String(i).padStart(7, "0")}` }));
  const agentFetch = sandbox.fetch;
  sandbox.fetch = async (p, options) => {
    const url = new URL(p, base);
    if (url.pathname !== "/api/standin/log") return agentFetch(p, options);
    requests.push({ method: options?.method ?? "GET", path: p });
    bodies.push(undefined);
    keys.push(undefined);
    const kind = url.searchParams.get("decision");
    const kept = many.filter((entry) => !kind || entry.decision === kind);
    const at = Number(url.searchParams.get("cursor") ?? 0);
    const body = {
      collection: "standin-log", version: Number.MAX_SAFE_INTEGER, full: true,
      items: kept.slice(at, at + 20), total: kept.length,
      next: at + 20 < kept.length ? String(at + 20) : null, limit: 20, queue_days: queueDays,
    };
    return new Response(JSON.stringify(body), { status: 200, headers: { "Content-Type": "application/json" } });
  };
  await sandbox.loadStandinLog(["log"]);
  await view("all");
  await filter("skip");
  assert.equal(textOf("#standin-messages"), "The stand-in skipped none of the questions in the log.");
  assert.equal(textOf("#standin-messages-status"), "None of 25 messages matches.");
  await filter("");
  assert.equal(rows().length, 20);
  assert.equal(textOf("#standin-messages-status"), "25 messages; showing the newest 20.");
  const more = $("#standin-messages-more");
  assert.ok(!more.hidden);
  assert.equal(more.textContent, "Show 5 more");
  more.focus();
  await fire(more, "click");
  assert.equal(rows().length, 25);
  assert.ok(more.hidden);
  assert.equal(document.activeElement, rowOf("f0000020"), "focus goes to the first row added, not a hidden button");
  assert.ok(requests.some((r) => r.path === "/api/standin/log?limit=20&cursor=20"), "Show 5 more reads the log's next page");
  sandbox.fetch = agentFetch;
  S.standinState.log = { ...S.standinState.log, log: [] };
  S.renderStandinLog();
  assert.equal(textOf("#standin-messages"), "No questions yet: what the stand-in decides for each question from Teams and peers shows here.");
  assert.equal(textOf("#standin-reader-h"), "No message picked", "a message gone from the log is no longer picked");
}

// ---------- the digest's places and knowledge gaps (#1848) ----------
// tests/ui.rs seeds alice's log as for the log cases, plus three questions in the last hours:
// f1f1f1f1 and f2f2f2f2 taken because no source covered them, both about ingestion lag on the
// EU cluster, and f3f3f3f3 off the subject of Design review, where it stayed quiet. Alice is
// away since four hours ago, with the topic payments-release, and lists Design review (in
// practice), Payments crew (live) and Old project (paused).
async function digestCases() {
  const { audit } = auditing();
  const gapPath = "/api/standin/digest/gaps/answer";
  await S.loadStandin();
  const detailReads = () => requests.filter((r) => r.path === "/api/standin/digest").length;
  assert.equal(detailReads(), 0);
  assert.ok(requests.some((r) => r.path === "/api/standin/digest?summary=1"));
  assert.match(textOf("#standin-digest"), /still wait for you/);
  assert.equal($("#standin-digest h4"), null);
  const toggle = () => fire($("#standin-digest-toggle"), "click");
  await Promise.all([toggle(), toggle()]);
  await toggle();
  assert.equal($("#standin-digest h4"), null);
  await toggle();
  assert.equal(detailReads(), 1, "opening the same digest again uses its details");
  const { digest } = (await raw("GET", "/api/standin/digest")).body;
  const box = $("#standin-digest");
  assert.deepEqual(box.querySelectorAll("h4").map((h) => h.textContent),
    ["By place", "Answered", "Taken messages that still wait for you", "Knowledge gaps: messages taken because no source covered them"]);

  // A section per place, in the order listed, with its status now and what the stand-in
  // decided there; one without questions says so. Nothing was asked anywhere else.
  const places = box.querySelectorAll("li.standin-digest-place");
  const expected = [
    ["Practice", "3 questions: 0 answered (0%), 2 messages taken, 1 stayed quiet, 0 skipped."],
    ["Live", "3 questions: 1 answered (33%), 1 message taken, 0 stayed quiet, 1 skipped."],
    ["Paused", "No questions."],
  ];
  assert.equal(places.length, expected.length, JSON.stringify(digest.places));
  for (const [i, li] of places.entries()) {
    const place = digest.places[i];
    const [status, counts] = expected[i];
    assert.equal(words(li), `${place.name.charAt(0).toUpperCase()}${place.name.slice(1)} ${status} ${counts}`);
    assert.equal(li.querySelector(".badge").textContent, status);
  }
  assert.ok(digest.places[0].name.includes("Design review"), digest.places[0].name);

  // The knowledge gap: what it is, the topic its questions were routed to, each question with
  // whether it waits, what its buttons do, Add a source… and Answer and save as FAQ….
  const [gap] = digest.gaps;
  assert.equal(digest.gaps.length, 1, JSON.stringify(digest.gaps));
  assert.deepEqual(gap.waiting, ["f1f1f1f1", "f2f2f2f2"]);
  const gapItem = () => $("#standin-digest li.standin-digest-gap");
  const sourceButton = () => gapItem().querySelector(".standin-gap-source");
  const answerButton = () => gapItem().querySelector(".standin-gap-answer");
  assert.equal(words(gapItem().querySelector(".standin-entry-head")), `${gap.shown.charAt(0).toUpperCase()}${gap.shown.slice(1)}`);
  assert.equal(gap.shown, "2 questions about ingestion lag EU cluster had no source");
  assert.ok(words(gapItem()).includes("Routed to the topic payments-release"), words(gapItem()));
  const questions = () => gapItem().querySelectorAll(".standin-gap-questions li");
  assert.deepEqual(questions().map((li) => li.dataset.id), ["f1f1f1f1", "f2f2f2f2"]);
  for (const [i, li] of questions().entries()) {
    const q = gap.questions[i];
    assert.equal(words(li), `${q.asker.name} (${q.asker.id}), ${stamp(q.at)}: ${q.gist} (waits for you)`);
  }
  const hint = () => words($(`#${sourceButton().getAttribute("aria-describedby")}`));
  assert.equal(hint(), "Add a source… opens the sources of the topic payments-release. Answer and save as FAQ… saves one answer to a topic and marks the 2 questions that wait done, sending nothing to the askers.");
  assert.equal(answerButton().getAttribute("aria-describedby"), sourceButton().getAttribute("aria-describedby"));
  assert.equal(sourceButton().textContent, "Add a source…");
  assert.equal(answerButton().textContent, "Answer and save as FAQ…");
  assert.ok(!answerButton().disabled);
  audit(card);

  // Add a source…: Set up… on Topics, changing payments-release, with A Microsoft 365 search
  // picked and shown, its subject as the search's words, focus on them; closing it gives focus
  // back.
  await fire(sourceButton(), "click");
  assert.ok(dialog.open, "Set up… opens");
  assert.equal($("#standin-tab-topics").getAttribute("aria-selected"), "true");
  assert.equal($("#standin-topic-name").value, "payments-release");
  assert.ok(!$("#standin-sources-body").hidden, "its sources show");
  assert.ok(document.querySelectorAll('input[name="standin-source-kind"]').find((r) => r.value === "search").checked);
  assert.ok(!$("#standin-source-query-field").hidden, "the search's words show");
  assert.equal($("#standin-source-add").textContent, "Add search");
  assert.equal($("#standin-source-query").value, gap.subject);
  assert.equal(document.activeElement, $("#standin-source-query"));
  // Where to look or Refresh it each week changed alone is an edit; as they were, neither is.
  const from = $("#standin-source-from");
  const weekly = $("#standin-source-weekly");
  for (const [field, change, revert] of [
    [from, () => { from.value = "email"; }, () => { from.value = "all"; }],
    [weekly, () => { weekly.checked = true; }, () => { weekly.checked = false; }],
  ]) {
    field.focus();
    change();
    await fire(field, "input");
    for (const button of ["#standin-topic-cancel", "#standin-close"]) {
      await confirming($(button), false, "Discard your changes?");
      assert.ok(dialog.open, `${field.id}: ${button} asks first`);
      assert.equal(document.activeElement, field);
    }
    revert();
    await fire(field, "input");
  }
  await fire($("#standin-close"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, sourceButton());

  // Answer and save as FAQ…: what the gap is, the questions that wait, the topic its questions
  // were routed to; an empty answer is refused in the server's words by the field, keeping
  // the dialog open; Cancel gives focus back to the button.
  const answering = $("#standin-gap-dialog");
  await fire(answerButton(), "click");
  assert.ok(answering.open);
  assert.equal(textOf("#standin-gap-shown"), `${gap.shown.charAt(0).toUpperCase()}${gap.shown.slice(1)}. The 2 that wait for you:`);
  assert.deepEqual($("#standin-gap-questions").children.map((li) => li.dataset.id), ["f1f1f1f1", "f2f2f2f2"]);
  assert.deepEqual(optionsOf("#standin-gap-topic"), [["payments-release", "payments-release"]]);
  assert.equal($("#standin-gap-topic").value, "payments-release");
  assert.equal(document.activeElement, $("#standin-gap-text"));
  audit(answering);
  const empty = await refusal("POST", gapPath, { ids: gap.waiting, text: "", topic: "payments-release" }, "text");
  assert.equal(await submit("#standin-gap-form", "#standin-gap-submit", "Saving…"), 1);
  shownAt("standin-gap-text", empty, answering);
  assert.ok(answering.open);
  await fire($("#standin-gap-cancel"), "click");
  assert.ok(!answering.open);
  assert.equal(document.activeElement, answerButton());

  // Saved: one request with the questions that wait, the answer and the topic. The dialog
  // closes, the questions leave the queue, the gap says they no longer wait, Answer and save
  // as FAQ… is off and focus is on Add a source….
  await fire(answerButton(), "click");
  assert.equal($("#standin-gap-text").value, "", "a new answer starts empty");
  const text = "Restart the EU ingestion workers: the runbook has the steps.";
  await type("#standin-gap-text", text);
  const sent = requests.length;
  await submit("#standin-gap-form", "#standin-gap-submit", "Saving…");
  assert.deepEqual(requests[sent], { method: "POST", path: gapPath });
  assert.deepEqual(bodies[sent], { ids: ["f1f1f1f1", "f2f2f2f2"], text, topic: "payments-release" });
  assert.ok(!answering.open);
  const queue = (await raw("GET", "/api/standin/queue")).body.queue.map((entry) => entry.id);
  assert.ok(!queue.includes("f1f1f1f1") && !queue.includes("f2f2f2f2"), JSON.stringify(queue));
  for (const li of questions()) assert.ok(words(li).endsWith("(no longer waits)"), words(li));
  assert.ok(answerButton().disabled, "nothing of the gap waits");
  assert.ok(hint().endsWith("None of these questions waits for you now."), hint());
  assert.equal(document.activeElement, sourceButton());
  assert.equal(lastToast(), "Saved your answer to the topic payments-release as an FAQ entry and marked 2 questions done");
  await view("waiting");
  assert.deepEqual(rows(), queue);
  const logged = (await raw("GET", "/api/standin/log")).body.log.filter((e) => e.id.startsWith("f"));
  for (const id of ["f1f1f1f1", "f2f2f2f2"]) {
    const entry = logged.find((e) => e.id === id);
    assert.equal(entry.answers[0].text, text, id);
    assert.ok(await loggedCard(id), `${id} shows in Messages`);
  }
  audit(card);
}

// ---------- answering from the queue ----------
// tests/ui.rs seeds alice's log as for the log cases, gives the stand-in the topic
// payments-release and signs alice in to the fake Work IQ CLI, which keeps what it posts.
async function answerCases() {
  const queued = rows;
  const answerOf = (id) => waitingIn(id)?.querySelector(".standin-answer");
  /// The selector of the part `name` of the reply to `id`, and the part.
  const at = (id, name) => `#standin-compose-${id}-${name}`;
  const part = (id, name) => $(at(id, name));
  const replyTo = (id) => $(`#standin-compose-${id}`);
  // Shows the question `id` in the reading pane and presses its Answer….
  const openAnswer = async (id) => {
    await openMessage(id);
    await fire(answerOf(id), "click");
  };
  const path = (id) => `/api/standin/queue/${id}/answer`;
  const toggle = async (sel, on) => {
    tick(sel, on);
    await fire($(sel), "change");
  };
  await S.loadStandin();
  assert.deepEqual(queued(), ["c3c3c3c3", "b2b2b2b2"]);

  // Answer… opens the reply in the reading pane, right under the stand-in's response, with
  // focus in it, and sends nothing. Bob asked as a peer, not in a Teams chat: his question can
  // only be saved, the hint says why, and the line by the buttons says it goes nowhere yet.
  // Escape hides the reply, Resume taking focus; unchanged, Discard drops it without asking,
  // and focus goes back to Answer….
  const C3 = "c3c3c3c3";
  await openMessage(C3);
  assert.deepEqual(requests.filter((r) => r.path === `/api/standin/queue/${C3}`), [
    { method: "GET", path: `/api/standin/queue/${C3}` },
  ]);
  let sent = requests.length;
  await openAnswer(C3);
  assert.equal(requests.length, sent, "opening a reply sends nothing");
  const bob = replyTo(C3);
  const children = waitingIn(C3).children;
  assert.equal(children.indexOf(bob), children.findIndex((n) => n.matches(".standin-response")) + 1, "the reply is under the response");
  assert.equal(answerOf(C3).getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, part(C3, "text"));
  assert.equal(textOf(at(C3, "h")), "Your answer to bob");
  assert.ok(part(C3, "send").disabled && !part(C3, "send").checked, "a peer's question can't be sent");
  assert.ok(textOf(at(C3, "send-hint")).startsWith("The question wasn't asked in a Teams chat but in bob"));
  assert.ok(part(C3, "topic-field").hidden, "the topic shows once Save to topic is ticked");
  assert.equal(textOf(at(C3, "to")), "Goes nowhere yet: tick Send to asker, Save to topic, or both.");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.equal(replyTo(C3), null, "Escape hides the reply");
  const hidden = $(`#standin-compose-${C3}-held`);
  assert.equal(words(hidden.querySelector("p")), "Your answer, not sent (empty).");
  assert.equal(document.activeElement, hidden.querySelector(".standin-compose-resume"));
  assert.equal(answerOf(C3).getAttribute("aria-expanded"), "false");
  await fire(hidden.querySelector(".standin-compose-drop"), "click");
  assert.ok(!$("#confirm-dialog").open, "an unchanged reply goes without asking");
  assert.equal($(`#standin-compose-${C3}-held`), null);
  assert.equal(document.activeElement, answerOf(C3));

  // Billing made a subject the stand-in never answers: Bob's question gets no draft. The
  // reply says why in the server's words, in place of Draft and Redraft, and asks nothing.
  await raw("POST", "/api/standin/never", { subject: "billing" });
  const never = await refusal("POST", "/api/standin/queue/c3c3c3c3/draft", {}, "never");
  await S.loadStandin();
  assert.equal(S.standinState.queue.find((e) => e.id === C3).no_draft, never);
  sent = requests.length;
  await openAnswer(C3);
  assert.ok(part(C3, "drafting").hidden, "no Draft to press");
  assert.ok(!part(C3, "never").hidden);
  assert.equal(textOf(at(C3, "never")), `No draft: ${never.charAt(0).toUpperCase()}${never.slice(1)}.`);
  assert.equal(requests.length, sent, "nothing is asked");
  await fire(part(C3, "cancel"), "click");
  assert.equal(replyTo(C3), null, "unchanged, Cancel drops it without asking");
  await raw("DELETE", "/api/standin/never/billing");
  await S.loadStandin();
  assert.equal(S.standinState.queue.find((e) => e.id === C3).no_draft, null);
  // Megan asked in a Teams chat: Send to asker is ticked, and the button says what it does.
  // Her chat is named, never by its raw ID, and the line by the buttons says where it goes.
  const B2 = "b2b2b2b2";
  await openAnswer(B2);
  const megan = replyTo(B2);
  const asked = (await raw("GET", "/api/standin/queue")).body.queue.find((e) => e.id === B2);
  assert.equal(asked.chat_name, "a group chat with Megan Bowen");
  assert.equal(asked.no_draft, null);
  assert.equal(textOf(at(B2, "h")), "Your answer to Megan Bowen");
  assert.ok(part(B2, "send").checked && !part(B2, "send").disabled);
  const unassisted = "Posts your answer as you in a group chat with Megan Bowen, quoting their question, without the stand-in's AI label.";
  assert.equal(textOf(at(B2, "send-hint")), unassisted);
  assert.ok(!words(megan).includes("19:design"), words(megan));
  assert.ok(!part(B2, "save").checked && !part(B2, "save").disabled);
  assert.equal(textOf(at(B2, "submit")), "Send to asker");
  assert.equal(textOf(at(B2, "to")), "Goes to Megan Bowen in a group chat with Megan Bowen, quoting their question.");
  assert.ok(part(B2, "submit").getAttribute("aria-describedby").split(" ").includes(`standin-compose-${B2}-to`));
  // The error and the buttons sit in the reply's footer, with where it goes.
  const footer = part(B2, "submit").closest(".standin-compose-footer");
  assert.ok(footer && footer.parentNode === megan);
  assert.ok(footer.contains(part(B2, "error")) && footer.contains(part(B2, "to")));

  // Draft fills Your answer with the stand-in's model's draft, busy while it drafts, and
  // shows the sources it used, here Alice's earlier answer, as the server names them. The
  // hints then say a send carries the AI label and that Alice reviewed it.
  const draftPath = `/api/standin/queue/b2b2b2b2/draft`;
  assert.equal(vm.runInContext(`requestLimit(${JSON.stringify(draftPath)})`, sandbox), 10 * 60 * 1000, "a draft waits for the model, not 15 s");
  const expected = (await raw("POST", draftPath, {})).body;
  assert.equal(expected.text, "Yes, I'll review it by Friday.");
  assert.ok(expected.sources.some((s) => s.from === "faq"), JSON.stringify(expected.sources));
  assert.ok(part(B2, "undo").hidden, "nothing to undo yet");
  assert.ok(part(B2, "sources").hidden);
  sent = requests.length;
  const drafting = fire(part(B2, "draft"), "click");
  assert.equal(textOf(at(B2, "draft")), "Drafting…");
  for (const name of ["draft", "redraft", "submit"]) assert.ok(held(part(B2, name)), `${name} waits`);
  assert.ok(part(B2, "text").readOnly, "Your answer waits for the draft");
  await drafting;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: draftPath }]);
  assert.deepEqual(bodies.at(-1), {});
  assert.equal(textOf(at(B2, "draft")), "Draft");
  assert.ok(free(part(B2, "submit")) && !part(B2, "text").readOnly);
  assert.equal(part(B2, "text").value, expected.text);
  assert.equal(document.activeElement, part(B2, "text"));
  assert.ok(!part(B2, "sources").hidden);
  const shownSources = part(B2, "sources").querySelectorAll("li").map((li) => words(li));
  // What it went without is said once: listed only where the Used line doesn't say it (#3803).
  const unsaid = (expected.left_out ?? []).filter((why) => !expected.used?.includes(why));
  assert.deepEqual(shownSources, [...expected.sources.map((s) => s.shown), ...unsaid].map(clean));
  assert.equal(textOf(at(B2, "send-hint")), "Posts your answer as you in a group chat with Megan Bowen, quoting their question, with the stand-in's AI label and a line saying you reviewed it: the stand-in's model drafted it.");
  assert.ok(!part(B2, "undo").hidden);

  // Redraft sends the note and the text as it is now, edits and all, and keeps the draft's
  // sources; Undo brings back the text from before it.
  const edited = `${expected.text} Thanks!`;
  await type(at(B2, "text"), edited);
  await type(at(B2, "note"), "shorter");
  sent = requests.length;
  const redrafting = fire(part(B2, "redraft"), "click");
  assert.equal(textOf(at(B2, "redraft")), "Redrafting…");
  await redrafting;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: draftPath }]);
  assert.deepEqual(bodies.at(-1), { note: "shorter", text: edited });
  assert.equal(part(B2, "text").value, "Yes, by Friday.");
  assert.deepEqual(part(B2, "sources").querySelectorAll("li").map((li) => words(li)), shownSources);
  await fire(part(B2, "undo"), "click");
  assert.equal(part(B2, "text").value, edited);
  assert.ok(part(B2, "undo").hidden, "one step back");
  assert.equal(document.activeElement, part(B2, "text"));

  // Context… shows what a draft reads (#2826), read from the agent once it is opened, not
  // before: each source a box, ticked as a draft reads it unless told otherwise. Unticked, the
  // draft goes without it, and the reply says what the draft used.
  const contextPath = `/api/standin/queue/${B2}/context`;
  const reads = (await raw("GET", contextPath)).body;
  assert.ok(reads.sources.some((s) => s.key === "thread"), JSON.stringify(reads));
  assert.ok(part(B2, "context").hidden);
  assert.equal(part(B2, "context-toggle").getAttribute("aria-expanded"), "false");
  assert.equal(part(B2, "context-toggle").getAttribute("aria-controls"), part(B2, "context").id);
  sent = requests.length;
  await fire(part(B2, "context-toggle"), "click");
  assert.deepEqual(requests.slice(sent), [{ method: "GET", path: contextPath }]);
  assert.ok(!part(B2, "context").hidden);
  assert.equal(part(B2, "context-toggle").getAttribute("aria-expanded"), "true");
  const sourceBoxes = () => part(B2, "context-body").querySelectorAll(".draft-context-sources input");
  // Then what the Drafts tab lets it look up: memory and the knowledge base, on at first (#3799).
  assert.deepEqual(reads.allowed.map((s) => s.key), ["memory", "knowledge"]);
  const all = [...reads.sources, ...reads.allowed];
  assert.deepEqual(part(B2, "context-body").querySelectorAll(".draft-context-sources label").map(words),
    all.map((s) => clean(s.default_on ? s.label : `${s.label} (you may add)`)));
  assert.deepEqual(sourceBoxes().map((b) => b.checked), all.map((s) => s.default_on));
  const threadBox = sourceBoxes().find((b) => b.getAttribute("data-source") === "thread");
  threadBox.checked = false;
  await fire(threadBox, "change");
  const without = (await raw("POST", draftPath, { context: { off: ["thread"] } })).body;
  assert.ok(without.used, JSON.stringify(without));
  sent = requests.length;
  await type(at(B2, "note"), "");
  await fire(part(B2, "draft"), "click");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: draftPath }]);
  assert.deepEqual(bodies.at(-1), { context: { off: ["thread"] } });
  assert.equal(words(part(B2, "sources").querySelector(".standin-compose-used")), clean(without.used));
  // Hidden and shown again, it keeps what was ticked, read once; Undo brings back the text.
  await fire(part(B2, "context-toggle"), "click");
  assert.ok(part(B2, "context").hidden);
  sent = requests.length;
  await fire(part(B2, "context-toggle"), "click");
  assert.equal(requests.length, sent, "read once");
  assert.equal(sourceBoxes().find((b) => b.getAttribute("data-source") === "thread").checked, false);
  await fire(part(B2, "undo"), "click");
  assert.equal(part(B2, "text").value, edited);
  const again = sourceBoxes().find((b) => b.getAttribute("data-source") === "thread");
  again.checked = true;
  await fire(again, "change");
  await fire(part(B2, "context-toggle"), "click");

  // A draft that fails keeps what was typed and says why, in the server's words.
  const broke = await raw("POST", draftPath, { note: "break the draft" });
  assert.equal(broke.status, 502, JSON.stringify(broke.body));
  await type(at(B2, "note"), "break the draft");
  await fire(part(B2, "draft"), "click");
  assert.equal(textOf(at(B2, "draft-error")), broke.body.error);
  assert.equal(part(B2, "text").value, edited, "what was typed stays");
  // Redraft says how the text should change: without a note it is refused by that field.
  const noNote = await refusal("POST", draftPath, { text: edited }, "note");
  await type(at(B2, "note"), "");
  await fire(part(B2, "redraft"), "click");
  shownAt(`standin-compose-${B2}-note`, noNote, megan);
  assert.equal(textOf(at(B2, "draft-error")), "");

  // A draft still working when its reply is discarded leaves the other replies alone: the next
  // question's reply is free at once, and the draft's failure shows nowhere. Changed, the
  // reply asks before it goes.
  await type(at(B2, "note"), "break the draft");
  const stale = fire(part(B2, "draft"), "click");
  assert.ok(part(B2, "text").readOnly);
  await confirming(part(B2, "cancel"), true, "Discard your answer?");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(replyTo(B2), null, "Discard drops it");
  await openAnswer(C3);
  assert.equal(textOf(at(C3, "draft")), "Draft");
  for (const name of ["draft", "redraft", "submit"]) assert.ok(free(part(C3, name)), `${name} is free`);
  assert.ok(!part(C3, "text").readOnly);
  await type(at(C3, "text"), "Mine.");
  await stale;
  assert.equal(textOf(at(C3, "draft-error")), "");
  assert.equal(part(C3, "text").value, "Mine.");
  assert.ok(!part(C3, "text").readOnly && free(part(C3, "draft")));
  await openMessage(B2);
  assert.equal(replyTo(B2), null, "the discarded reply stays gone");
  assert.equal($(`#standin-compose-${B2}-held`), null);
  await openMessage(C3);
  await confirming(part(C3, "cancel"), true, "Discard your answer?");
  assert.equal(document.activeElement, answerOf(C3));

  // Megan's reply starts afresh. Drafted, then emptied, Your answer is the owner's own again:
  // no AI label.
  await openAnswer(B2);
  assert.equal(part(B2, "text").value, "");
  assert.ok(part(B2, "undo").hidden);
  await fire(part(B2, "draft"), "click");
  assert.equal(part(B2, "text").value, expected.text);
  await type(at(B2, "text"), "");
  assert.equal(textOf(at(B2, "send-hint")), unassisted);
  assert.ok(part(B2, "sources").hidden);

  // Each refusal shows next to the field the server names, in its words, keeping what was
  // typed, and nothing is sent.
  const empty = await refusal("POST", path(B2), { text: "", send: true, topic: null }, "text");
  await submit(`#standin-compose-${B2}`);
  shownAt(`standin-compose-${B2}-text`, empty, replyTo(B2));
  const answer = "Yes: I'll review it on Thursday.";
  await type(at(B2, "text"), answer);
  await toggle(at(B2, "send"), false);
  assert.equal(textOf(at(B2, "submit")), "Send to asker");
  assert.equal(textOf(at(B2, "to")), "Goes nowhere yet: tick Send to asker, Save to topic, or both.");
  const neither = await refusal("POST", path(B2), { text: answer, send: false, topic: null }, "send");
  await submit(`#standin-compose-${B2}`);
  shownAt(`standin-compose-${B2}-send`, neither, replyTo(B2));
  assert.equal(part(B2, "text").value, answer, "what was typed stays");
  await toggle(at(B2, "send"), true);
  await toggle(at(B2, "save"), true);
  assert.ok(!part(B2, "topic-field").hidden);
  assert.equal(document.querySelector(`label[for="standin-compose-${B2}-topic"]`).textContent, "Topic");
  assert.deepEqual(part(B2, "topic").querySelectorAll("option").map((o) => o.value), ["payments-release"]);
  assert.equal(textOf(at(B2, "submit")), "Send and save");
  assert.equal(textOf(at(B2, "to")),
    "Goes to Megan Bowen in a group chat with Megan Bowen, quoting their question, and to the topic payments-release as an FAQ entry.");
  // A topic the stand-in no longer has (a page out of date, its topics too: a redraw keeps the
  // reply's topics as the page knows them).
  const info = S.standinState.info;
  S.standinState.info = { ...info, topics: [...info.topics, { name: "billing" }] };
  part(B2, "topic").append(S.el("option", { value: "billing", text: "billing" }));
  part(B2, "topic").value = "billing";
  const gone = await refusal("POST", path(B2), { text: answer, send: true, topic: "billing" }, "topic");
  await submit(`#standin-compose-${B2}`);
  shownAt(`standin-compose-${B2}-topic`, gone, replyTo(B2));
  assert.deepEqual(queued(), [C3, B2]);
  S.standinState.info = info;

  // Send and save: busy while it sends, then the reply goes, the question leaves Waiting for
  // you, the log shows the answer, and the next question shows with focus on its Answer….
  part(B2, "topic").value = "payments-release";
  sent = requests.length;
  await submit(`#standin-compose-${B2}`, at(B2, "submit"), "Sending…");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: path(B2) }]);
  assert.deepEqual(bodies.at(-1), { text: answer, send: true, topic: "payments-release", drafted: false });
  assert.equal((keys.at(-1) ?? "").length, 32, "a send carries an Idempotency-Key");
  assert.equal(replyTo(B2), null);
  assert.deepEqual(queued(), [C3]);
  assert.equal(document.activeElement, answerOf(C3));
  assert.equal(lastToast(), "Sent your answer to Megan Bowen and saved it to the topic payments-release");
  const logged = (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === B2);
  const [written] = logged.answers;
  assert.equal(written.text, answer);
  const meganLogged = words(await loggedCard(B2));
  const notes = `Your answer: ${answer} Written ${stamp(written.at_ms)}, sent to the asker `
    + `${stamp(written.sent.at * 1000)}, saved to the topic payments-release as an FAQ entry.`;
  assert.ok(meganLogged.includes(notes), meganLogged);
  assert.ok(meganLogged.includes(`Status: Marked done ${stamp(logged.done_ms)} Your answer:`), meganLogged);
  assert.ok(loggedIn(B2).querySelector(".standin-answers .standin-reply"));

  // Save to topic alone: the reply starts afresh, and the button says it saves. A drafted
  // answer is saved with the AI label: the hint says so, and the answer says it was drafted.
  await view("waiting");
  await openAnswer(C3);
  assert.equal(part(C3, "text").value, "");
  for (const name of ["text", "send", "note"]) assert.equal(textOf(at(C3, `${name}-error`)), "");
  assert.equal(part(C3, "note").value, "");
  assert.ok(part(C3, "undo").hidden && part(C3, "sources").hidden);
  assert.ok(!part(C3, "drafting").hidden && part(C3, "never").hidden);
  await type(at(C3, "text"), "The billing team owns it.");
  await fire(part(C3, "draft"), "click");
  assert.equal(part(C3, "text").value, "Yes, I'll review it by Friday.");
  await toggle(at(C3, "save"), true);
  assert.equal(textOf(at(C3, "save-hint")), "Adds the question and your answer to the topic's knowledge as an FAQ entry, with the AI label and a line saying you reviewed it, so the stand-in answers from it next time.");
  assert.equal(textOf(at(C3, "submit")), "Save to topic");
  assert.equal(textOf(at(C3, "to")), "Goes to the topic payments-release only, as an FAQ entry: nothing is sent to bob.");
  sent = requests.length;
  await submit(`#standin-compose-${C3}`, at(C3, "submit"), "Saving…");
  assert.equal(requests.length - sent, 1);
  assert.deepEqual(bodies.at(-1), { text: "Yes, I'll review it by Friday.", send: false, topic: "payments-release", drafted: true });
  assert.equal(replyTo(C3), null);
  assert.equal(lastToast(), "Saved your answer to the topic payments-release");
  assert.deepEqual((await raw("GET", "/api/standin/queue")).body.queue, []);
  assert.deepEqual(rows(), []);
  assert.ok($("#standin-messages li.empty"), "Waiting for you says nothing waits");
  assert.equal(document.activeElement, $("#standin-messages"));
  const bobLogged = words(await loggedCard(C3));
  assert.ok(bobLogged.includes("saved to the topic payments-release as an FAQ entry."), bobLogged);
  assert.ok(!bobLogged.includes("sent to the asker"), bobLogged);
}

// ---------- Where it listens ----------
/// Polls with a long history (#2784), on the open Where it listens tab, `info` as the agent
/// gave it: 28 chats with no name of their own (17 group, 8 meeting and 3 1:1 chats, as an
/// owner's boss held over three days), the listed chat Design review, one chat read over 24 h
/// ago and a gap. Polls sums them up, gives a line per kind and one to the named chat, and
/// folds their table behind Show reads…, which opens and folds it from the keyboard and says
/// whether it is open. `info` is the tab's again after.
async function pollHistoryCase(info) {
  const { audit } = auditing();
  const now = Date.now();
  const ago = (minutes) => Math.floor((now - minutes * 60_000) / 1000) * 1000;
  const UNNAMED = { group: "a group chat", meeting: "a meeting chat", "one-on-one": "a 1:1 chat" };
  const kinds = [...Array(17).fill("group"), ...Array(8).fill("meeting"), ...Array(3).fill("one-on-one")];
  const listed = { id: "19:design@thread.v2", kind: "group", name: "Design review", at_ms: ago(5) };
  const unnamed = kinds.map((kind, i) => ({ id: `19:chat${i}@thread.v2`, kind, name: UNNAMED[kind], at_ms: ago(30 + i * 40) }));
  const old = { id: "19:old@thread.v2", kind: "group", name: "a group chat", at_ms: ago(30 * 60) };
  const gap = { from_ms: ago(300), to_ms: ago(240) };
  const polls = {
    ...info.polls, last_ms: listed.at_ms, service: true, overdue_ms: null,
    read: [listed, ...unnamed, old], gaps: [gap, { from_ms: ago(50 * 60), to_ms: ago(49 * 60) }],
  };
  // What the stand-in's log holds of those places, which Show reads… counts as what the polls
  // found: the listed chat's questions by its ID in other case, one too old to count, one in an
  // unnamed chat and a peer's question, which is no chat's.
  const log = S.standinState.log;
  S.standinState.log = {
    ...log,
    log: [
      { where: listed.id.toUpperCase(), decision: "answer", at_ms: ago(6) },
      { where: listed.id, decision: "answer", practice: { answer: "Friday" }, at_ms: ago(7) },
      { where: listed.id, decision: "skip", at_ms: ago(8) },
      { where: listed.id, decision: "answer", posting: { result: "dry-run" }, at_ms: ago(10) },
      { where: listed.id, decision: "answer", posting: { result: "failed", at: ago(11) / 1000, error: "403" }, at_ms: ago(11) },
      { where: listed.id, decision: "take-message", at_ms: ago(25 * 60) },
      { where: unnamed[0].id, decision: "take-message", at_ms: ago(31) },
      { where: "bob", decision: "answer", at_ms: ago(9) },
    ],
  };
  S.standinState.info = { ...info, polls };
  S.renderStandinRead();
  const toggle = $("#standin-read-toggle");
  const history = $("#standin-read-history");
  assert.equal(textOf("#standin-read-h"), "Polls");
  assert.equal(textOf("#standin-read-when"), `Last poll ${stamp(listed.at_ms)}, by the agent's sign-in service: 1 chat read.`);
  assert.equal(textOf("#standin-read-summary"), "Last 24 h: 29 chats (18 group, 8 meeting, 3 1:1) read, not running when polls "
    + `were due ${stamp(gap.from_ms)} to ${stamp(gap.to_ms)}. 1 more read before then.`);
  // Three kind lines, each with how many and the newest read, and one for the named chat.
  assert.deepEqual(document.querySelectorAll("#standin-read-list li").map(words), [
    `Design review Group chat, read ${stamp(listed.at_ms)}`,
    `17 group chats last read ${stamp(unnamed[0].at_ms)}`,
    `8 meeting chats last read ${stamp(unnamed[17].at_ms)}`,
    `3 1:1 chats last read ${stamp(unnamed[25].at_ms)}`,
  ]);
  // Folded, the section is its summary, its lines and the button: no table yet.
  assert.equal(toggle.localName, "button");
  assert.equal(toggle.textContent, "Show reads…");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(toggle.getAttribute("aria-controls"), "standin-read-history");
  assert.ok(history.hidden && history.children.length === 0, "the reads stay folded until Show reads… is pressed");
  assert.ok(stops($("#standin-panel-listening")).includes(toggle), "the keyboard reaches Show reads…");
  audit($("#standin-panel-listening"));

  // Opened (Enter or Space on the button, which the browser makes a click): a table of the
  // last 24 h's reads, a row per place, last first; the focus stays on the button.
  toggle.focus();
  await fire(toggle, "click");
  assert.equal(document.activeElement, toggle);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  assert.equal(toggle.textContent, "Hide reads");
  assert.ok(!history.hidden);
  const table = history.querySelector("table");
  assert.equal(words(table.querySelector("caption")), "Read in the last 24 h, last first");
  assert.deepEqual(table.querySelectorAll("thead th").map(words), ["Place", "Kind", "Last read", "Found"]);
  const rows = table.querySelectorAll("tbody tr").map(words);
  assert.equal(rows.length, 29, "a row for each place read in the last 24 h, none for the one before");
  assert.equal(rows[0], `Design review Group chat ${stamp(listed.at_ms)} 5 questions: 1 answered, 1 would have answered, `
    + "1 not posted (dry run), 1 not posted (posting failed), 1 skipped", "a reply that wasn't posted doesn't count as answered");
  assert.equal(rows[1], `a group chat Group chat ${stamp(unnamed[0].at_ms)} 1 question: 1 message taken`);
  assert.equal(rows[28], `a 1:1 chat 1:1 chat ${stamp(unnamed[27].at_ms)} No question`);
  assert.equal(history.querySelector(".standin-read-table").getAttribute("aria-label"), "Chats and channels read in the last 24 h");
  audit($("#standin-panel-listening"));
  // Drawn again (a live update) with the focus in the table, the new table keeps it; with the
  // log not read, what was found isn't known.
  history.querySelector(".standin-read-table").focus();
  S.standinState.log = null;
  S.renderStandinRead();
  assert.equal(document.activeElement, history.querySelector(".standin-read-table"));
  assert.equal(words(history.querySelector("tbody tr")), `Design review Group chat ${stamp(listed.at_ms)} Not known: the log isn't read`);
  S.standinState.log = log;
  // It stays open as the tab draws again, and folds again with the button.
  S.renderStandinRead();
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  toggle.focus();
  await fire(toggle, "click");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(toggle.textContent, "Show reads…");
  assert.ok(history.hidden && history.children.length === 0);

  // At the most the agent keeps, 50, the table lists 30 and says how many more.
  const fifty = Array.from({ length: 50 }, (_, i) => ({ id: `19:many${i}@thread.v2`, kind: "meeting", name: "a meeting chat", at_ms: ago(5 + i) }));
  S.standinState.info = { ...info, polls: { ...polls, read: fifty, gaps: [] } };
  S.renderStandinRead();
  assert.equal(textOf("#standin-read-summary"), "Last 24 h: 50 chats (50 meeting) read, no gaps.");
  // An outage still going on, which joins the gaps only once polls resume, isn't "no gaps".
  S.standinState.info = { ...info, polls: { ...polls, read: fifty, gaps: [], overdue_ms: ago(20) } };
  S.renderStandinRead();
  assert.equal(textOf("#standin-read-summary"), `Last 24 h: 50 chats (50 meeting) read, no poll since one was due ${stamp(ago(20))}.`);
  S.standinState.info = { ...info, polls: { ...polls, overdue_ms: ago(20) } };
  S.renderStandinRead();
  assert.equal(textOf("#standin-read-summary"), `Last 24 h: 29 chats (18 group, 8 meeting, 3 1:1) read, no poll since one was due ${stamp(ago(20))}; `
    + `not running when polls were due ${stamp(gap.from_ms)} to ${stamp(gap.to_ms)}. 1 more read before then.`);
  S.standinState.info = { ...info, polls: { ...polls, read: fifty, gaps: [] } };
  S.renderStandinRead();
  assert.deepEqual(document.querySelectorAll("#standin-read-list li").map(words), [`50 meeting chats last read ${stamp(fifty[0].at_ms)}`]);
  await fire(toggle, "click");
  assert.equal(history.querySelectorAll("tbody tr").length, 30);
  assert.equal(words(history.querySelector("p")), "And 20 more read earlier in the last 24 h.");
  await fire(toggle, "click");

  S.standinState.info = info;
  S.renderStandinRead();
}

// tests/ui.rs signs alice in to the fake Work IQ CLI in its teams mode (the teams Payments and
// Platform; the group chats Design review and Megan Bowen, Sam Lee, and the meeting chat
// Weekly sync), watches the channel Platform / General through `proofkin standin channel
// add`, and writes polls that read the Design review chat, that channel and a 1:1 chat.
async function listeningCases() {
  const PAYMENTS = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
  const PLATFORM = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
  const BRIEF = "Designers ask here about <b>dates</b> 🎨";
  const listeningPath = "/api/standin/listening";
  const listening = async () => (await raw("GET", listeningPath)).body;
  const modeOf = (name) => $(`select[aria-label="Mode in ${name}"]`);
  const whenOf = (name) => $(`select[aria-label="When it answers in ${name}"]`);
  /// Picks `value` in the select `select`, as the browser does.
  const choose = async (select, value) => {
    assert.ok(select.querySelectorAll("option").some((o) => o.value === value), `${select.getAttribute("aria-label")} offers ${value}`);
    select.value = value;
    await fire(select, "change");
  };
  /// The listed chats, teams and channels as the tab shows them: name, mode, when.
  const listed = () => document.querySelectorAll("#standin-listened-list li.standin-entry").map((li) => [
    li.querySelector(".standin-entry-head").textContent,
    li.querySelector("select.standin-listen-mode").value,
    li.querySelector("select.standin-listen-when").value,
  ]);
  const found = () => document.querySelectorAll("#standin-find-list li.standin-found .standin-entry-head").map((n) => n.textContent);
  /// The listed place called `name`, and what it answers from there as the tab shows it.
  const entryOf = (name) => modeOf(name).closest("li.standin-entry");
  const answersOf = (name) => {
    const li = entryOf(name);
    const pickList = li.querySelector("fieldset.standin-topic-pick");
    return {
      topics: li.querySelector("select.standin-place-topics").value,
      picked: pickList.hidden ? null : pickList.querySelectorAll("input.standin-place-topic").filter((c) => c.checked).map((c) => c.value),
      hint: li.querySelector("select.standin-place-topics").parentNode.querySelector("span.muted.small").textContent,
      off: li.querySelector("select.standin-place-off-subject").value,
      brief: li.querySelector("textarea.standin-place-brief").value,
    };
  };
  /// Ticks the topic `topic` of the pick of the place `name`, as the browser does.
  const tickTopic = async (name, topic, on = true) => {
    const box = entryOf(name).querySelectorAll("input.standin-place-topic").find((c) => c.value === topic);
    assert.ok(box, `${name} offers the topic ${topic}`);
    box.checked = on;
    await fire(box, "change");
  };
  /// The count under the brief of the control `id`, and whether it warns.
  const countOf = (id) => [$(`#${id}-count`).textContent, $(`#${id}-count`).className.includes("warn-text")];
  /// The mention names' chips (#1849), as the tab shows them.
  const mentionChips = () => document.querySelectorAll("#standin-mention-list li.form-chip .form-chip-text").map((n) => n.textContent);

  // The card's Last poll says which chats and channels the polls read, and when.
  await S.loadStandin();
  let info = await saved();
  const read = info.polls.read;
  assert.deepEqual(read.map((place) => place.name), ["a group chat", "Platform / General", "a 1:1 chat"]);
  let shown = textOf("#standin");
  assert.ok(shown.includes(`Last poll ${stamp(info.polls.last_ms)}, by an agent you started yourself`), shown);
  assert.ok(shown.includes(`It read, last first: ${read.map((place) => `${place.name}, ${stamp(place.at_ms)}`).join("; ")}.`), shown);

  // The tab sits beside the others and shows the settings as saved: the default for chats not
  // listed, no mention names, and the channel `channel add` watches, as the CLI set it.
  await fire($("#standin-open"), "click");
  assert.deepEqual(document.querySelectorAll("#standin-tabs [role=tab]").map((t) => t.textContent),
    ["General", "Topics", "Where it listens", "Who and limits", "Drafts", "Try it"]);
  await fire($("#standin-tab-listening"), "click");
  assert.ok(!$("#standin-panel-listening").hidden && $("#standin-panel-general").hidden);
  assert.equal($("#standin-tab-listening").getAttribute("aria-selected"), "true");
  assert.equal(document.querySelector('input[name="standin-unlisted"]:checked').value, "one-on-one-and-mentions");
  assert.equal($("#standin-mention-names").value, "");
  assert.deepEqual(mentionChips(), []);
  assert.equal(textOf("#standin-mention-list"), "None yet: only Teams @mentions count.");
  assert.ok(!$("#standin-find-section").open, "adding a place is a section of its own, folded while places are listed");
  assert.equal(textOf("#standin-listening-unsaved"), "");
  assert.equal(textOf("#standin-mention-names-hint"), "Names besides your display name, Alice Smith, separated by commas. Once you "
    + "add one, in a chat set to When I'm mentioned, a message that names it or your display name as whole words counts as "
    + "mentioning you; without any, only Teams @mentions count.");
  assert.deepEqual(info.listening.channels.map((c) => [c.team, c.channel, c.team_id, c.looked_up]),
    [["Platform", "General", PLATFORM, true]]);
  assert.deepEqual(listed(), [["Platform / General", "mentioned", "away"]]);
  assert.equal(textOf("#standin-listened-list li.standin-entry p"), "Channel of the team Platform");
  assert.deepEqual(modeOf("Platform / General").querySelectorAll("option").map((o) => [o.value, o.textContent]),
    [["off", "Off"], ["mentioned", "When I'm mentioned"], ["any-question", "Any question to the group (labeled AI)"]]);
  assert.deepEqual(whenOf("Platform / General").querySelectorAll("option").map((o) => [o.value, o.textContent]),
    [["away", "While I'm away"], ["always", "Always (labeled AI)"]]);
  // What it answers from there: a channel `channel add` set without --topics takes its team's
  // topics, which, its team not listed, are all of them; off them, the default for its mode;
  // no brief. Each field is labelled, its hint and error tied to it.
  assert.deepEqual(optionsOf("#standin-channels-0-topics"),
    [["team", "Its team's topics"], ["all", "All topics"], ["pick", "Topics I pick"]]);
  assert.deepEqual(optionsOf("#standin-channels-0-off-subject"),
    [["stay-quiet", "Stay quiet"], ["take-message", "Take a message (default for its mode)"]]);
  assert.deepEqual(answersOf("Platform / General"), {
    topics: "team", picked: null, hint: "Its team isn't listed, so it answers from all topics.", off: "take-message", brief: "",
  });
  for (const [id, label] of [["topics", "Answers from"], ["off-subject", "Off-subject questions"], ["brief", "Brief (optional)"]]) {
    const control = `standin-channels-0-${id}`;
    assert.equal(words(document.querySelector(`label[for="${control}"]`)), label);
    assert.ok($(`#${control}`).getAttribute("aria-describedby").split(" ").includes(`${control}-error`));
  }
  assert.deepEqual(countOf("standin-channels-0-brief"), ["0 of 1,000 characters", false]);
  // Polls, in the tab (#2784): the last poll and what it read, the last 24 h in a line, a line per
  // kind of chat with no name and per named place, and the table of them folded.
  const readLines = () => document.querySelectorAll("#standin-read-list li").map(words);
  assert.equal(textOf("#standin-read-when"), `Last poll ${stamp(info.polls.last_ms)}, by an agent you started yourself: 1 chat read.`);
  assert.equal(textOf("#standin-read-summary"), "Last 24 h: 2 chats (1 group, 1 1:1) and 1 channel read, no gaps.");
  assert.deepEqual(readLines(), [
    `1 group chat last read ${stamp(read[0].at_ms)}`,
    `Platform / General Channel, read ${stamp(read[1].at_ms)}`,
    `1 1:1 chat last read ${stamp(read[2].at_ms)}`,
  ]);
  assert.ok(!$("#standin-read-toggle").hidden && $("#standin-read-history").hidden);
  await pollHistoryCase(info);
  assert.equal(await submit("#standin-listening-form"), 0, "an unchanged form sends nothing");
  assert.equal(lastToast(), "Nothing to save: no setting changed");

  // Search lists your group and meeting chats through Work IQ; what is typed narrows them.
  let sent = requests.length;
  await submit("#standin-find-form", "#standin-find-submit", "Searching…");
  assert.deepEqual(requests.slice(sent), [{ method: "GET", path: "/api/standin/chats" }]);
  const chats = (await raw("GET", "/api/standin/chats")).body.chats;
  assert.deepEqual(found(), chats.map((chat) => chat.name));
  assert.deepEqual(found(), ["Design review", "Weekly sync", "Megan Bowen, Sam Lee"]);
  assert.deepEqual(document.querySelectorAll("#standin-find-list li.standin-found p").map((p) => p.textContent),
    ["Group chat", "Meeting chat", "Group chat"]);
  assert.equal(textOf("#standin-find-status"), "3 chats found.");
  await type("#standin-find-text", "MEGAN");
  sent = requests.length;
  await submit("#standin-find-form", "#standin-find-submit", "Searching…");
  assert.deepEqual(requests.slice(sent), [{ method: "GET", path: "/api/standin/chats?search=MEGAN" }]);
  assert.deepEqual(found(), ["Megan Bowen, Sam Lee"]);
  assert.equal(textOf("#standin-find-status"), "1 chat found.");
  await type("#standin-find-text", "design");
  await submit("#standin-find-form");
  assert.deepEqual(found(), ["Design review"]);

  // Add lists it, listening when you're mentioned while you're away, saving nothing yet;
  // its mode and when it answers are then set in the list.
  await fire($('button[aria-label="Add Design review"]'), "click");
  assert.deepEqual(listed(), [["Design review", "mentioned", "away"], ["Platform / General", "mentioned", "away"]]);
  assert.equal(document.activeElement, modeOf("Design review"));
  assert.equal(textOf("#standin-listened-status"), "Design review added: set how it listens there, then save changes.");
  assert.equal(textOf("#standin-listening-unsaved"), "Unsaved changes on this tab");
  // Each place is a compact row (#1849): its name and what it is beside its mode, when it
  // answers and Remove; what it answers from there comes under it.
  const row = entryOf("Design review").querySelector(".standin-place-row");
  assert.ok(row.contains(modeOf("Design review")) && row.contains(whenOf("Design review"))
    && row.contains($('button[aria-label="Remove Design review"]')));
  assert.equal(words(row.querySelector(".standin-place-what")), "Design review Group chat");
  assert.ok(!row.contains($("#standin-chats-0-topics")) && entryOf("Design review").contains($("#standin-chats-0-topics")));
  const added = $('button[aria-label="Design review is listed"]');
  assert.ok(added.disabled && added.textContent === "Listed", "a listed chat can't be added twice");
  assert.deepEqual((await listening()).chats, [], "adding saves nothing");
  await choose(modeOf("Design review"), "any-question");
  await choose(whenOf("Design review"), "always");
  // Off-subject questions follow its mode until picked: where it answers any question, it
  // stays quiet. Answers from all topics, or a pick of the stand-in's; none picked only takes
  // messages.
  assert.deepEqual(optionsOf("#standin-chats-0-topics"), [["all", "All topics"], ["pick", "Topics I pick"]]);
  assert.deepEqual(optionsOf("#standin-chats-0-off-subject"),
    [["stay-quiet", "Stay quiet (default for its mode)"], ["take-message", "Take a message"]]);
  assert.deepEqual(answersOf("Design review"), {
    topics: "all", picked: null, hint: "Every topic the stand-in has, and those you add later.", off: "stay-quiet", brief: "",
  });
  await choose($("#standin-chats-0-topics"), "pick");
  assert.deepEqual(entryOf("Design review").querySelectorAll("input.standin-place-topic").map((c) => c.value),
    ["payments-release", "onboarding"]);
  assert.equal(words(entryOf("Design review").querySelector("legend")), "Topics it answers from in Design review");
  assert.equal(answersOf("Design review").hint, "No topic picked: it only takes messages there.");
  await tickTopic("Design review", "onboarding");
  assert.deepEqual(answersOf("Design review"), {
    topics: "pick", picked: ["onboarding"], hint: "It answers only from onboarding there.", off: "stay-quiet", brief: "",
  });
  // The browser's querySelectorAll gives a NodeList, which has no filter or map, where the
  // fake page gives an array: the script makes an array of it before picking the ticked ones.
  assert.doesNotMatch(fs.readFileSync(path.join(ui, "standin.js"), "utf8"),
    /querySelectorAll\([^)]*\)\s*\.\s*(?:filter|map|find|findIndex|some|every|reduce|flatMap|at|includes|indexOf)\(/);
  // The brief is kept as typed, markup and all, and counted in characters as the API counts
  // them: the emoji is one, not its two UTF-16 units.
  await type("#standin-chats-0-brief", BRIEF);
  assert.deepEqual(countOf("standin-chats-0-brief"), ["39 of 1,000 characters", false]);
  assert.equal(entryOf("Design review").querySelectorAll("b").length, 0, "the brief is text, not markup");

  // Teams: one found by a search, its channels shown under it, one of them added; and the
  // team itself, set to Off.
  await pick("standin-find-what", "teams");
  await type("#standin-find-text", "pay");
  sent = requests.length;
  await submit("#standin-find-form", "#standin-find-submit", "Searching…");
  assert.deepEqual(requests.slice(sent), [{ method: "GET", path: "/api/standin/teams?search=pay" }]);
  assert.deepEqual(found(), ["Payments"]);
  assert.equal(textOf("#standin-find-status"), "1 team found.");
  assert.equal($('button[aria-label="Channels of Payments"]').getAttribute("aria-expanded"), "false");
  sent = requests.length;
  await fire($('button[aria-label="Channels of Payments"]'), "click");
  assert.deepEqual(requests.slice(sent), [{ method: "GET", path: `/api/standin/teams/${PAYMENTS}/channels` }]);
  assert.equal($('button[aria-label="Channels of Payments"]').getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, $('button[aria-label="Channels of Payments"]'));
  assert.deepEqual(document.querySelectorAll("#standin-find-list li.standin-found-channel .standin-grow").map((n) => n.textContent),
    ["General", "Releases"]);
  assert.equal(textOf("#standin-find-status"), "Payments has 2 channels you can see.");
  // A channel people outside your organization can read says that questions there get only
  // take-a-message replies, in the server's words, and so does its entry once listed.
  const only = (await raw("GET", `/api/standin/teams/${PAYMENTS}/channels`)).body.channels[1].take_messages_only;
  assert.ok(only.startsWith("Questions there get only take-a-message replies: "), only);
  assert.deepEqual(document.querySelectorAll("#standin-find-list li.standin-found-channel").map((li) =>
    li.querySelector(".standin-readers")?.textContent ?? null), [null, only]);
  await fire($('button[aria-label="Add Payments / Releases"]'), "click");
  const releasesEntry = modeOf("Payments / Releases").closest("li.standin-entry");
  assert.equal(releasesEntry.querySelector("p.standin-readers").textContent, only);
  assert.equal(document.querySelectorAll("#standin-listened-list .standin-readers").length, 1);
  await choose(modeOf("Payments / Releases"), "any-question");
  await choose(whenOf("Payments / Releases"), "always");
  await fire($('button[aria-label="Add the team Payments"]'), "click");
  assert.ok(!whenOf("Payments").disabled);
  await choose(modeOf("Payments"), "off");
  assert.ok(whenOf("Payments").disabled, "when it answers means nothing where it is off");
  assert.deepEqual(listed(), [
    ["Design review", "any-question", "always"],
    ["Payments", "off", "away"],
    ["Platform / General", "mentioned", "away"],
    ["Payments / Releases", "any-question", "always"],
  ]);

  // Remove takes one out of the list, and it can be added again.
  await fire($('button[aria-label="Remove Payments"]'), "click");
  assert.deepEqual(listed().map(([name]) => name), ["Design review", "Platform / General", "Payments / Releases"]);
  assert.equal(textOf("#standin-listened-status"), "Payments removed: save changes to stop listening there.");
  assert.equal(document.activeElement, modeOf("Platform / General"), "focus goes to the next one");
  await fire($('button[aria-label="Add the team Payments"]'), "click");
  await choose(modeOf("Payments"), "off");

  // A channel without topics of its own takes its team's, as the team's pick says them; an
  // Off-subject choice, once made, no longer follows its mode.
  assert.equal(answersOf("Payments / Releases").hint, "As its team Payments does: all topics.");
  assert.equal(answersOf("Payments / Releases").off, "stay-quiet");
  await choose($("#standin-teams-0-topics"), "pick");
  await tickTopic("Payments", "payments-release");
  assert.equal(answersOf("Payments / Releases").hint, "As its team Payments does: payments-release.");
  await choose($("#standin-channels-1-off-subject"), "take-message");
  await choose(modeOf("Payments / Releases"), "mentioned");
  await choose(modeOf("Payments / Releases"), "any-question");
  assert.equal(answersOf("Payments / Releases").off, "take-message");
  // The default for chats not listed, and mention names: one the server refuses shows next
  // to the field in its words, keeping what was typed and saving nothing.
  await pick("standin-unlisted", "one-on-one");
  await type("#standin-mention-names", "Belton, B");
  const why = await refusal("PUT", listeningPath, { mention_names: ["Belton", "B"] }, "mention_names");
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  shownAt("standin-mention-names", why);
  assert.equal($("#standin-mention-names").value, "Belton, B", "what was typed stays");
  assert.equal(listed().length, 4, "the list stays as set");
  assert.deepEqual((await listening()).mention_names, [], "a refused change saves nothing");

  // A brief over 1,000 characters: the count says so as it is typed, and the server's refusal
  // shows next to it, keeping what was typed and saving nothing. 1,000 two-byte ones are fine.
  await type("#standin-mention-names", "Belton, BA");
  await type("#standin-channels-1-brief", "é".repeat(1001));
  assert.deepEqual(countOf("standin-channels-1-brief"), ["1,001 of 1,000 characters: 1 too many", true]);
  const tooLong = await refusal("PUT", listeningPath, {
    channels: [{ team: "Platform", channel: "General" }, { team: "Payments", channel: "Releases", brief: "é".repeat(1001) }],
  }, "channels[1].brief");
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  shownAt("standin-channels-1-brief", tooLong);
  assert.equal($("#standin-channels-1-brief").value, "é".repeat(1001), "what was typed stays");
  assert.deepEqual((await listening()).chats, [], "a refused change saves nothing");
  await type("#standin-channels-1-brief", "é".repeat(1000));
  assert.deepEqual(countOf("standin-channels-1-brief"), ["1,000 of 1,000 characters", false]);
  // Spaces and line breaks around it don't count, as the API trims them before counting.
  await type("#standin-channels-1-brief", ` ${"é".repeat(1000)}\r\n`);
  assert.deepEqual(countOf("standin-channels-1-brief"), ["1,000 of 1,000 characters", false]);
  await type("#standin-channels-1-brief", "é".repeat(1000));

  // Saved: each setting whole, the channel `channel add` set among the channels as the API gave
  // it, and what each place answers from there: its pick of topics, or none of its own (null),
  // its Off-subject choice, or none (null: the default for its mode), its brief, its
  // thresholds, tone and reactions, none of its own (null) here, and no style note.
  await type("#standin-mention-names", "Belton, BA");
  sent = requests.length;
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  assert.deepEqual(requests[sent], { method: "PUT", path: listeningPath });
  const longest = "é".repeat(1000);
  const none = { post_at: null, draft_at: null, tone: null, style: "", reactions: null, status: "practice" };
  assert.deepEqual(bodies[sent], {
    unlisted_chats: "one-on-one",
    mention_names: ["Belton", "BA"],
    chats: [{
      id: "19:design@thread.v2", name: "Design review", kind: "group", mode: "any-question", when: "always",
      topics: ["onboarding"], off_subject: null, brief: BRIEF, ...none,
    }],
    teams: [{ id: PAYMENTS, name: "Payments", mode: "off", when: "away", topics: ["payments-release"], off_subject: null, brief: "", ...none }],
    channels: [
      {
        team: "Platform", team_id: PLATFORM, channel: "General", channel_id: "19:platgeneral@thread.tacv2", mode: "mentioned", when: "away",
        topics: null, off_subject: null, brief: "", ...none,
      },
      {
        team: "Payments", team_id: PAYMENTS, channel: "Releases", channel_id: "19:releases0a1b2c@thread.tacv2", mode: "any-question", when: "always",
        topics: null, off_subject: "take-message", brief: longest, ...none,
      },
    ],
  });
  assert.equal(lastToast(), "Where it listens saved");
  assert.equal(dialog.querySelectorAll('[aria-invalid="true"]').length, 0);
  const now = await listening();
  assert.equal(now.unlisted_chats, "one-on-one");
  assert.deepEqual(now.mention_names, ["Belton", "BA"]);
  assert.deepEqual(now.chats.map((c) => [c.name, c.kind, c.mode, c.when, c.topics, c.off_subject, c.brief]),
    [["Design review", "group", "any-question", "always", ["onboarding"], null, BRIEF]]);
  assert.deepEqual(now.teams.map((t) => [t.id, t.mode, t.topics]), [[PAYMENTS, "off", ["payments-release"]]]);
  assert.deepEqual(now.channels.map((c) => [c.team, c.channel, c.mode, c.when, c.topics, c.off_subject, c.brief]), [
    ["Platform", "General", "mentioned", "away", null, null, ""],
    ["Payments", "Releases", "any-question", "always", null, "take-message", longest],
  ]);
  assert.deepEqual(listed(), [
    ["Design review", "any-question", "always"],
    ["Payments", "off", "away"],
    ["Platform / General", "mentioned", "away"],
    ["Payments / Releases", "any-question", "always"],
  ]);
  // The tab shows what was saved.
  assert.deepEqual(answersOf("Design review"), {
    topics: "pick", picked: ["onboarding"], hint: "It answers only from onboarding there.", off: "stay-quiet", brief: BRIEF,
  });
  assert.deepEqual(answersOf("Payments / Releases"), {
    topics: "team", picked: null, hint: "As its team Payments does: payments-release.", off: "take-message", brief: longest,
  });
  // The names typed are chips once saved (#1849), and the field is empty for more.
  assert.deepEqual(mentionChips(), ["Belton", "BA"]);
  assert.equal($("#standin-mention-names").value, "");
  assert.equal(document.querySelector('input[name="standin-unlisted"]:checked').value, "one-on-one");
  assert.equal(textOf("#standin-listening-unsaved"), "", "once saved, nothing is unsaved");
  assert.equal(await submit("#standin-listening-form"), 0, "a saved form sends nothing");

  // A chip's button takes its name off, and Add names adds what is typed, each once whatever its
  // case, saving nothing until Save changes, which sends the chips and what is typed but not
  // added yet, as Enter in the field does.
  await fire($('button[aria-label="Remove mention name BA"]'), "click");
  assert.deepEqual(mentionChips(), ["Belton"]);
  assert.equal(document.activeElement, $('button[aria-label="Remove mention name Belton"]'));
  assert.equal(textOf("#standin-mention-status"), "BA removed: save changes to stop counting it.");
  assert.equal(textOf("#standin-listening-unsaved"), "Unsaved changes on this tab");
  await confirming($("#standin-close"), false, "Discard your changes?");
  assert.ok(dialog.open, "removing a chip without typing still needs saving");
  await type("#standin-mention-names", "belton, Bel A");
  sent = requests.length;
  await fire($("#standin-mention-add"), "click");
  assert.equal(requests.length, sent, "adding a name saves nothing");
  assert.deepEqual(mentionChips(), ["Belton", "Bel A"]);
  assert.equal($("#standin-mention-names").value, "");
  assert.equal(document.activeElement, $("#standin-mention-names"));
  assert.equal(textOf("#standin-mention-status"), "Bel A added: save changes to keep it.");
  assert.deepEqual((await listening()).mention_names, ["Belton", "BA"]);
  await type("#standin-mention-names", "AB");
  sent = requests.length;
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  assert.deepEqual(bodies[sent].mention_names, ["Belton", "Bel A", "AB"]);
  assert.deepEqual((await listening()).mention_names, ["Belton", "Bel A", "AB"]);
  assert.deepEqual(mentionChips(), ["Belton", "Bel A", "AB"]);
  assert.equal(textOf("#standin-listening-unsaved"), "");
  // Back to the names the rest of these cases, and tests/ui.rs, expect: two chips taken off, and
  // a name typed, saved with the one left.
  await fire($('button[aria-label="Remove mention name AB"]'), "click");
  assert.equal(document.activeElement, $('button[aria-label="Remove mention name Bel A"]'));
  await fire($('button[aria-label="Remove mention name Bel A"]'), "click");
  assert.deepEqual(mentionChips(), ["Belton"]);
  await type("#standin-mention-names", "BA");
  sent = requests.length;
  await submit("#standin-listening-form");
  assert.deepEqual(bodies[sent].mention_names, ["Belton", "BA"]);
  assert.deepEqual(mentionChips(), ["Belton", "BA"]);

  // Polls now names the chat it read by its name, as it is listed, on a line of its own.
  info = await saved();
  assert.equal(info.polls.read[0].name, "Design review");
  assert.deepEqual(readLines(), [
    `Design review Group chat, read ${stamp(read[0].at_ms)}`,
    `Platform / General Channel, read ${stamp(read[1].at_ms)}`,
    `1 1:1 chat last read ${stamp(read[2].at_ms)}`,
  ]);
  shown = textOf("#standin");
  assert.ok(shown.includes(`It read, last first: Design review, ${stamp(read[0].at_ms)};`), shown);

  // Cancel asks before dropping what wasn't saved: the dialog opens again on what is.
  await choose(modeOf("Design review"), "off");
  await type("#standin-chats-0-brief", "Not saved");
  await confirming($("#standin-listening-cancel"), true, "Discard your changes?");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#standin-open"));
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-listening"), "click");
  assert.equal(modeOf("Design review").value, "any-question");
  assert.equal(answersOf("Design review").brief, BRIEF);
  assert.equal(found().length, 0, "a new search starts afresh");
  await fire($("#standin-listening-cancel"), "click");
}

// ---------- General's Model and Stand-in agent pickers ----------
const NONE = ["", "None: the built-in instructions"];

async function generalCases() {
  // tests/ui.rs: Copilot offers standin-big and standin-small, the profile's default model is
  // standin-small, and the factory has helper, released from the stand-in template.
  let info = await saved();
  assert.equal(info.model.set, null);
  assert.equal(info.agent.set, null);
  const choices = (await raw("GET", "/api/standin/choices")).body;
  assert.deepEqual([choices.model.provider, choices.model.default, choices.model.error], ["copilot", "standin-small", null]);
  assert.deepEqual(choices.model.models.map((m) => m.id), ["standin-big", "standin-small"]);
  assert.deepEqual(choices.agents.map((a) => a.name), ["helper"]);
  const helper = choices.agents[0].release;
  assert.ok(helper.startsWith("helper "), helper);

  // The dialog fits its tab: no fixed height, its tab's panel as tall as what it holds.
  assert.ok(!dialog.className.split(/\s+/).includes("tall"), dialog.className);
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /^#standin-dialog \.tab-panel \{ flex: 0 1 auto; \}/m, "the Stand-in dialog's panels take their content's height");

  // The dialog opens without waiting for the lists: the pickers offer the default and none.
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  assert.ok(dialog.open);
  assert.equal(S.standinState.choices, null);
  for (const id of ["standin-model", "standin-agent"]) {
    assert.equal($(`#${id}`).localName, "select", `#${id} is a picker`);
    assert.ok($(`#${id}`).getAttribute("aria-describedby").split(/\s+/).includes(`${id}-error`), `#${id} is described by its error`);
  }
  assert.deepEqual(optionsOf("#standin-model"), [["", "Profile's default"]]);
  assert.deepEqual(optionsOf("#standin-agent"), [NONE]);
  assert.ok(textOf("#standin-model-hint").includes(" Listing the models it offers… It uses standin-small (copilot) now."), textOf("#standin-model-hint"));
  assert.ok(textOf("#standin-agent-hint").endsWith(" Listing the factory's stand-in agents…"), textOf("#standin-agent-hint"));

  // Listed: the profile's default named, the models Copilot offers, none and the agent.
  await S.standinState.choosing;
  assert.equal(S.standinState.choicesError, null);
  assert.deepEqual(optionsOf("#standin-model"),
    [["", "Profile's default (standin-small)"], ["standin-big", "standin-big"], ["standin-small", "standin-small"]]);
  assert.equal($("#standin-model").value, "");
  assert.deepEqual(optionsOf("#standin-agent"), [NONE, ["helper", helper]]);
  assert.equal($("#standin-agent").value, "");
  assert.ok(!textOf("#standin-model-hint").includes("Listing"), textOf("#standin-model-hint"));
  assert.ok(!textOf("#standin-agent-hint").includes("Listing"), textOf("#standin-agent-hint"));
  assert.equal(await submit("#standin-general-form"), 0, "an unchanged form sends nothing");

  // Save changes saves what is picked.
  await pickFrom("#standin-model", "standin-big");
  await pickFrom("#standin-agent", "helper");
  let sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(requests.slice(sent), [{ method: "PUT", path: "/api/standin" }]);
  assert.deepEqual(bodies[sent], { model: "standin-big", agent: "helper" });
  assert.equal(lastToast(), "Stand-in settings saved");
  info = await saved();
  assert.deepEqual([info.model.set, info.agent.set], ["standin-big", "helper"]);
  assert.equal($("#standin-model").value, "standin-big");
  assert.equal($("#standin-agent").value, "helper");
  assert.ok(textOf("#standin-model-hint").endsWith(" It uses standin-big (copilot) now."), textOf("#standin-model-hint"));
  assert.ok(textOf("#standin-agent-now").startsWith(`Now: ${helper}, its active release`), textOf("#standin-agent-now"));

  // Back to the profile's default: only the model changes.
  await pickFrom("#standin-model", "");
  sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(bodies[sent], { model: "" });
  info = await saved();
  assert.deepEqual([info.model.set, info.agent.set], [null, "helper"]);
  assert.equal($("#standin-model").value, "");
  assert.equal($("#standin-agent").value, "helper");
  await fire($("#standin-general-cancel"), "click");
  assert.ok(!dialog.open);
}

async function generalKeptCases() {
  // tests/ui.rs set a model Copilot doesn't offer and an agent the factory doesn't have.
  let info = await saved();
  assert.deepEqual([info.model.set, info.agent.set], ["retired-model", "old-helper"]);
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  // Shown and chosen while the lists load, and once they are listed.
  assert.equal(S.standinState.choices, null);
  assert.deepEqual(optionsOf("#standin-model"), [["", "Profile's default"], ["retired-model", "retired-model (not offered)"]]);
  assert.equal($("#standin-model").value, "retired-model");
  assert.deepEqual(optionsOf("#standin-agent"), [NONE, ["old-helper", "old-helper (not offered)"]]);
  assert.equal($("#standin-agent").value, "old-helper");
  await S.standinState.choosing;
  const helper = (await raw("GET", "/api/standin/choices")).body.agents[0].release;
  assert.deepEqual(optionsOf("#standin-model"), [["", "Profile's default (standin-small)"], ["standin-big", "standin-big"],
    ["standin-small", "standin-small"], ["retired-model", "retired-model (not offered)"]]);
  assert.equal($("#standin-model").value, "retired-model");
  assert.deepEqual(optionsOf("#standin-agent"), [NONE, ["helper", helper], ["old-helper", "old-helper (not offered)"]]);
  assert.equal($("#standin-agent").value, "old-helper");
  assert.ok(textOf("#standin-agent-now").startsWith("Now: old-helper: it can't be used, so the stand-in takes a message"),
    textOf("#standin-agent-now"));

  // Saving another setting leaves them as they are.
  await type("#standin-retention", "40d");
  const sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(bodies[sent], { retention: "40d" });
  info = await saved();
  assert.deepEqual([info.model.set, info.agent.set, info.retention.days], ["retired-model", "old-helper", 40]);
  assert.equal($("#standin-model").value, "retired-model");
  assert.equal($("#standin-agent").value, "old-helper");
  await fire($("#standin-general-cancel"), "click");
}

// ---------- General: your name and your away message ----------
// tests/ui.rs: alice is signed in to Work IQ as Alice Smith and has no name of her own nor an
// away message.
async function generalNameCases() {
  let info = await saved();
  assert.deepEqual([info.name.set, info.name.name, info.name.default_from], [null, "Alice Smith", "workiq"]);
  assert.equal(info.away_message.set, null);
  /// The note under the away message, from `away` as the server gives it.
  const note = (away) => `{name} becomes your name, ${away.owner}, and {until} the day your absence ends (${away.until ? `now ${away.until}` : "as your automatic replies give it"}), or "further notice" when it has no end. It replaces the default line: "${away.default_line}"`;

  await S.loadStandin();
  await fire($("#standin-open"), "click");
  const name = $("#standin-owner-name");
  const message = $("#standin-away-message");
  for (const [id, parts] of [["standin-owner-name", ["hint", "error"]], ["standin-away-message", ["hint", "count", "note", "error"]]]) {
    assert.deepEqual($(`#${id}`).getAttribute("aria-describedby").split(/\s+/), parts.map((p) => `${id}-${p}`));
  }
  // Empty, Your name shows the name the stand-in falls back to, and says where it comes from.
  assert.equal(words(document.querySelector('label[for="standin-owner-name"]')), "Your name");
  assert.equal(name.value, "");
  assert.equal(name.getAttribute("placeholder"), "Alice Smith");
  assert.equal(textOf("#standin-owner-name-hint"), "What its replies, its label and its digest call you. Empty: the stand-in calls you Alice Smith, your Work IQ display name. Clearing it goes back to that name. It doesn't rename the profile alice.");
  // The away message is optional, counted, with a note on its placeholders and the line it
  // replaces.
  assert.equal(words(document.querySelector('label[for="standin-away-message"]')), "Your away message (optional)");
  assert.equal(message.value, "");
  assert.ok(info.away_message.default_line.startsWith("Alice Smith is out"), info.away_message.default_line);
  assert.equal(message.getAttribute("placeholder"), info.away_message.default_line);
  assert.equal(textOf("#standin-away-message-count"), "0 of 300 characters");
  assert.equal(textOf("#standin-away-message-note"), note(info.away_message));
  assert.equal(await submit("#standin-general-form"), 0, "an unchanged form sends nothing");

  // Too long: the count says so, and the server's refusal shows next to it, keeping it.
  const long = "x".repeat(301);
  await type("#standin-away-message", long);
  assert.equal(textOf("#standin-away-message-count"), "301 of 300 characters: 1 too many");
  assert.equal($("#standin-away-message-count").className, "small warn-text");
  let why = await refusal("PUT", "/api/standin", { away_message: long }, "away_message");
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  shownAt("standin-away-message", why);
  assert.equal(message.value, long);
  // A name refused shows next to Your name, not a topic's name.
  await type("#standin-away-message", "");
  const longName = "B".repeat(101);
  await type("#standin-owner-name", longName);
  why = await refusal("PUT", "/api/standin", { name: longName }, "name");
  await submit("#standin-general-form");
  shownAt("standin-owner-name", why);
  assert.equal(name.value, longName);
  info = await saved();
  assert.deepEqual([info.name.set, info.away_message.set], [null, null], "nothing is saved");

  // Both save together; the label and the note then name you by it.
  const text = "{name} is on leave until {until}.";
  await type("#standin-owner-name", "Belton Albert");
  await type("#standin-away-message", text);
  let sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(requests.slice(sent), [{ method: "PUT", path: "/api/standin" }]);
  assert.deepEqual(bodies[sent], { name: "Belton Albert", away_message: text });
  assert.equal(lastToast(), "Stand-in settings saved");
  info = await saved();
  assert.deepEqual([info.name.set, info.away_message.set], ["Belton Albert", text]);
  assert.equal(info.label.text, "Belton Albert's stand-in (AI)");
  assert.deepEqual([name.value, message.value], ["Belton Albert", text]);
  assert.ok(info.away_message.default_line.startsWith("Belton Albert is out"), info.away_message.default_line);
  assert.equal(textOf("#standin-away-message-note"), note(info.away_message));
  assert.ok(textOf("#standin").includes("Label Belton Albert's stand-in (AI)"), textOf("#standin"));
  assert.equal(S.standinState.name.name, "Belton Albert");

  // Cleared: back to the name it falls back to and to the default line.
  await type("#standin-owner-name", "");
  await type("#standin-away-message", " ");
  sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(bodies[sent], { name: "", away_message: " " });
  info = await saved();
  assert.deepEqual([info.name.set, info.name.name, info.away_message.set], [null, "Alice Smith", null]);
  assert.equal(info.label.text, "Alice Smith's stand-in (AI)");
  assert.deepEqual([name.value, message.value], ["", ""]);
  assert.equal(name.getAttribute("placeholder"), "Alice Smith");
  assert.equal(textOf("#standin-away-message-note"), note(info.away_message));
  await fire($("#standin-general-cancel"), "click");
  assert.ok(!dialog.open);
}

// ---------- Topics' skill picker ----------
// The skills for answering questions, knowledge and review, of those tests/ui.rs's profile
// has (the built-in ones), in the order the profile lists them (by name).
const ANSWERING = ["build-run-discovery", "code-review", "compliance-check", "diagnose", "incident-debugging",
  "ops-insights", "privacy-review", "production-readiness", "reverse-engineer", "risk-review", "security-review",
  "stakeholder-simulation"];

async function skillsCases() {
  // tests/ui.rs: the profile has the built-in skills and its own release-notes; its topic
  // payments-release has release-notes and code-review.
  let info = await saved();
  const names = info.offer.skills.map((s) => s.name);
  for (const s of [...ANSWERING, "release-notes", "threat-modeling"]) assert.ok(names.includes(s), `the profile offers ${s}`);
  const rest = names.filter((s) => !ANSWERING.includes(s));
  assert.ok(rest.length > 20, rest.join(", "));
  const rows = () => document.querySelectorAll("#standin-topic-skills-list label.check");
  const value = (row) => row.querySelector("input").value;
  const shown = () => rows().filter((r) => !r.hidden).map(value);
  const ticked = () => rows().filter((r) => r.querySelector("input").checked).map(value);

  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");
  const all = $("#standin-skill-all");

  // A new topic: the skills for answering questions show first, and only they; each says what
  // it does. The others are there to find.
  assert.deepEqual(shown(), ANSWERING);
  assert.deepEqual(rows().map(value), [...ANSWERING, ...rest]);
  const about = info.offer.skills.find((s) => s.name === "code-review").description;
  assert.equal(words(rows().find((r) => value(r) === "code-review")), `code-review ${about}`);
  assert.ok(!$("#standin-skill-find").hidden);
  assert.equal($("#standin-skill-search").value, "");
  assert.equal(textOf("#standin-skill-status"), "");
  assert.ok(!all.hidden);
  assert.equal(all.textContent, `Show all ${names.length} skills`);
  assert.equal(all.getAttribute("aria-expanded"), "false");

  // The search finds any skill, by its name or what it does, in any case; Enter only searches.
  await type("#standin-skill-search", "Release notes");
  assert.deepEqual(shown(), ["release-notes"], "found by what it does: Write release notes");
  assert.equal(textOf("#standin-skill-status"), '1 skill matches "Release notes".');
  await type("#standin-skill-search", "threat-model");
  assert.deepEqual(shown(), ["threat-modeling"]);
  const sent = requests.length;
  assert.ok((await fire($("#standin-skill-search"), "keydown", { key: "Enter" })).defaultPrevented,
    "Enter in the search doesn't add the topic");
  assert.equal(requests.length, sent);
  await type("#standin-skill-search", "review");
  const reviews = shown();
  assert.ok(reviews.length > 3 && reviews.includes("security-review") && reviews.includes("review-product"), reviews.join(", "));
  assert.equal(textOf("#standin-skill-status"), `${reviews.length} skills match "review".`);

  // A skill ticked from the search stays shown once the search is cleared, and when nothing
  // matches.
  await type("#standin-skill-search", "threat-model");
  tick('input.standin-skill[value="threat-modeling"]');
  await type("#standin-skill-search", "no-such-skill");
  assert.deepEqual(shown(), ["threat-modeling"]);
  assert.equal(textOf("#standin-skill-status"), 'No skill matches "no-such-skill".');
  await type("#standin-skill-search", "");
  assert.deepEqual(shown(), [...ANSWERING, "threat-modeling"]);
  assert.equal(textOf("#standin-skill-status"), "");

  // Show all skills shows the rest after them, clearing the search; then back.
  await type("#standin-skill-search", "threat-model");
  await fire(all, "click");
  assert.equal(all.getAttribute("aria-expanded"), "true");
  assert.equal(all.textContent, "Show only skills for answering");
  assert.equal($("#standin-skill-search").value, "");
  assert.deepEqual(shown(), [...ANSWERING, ...rest]);
  await fire(all, "click");
  assert.equal(all.getAttribute("aria-expanded"), "false");
  assert.deepEqual(shown(), [...ANSWERING, "threat-modeling"]);

  // Adding the topic saves what is ticked, found or not; the form is new again.
  await type("#standin-topic-name", "onboarding");
  await type("#standin-topic-about", "Joining the team");
  tick('input.standin-knowledge[value="onboarding"]');
  tick('input.standin-skill[value="diagnose"]');
  let at = requests.length;
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic onboarding added");
  assert.deepEqual(requests.slice(at, at + 1), [{ method: "PUT", path: "/api/standin/topics/onboarding" }]);
  assert.deepEqual(bodies[at].skills, ["diagnose", "threat-modeling"]);
  assert.deepEqual(shown(), ANSWERING);
  assert.deepEqual(ticked(), []);

  // A topic's skills stay shown and chosen, for answering or not, ticked or not; saving
  // keeps them.
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.deepEqual(ticked(), ["code-review", "release-notes"]);
  assert.deepEqual(shown(), [...ANSWERING, "release-notes"]);
  tick('input.standin-skill[value="release-notes"]', false);
  await type("#standin-skill-search", "");
  assert.deepEqual(shown(), [...ANSWERING, "release-notes"], "a skill the topic has stays shown, unticked too");
  tick('input.standin-skill[value="release-notes"]');
  at = requests.length;
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release saved");
  assert.deepEqual(bodies[at].skills, ["code-review", "release-notes"]);
  info = await saved();
  assert.deepEqual(info.topics.map((t) => [t.name, [...t.skills].sort()]),
    [["payments-release", ["code-review", "release-notes"]], ["onboarding", ["diagnose", "threat-modeling"]]]);
  await fire($("#standin-close"), "click");
}

// ---------- the confidence score: the log, the digest and Try it ----------
// tests/ui.rs seeds alice's log as for the log cases, a1 scored (routing 90% sure with the
// runner-up onboarding 40% sure, the whole question covered, 2 of 3 claims in the excerpts,
// 2 sources with her own knowledge, no history), with the thresholds that applied (post at the
// default 80, draft at the topic's 60) and her mark, right; and adds the drafts f6 and a8, from
// Megan in her chat, and c7, from bob, scored the same. The stand-in has no topic yet.
async function confidenceCases() {
  const { log } = (await raw("GET", "/api/standin/log")).body;
  const a1 = log.find((e) => e.id === "a1a1a1a1");
  const f6 = log.find((e) => e.id === "f6f6f6f6");
  const summary = (c) => `Confidence ${c.score} of 100 (${c.level})`;
  await S.loadStandin();

  // The log: a scored answer, folded under its score, unfolds to how each signal counted, in
  // the server's words, and the thresholds that applied, each with whose it is.
  const item = loggedIn;
  const scoreOf = (li) => li.querySelector("details.standin-confidence");
  await openMessage("a1a1a1a1");
  const details = scoreOf(item("a1a1a1a1"));
  assert.ok(details && !details.open, "the score shows folded");
  assert.equal(a1.confidence.level, "medium");
  assert.equal(details.querySelector("summary").textContent, summary(a1.confidence));
  const signals = details.querySelectorAll("li").map(words);
  assert.deepEqual(signals, a1.confidence.signals.map(signalWords));
  assert.deepEqual(signals.map((s) => s.split(" ")[0]), ["Routing", "Coverage", "Grounding", "Sources", "History"]);
  assert.equal(signals[0], "Routing 11 of 15: the model is 90% sure of the topic, and 40% of the runner-up 'onboarding', which costs half of that");
  assert.equal(signals[1], "Coverage 20 of 20: the topic covers the whole question");
  assert.ok(signals[2].startsWith("Grounding 26 of 40: 2 of 3 claims are in the excerpts"), signals[2]);
  assert.ok(signals[3].startsWith("Sources 15 of 15: 2 sources, with your own knowledge or decisions"), signals[3]);
  assert.equal(words(details.querySelector("p")), "Post at 80 (the default), draft at 60 (the topic's).");
  assert.ok(words(item("a1a1a1a1")).includes("You marked it right."), words(item("a1a1a1a1")));
  // Unfolded, it stays so when the log shows again.
  details.open = true;
  await fire(details, "toggle");
  S.renderStandinLog();
  assert.ok(scoreOf(item("a1a1a1a1")).open, "an unfolded score stays unfolded");
  // A held draft: the stand-in's answer, and its score.
  await openMessage("f6f6f6f6");
  const drafted = words(item("f6f6f6f6"));
  assert.ok(drafted.includes(`The stand-in's draft answer, from the topic payments-release: ${f6.draft.answer} Payments release plan · Dates`), drafted);
  assert.equal(scoreOf(item("f6f6f6f6")).querySelector("summary").textContent, summary(f6.confidence));
  await openMessage("b2b2b2b2");
  assert.ok(!words(item("b2b2b2b2")).includes("Confidence"), "a taken message has no score");

  // The digest: each answer's score and your mark; that a draft waits for you.
  const day = (await raw("GET", "/api/standin/digest?since=1d")).body;
  S.standinState.digest = { ...day, period: "away" };
  S.renderStandinDigest();
  const answered = day.digest.answered.find((i) => i.id === "a1a1a1a1");
  assert.equal(answered.mark, "right");
  const gist = $('#standin-digest li[data-id="a1a1a1a1"]');
  assert.equal(scoreOf(gist).querySelector("summary").textContent, summary(answered.confidence));
  assert.deepEqual(scoreOf(gist).querySelectorAll("li").map(words), answered.confidence.signals.map(signalWords));
  assert.ok(words(gist).includes("You marked it right."), words(gist));
  assert.ok(day.digest.waiting.find((i) => i.id === "f6f6f6f6").draft_held);
  assert.ok(words($('#standin-digest li[data-id="f6f6f6f6"]')).endsWith("The stand-in's draft answer waits for you under Waiting for you."));
  assert.ok(!words($('#standin-digest li[data-id="b2b2b2b2"]')).includes("draft"), "no draft waits for b2");

  // Try it, with no topic: what is missing names the question's subject, never your name,
  // which a question to you often starts with.
  const asker = "Adele Vance <adele@contoso.com>";
  const thanks = "Thanks Alice, where is the Onboarding guide?";
  const missing = (await raw("POST", "/api/standin/try", { asker, question: thanks })).body.missing;
  assert.equal(missing.subject, "Onboarding", JSON.stringify(missing));
  await fire($("#standin-try-open"), "click");
  await type("#standin-try-asker", asker);
  await type("#standin-try-question", thanks);
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  const result = $("#standin-try-result");
  assert.equal(words(result.querySelector(".standin-missing-subject")), "Its subject: Onboarding");
  assert.ok(!result.querySelector(".standin-missing-subject").textContent.includes("Alice"));

  // With a topic, by the defaults: the score, each signal and the thresholds, the default's.
  const question = "When does the payments release ship?";
  const parts = () => result.children.map((n) => [n.localName, words(n)]);
  const scored = () => {
    const shown = parts();
    const at = shown.findIndex(([tag, text]) => tag === "h4" && text === "Confidence");
    assert.ok(at > 0, JSON.stringify(shown));
    return shown.slice(at, shown.findIndex(([tag, text]) => tag === "h4" && text === "What the asker sees"));
  };
  const topic = { about: "The payments release", knowledge: ["payments-release"] };
  const pay = "/api/standin/topics/payments-release";
  assert.equal((await raw("PUT", pay, topic)).status, 200);
  const posted = (await raw("POST", "/api/standin/try", { asker, question })).body;
  assert.equal(posted.decision, "answer", JSON.stringify(posted));
  const score = posted.confidence.score;
  assert.ok(score > 10 && score < 100, `${score}`);
  await type("#standin-try-question", question);
  await submit("#standin-try-form");
  assert.deepEqual(scored(), tryScoreParts(posted));
  assert.deepEqual(scored().at(-1), ["p", "Post at 80 (the default), draft at 50 (the default)."]);

  // The topic's thresholds, the score between them: it would hold the answer as a draft,
  // which shows, and take a message meanwhile.
  assert.equal((await raw("PUT", pay, { ...topic, post_at: score + 1, draft_at: score - 10 })).status, 200);
  const held = (await raw("POST", "/api/standin/try", { asker, question })).body;
  assert.equal(held.decision, "take-message", JSON.stringify(held));
  assert.ok(held.draft, "the answer is held as a draft");
  await submit("#standin-try-form");
  assert.deepEqual(scored(), tryScoreParts(held));
  assert.ok(scored().some(([, text]) => text === `Post at ${score + 1} (the topic's), draft at ${score - 10} (the topic's).`), JSON.stringify(scored()));
  assert.deepEqual(scored().slice(-3).map(([tag]) => tag), ["h4", "p", "p"]);
  assert.equal(result.querySelectorAll(".standin-reply")[0].textContent, held.draft.answer, "the draft shows as written");
  assert.equal(result.querySelector(".badge").textContent, "Takes a message");

  // A listed chat's, higher than the topic's: they apply, and say so.
  const DESIGN = "19:design@thread.v2";
  const listed = { chats: [{ id: DESIGN, name: "Design review", kind: "group", mode: "any-question", post_at: 100, draft_at: score + 1 }] };
  assert.equal((await raw("PUT", "/api/standin/listening", listed)).status, 200);
  await fire($("#standin-try-cancel"), "click");
  assert.ok(!dialog.open);
  await fire($("#standin-try-open"), "click");
  await type("#standin-try-asker", asker);
  await type("#standin-try-question", question);
  await pickFrom("#standin-try-place", JSON.stringify({ chat: DESIGN }));
  const there = (await raw("POST", "/api/standin/try", { asker, question, place: { chat: DESIGN } })).body;
  assert.equal(there.decision, "take-message", JSON.stringify(there));
  await submit("#standin-try-form");
  assert.deepEqual(scored(), tryScoreParts(there));
  assert.equal(scored().at(-1)[1], `Post at 100 (the place's), draft at ${score + 1} (the place's).`);
  await fire($("#standin-try-cancel"), "click");
  assert.ok(!dialog.open);
}

// ---------- marking answers right or wrong ----------
// tests/ui.rs scores the answer a1a1a1a1, marked right, and holds the answers to f6f6f6f6,
// a8a8a8a8 and c7c7c7c7 as drafts (standin_scored).
async function marksCases() {
  const { audit } = auditing();
  const markPath = (id) => `/api/standin/log/${id}/mark`;
  const markOf = async (id) => (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === id).mark ?? null;
  await S.loadStandin();
  const day = (await raw("GET", "/api/standin/digest?since=1d")).body;
  S.standinState.digest = { ...day, period: "away" };
  S.renderStandinDigest();
  const inDigest = (id) => $(`#standin-digest li[data-id="${id}"]`);
  const inLog = loggedIn;
  const pressed = (li) => ["right", "wrong"].filter((v) => li.querySelector(`.standin-mark-${v}`).getAttribute("aria-pressed") === "true");
  const both = () => [inDigest("a1a1a1a1"), inLog("a1a1a1a1")];

  // Only answers: not a taken message, nor an answer held as a draft.
  for (const id of ["b2b2b2b2", "f6f6f6f6"]) {
    await openMessage(id);
    assert.ok(!inLog(id).querySelector(".standin-mark"), id);
    assert.ok(!inDigest(id).querySelector(".standin-mark"), id);
  }

  // The digest's answer and the log's show your mark, Right pressed, and what marks do.
  await openMessage("a1a1a1a1");
  for (const li of both()) {
    assert.deepEqual(pressed(li), ["right"]);
    const shown = "You marked it right. Your marks count in the confidence of the topic's next answers; press a mark again to take it off. Right Wrong";
    assert.ok(words(li).includes(shown), words(li));
    assert.equal(li.querySelector(".standin-entry-actions").getAttribute("aria-label"), "Mark Adele Vance's answer");
  }
  audit(card);

  // Wrong, in the digest: busy while it marks, then both show it, and focus stays on it.
  const wrong = inDigest("a1a1a1a1").querySelector(".standin-mark-wrong");
  const sent = requests.length;
  const done = fire(wrong, "click");
  assert.equal(wrong.textContent, "Marking…");
  assert.ok(held(wrong), "Wrong is held while it marks");
  await done;
  assert.deepEqual(requests.slice(sent).map((r) => `${r.method} ${r.path}`), [`POST ${markPath("a1a1a1a1")}`]);
  assert.deepEqual(bodies.at(-1), { mark: "wrong" });
  assert.equal(await markOf("a1a1a1a1"), "wrong");
  for (const li of both()) {
    assert.deepEqual(pressed(li), ["wrong"]);
    assert.ok(words(li).includes("You marked it wrong."), words(li));
  }
  assert.equal(document.activeElement, inDigest("a1a1a1a1").querySelector(".standin-mark-wrong"));
  assert.equal(lastToast(), "Marked Adele Vance's answer wrong");

  // Wrong again, in the log: it takes the mark off.
  await fire(inLog("a1a1a1a1").querySelector(".standin-mark-wrong"), "click");
  assert.deepEqual(bodies.at(-1), { mark: null });
  assert.equal(await markOf("a1a1a1a1"), null);
  for (const li of both()) {
    assert.deepEqual(pressed(li), []);
    assert.ok(words(li).includes("Was it right?"), words(li));
  }
  assert.equal(document.activeElement, inLog("a1a1a1a1").querySelector(".standin-mark-wrong"));
  assert.equal(lastToast(), "Took the mark off Adele Vance's answer");

  // A refusal shows under the buttons, in the server's words, tied to them, changing nothing:
  // here, the taken message b2b2b2b2 as if the digest listed it answered.
  const why = await refusal("POST", markPath("b2b2b2b2"), { mark: "right" }, "id");
  const taken = day.digest.waiting.find((i) => i.id === "b2b2b2b2");
  S.standinState.digest = { ...S.standinState.digest, digest: { ...S.standinState.digest.digest, answered: [taken], waiting: [] } };
  S.renderStandinDigest();
  const right = inDigest("b2b2b2b2").querySelector(".standin-mark-right");
  await fire(right, "click");
  const error = $("#standin-digest-b2b2b2b2-mark-error");
  assert.equal(error.textContent, why);
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok((right.getAttribute("aria-describedby") ?? "").split(/\s+/).includes(error.id));
  assert.equal(document.activeElement, right);
  assert.ok(free(right) && right.textContent === "Right");
  assert.equal(await markOf("b2b2b2b2"), null);

  // Right, in the log: marked right again, which tests/ui.rs reads in the log.
  await fire(inLog("a1a1a1a1").querySelector(".standin-mark-right"), "click");
  assert.equal(await markOf("a1a1a1a1"), "right");
  assert.deepEqual(pressed(inLog("a1a1a1a1")), ["right"]);
}
// tests/ui.rs gives the stand-in the topics payments-release and onboarding, and lists the
// group chat Design review with its own thresholds, post at 90 and draft at 70.
async function thresholdsCases() {
  const { audit, inOrder } = auditing();
  const listeningPath = "/api/standin/listening";
  const pay = "/api/standin/topics/payments-release";
  const topicOf = async () => (await saved()).topics.find((t) => t.name === "payments-release");
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");

  // Each field shows the default in its place and says it, until one of its own is typed.
  for (const [name, label, fallback, end] of [
    ["post-at", "Post at (optional)", "80", "Empty: 80, the default."],
    ["draft-at", "Draft at (optional)", "50", "Empty: 50, the default."],
    ["fresh-days", "Fresh for, in days (optional)", "180", "Empty: 180 days, the default."],
  ]) {
    const id = `standin-topic-${name}`;
    assert.equal(words(document.querySelector(`label[for="${id}"]`)), label);
    assert.equal($(`#${id}`).value, "");
    assert.equal($(`#${id}`).getAttribute("placeholder"), fallback);
    assert.ok(textOf(`#${id}-hint`).endsWith(end), textOf(`#${id}-hint`));
  }
  audit(dialog);
  inOrder(dialog, "#standin-topic-expert", "#standin-topic-post-at", "#standin-topic-draft-at", "#standin-topic-fresh-days",
    "#standin-topic-cancel", "#standin-topic-submit");

  // Crossed, and over 100: refused next to the field, keeping what was typed, saving nothing.
  await fire($('button[aria-label="Change payments-release"]'), "click");
  const base = { about: "The payments release", knowledge: ["payments-release"], skills: [], mcp: {}, mode: "answer", expert: "" };
  await type("#standin-topic-post-at", "40");
  await type("#standin-topic-draft-at", "60");
  let why = await refusal("PUT", pay, { ...base, post_at: 40, draft_at: 60, fresh_days: null }, "draft_at");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  shownAt("standin-topic-draft-at", why);
  assert.equal($("#standin-topic-post-at").value, "40", "what was typed stays");
  await type("#standin-topic-post-at", "101");
  why = await refusal("PUT", pay, { ...base, post_at: 101, draft_at: 60, fresh_days: null }, "post_at");
  await submit("#standin-topic-form");
  shownAt("standin-topic-post-at", why);
  assert.equal((await topicOf()).post_at, null, "a refused change saves nothing");

  // Saved, they are the topic's, listed with it.
  await type("#standin-topic-post-at", "85");
  await type("#standin-topic-fresh-days", "90");
  let sent = requests.length;
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.deepEqual([bodies[sent].post_at, bodies[sent].draft_at, bodies[sent].fresh_days], [85, 60, 90]);
  let topic = await topicOf();
  assert.deepEqual([topic.post_at, topic.draft_at, topic.fresh_days], [85, 60, 90]);
  assert.equal(lastToast(), "Topic payments-release saved");
  // Its card lists them (#1849): its thresholds, then how long its knowledge is fresh.
  assert.ok(textOf("#standin-topic-list").includes("Thresholds post at 85, draft at 60 Fresh for 90 days"), textOf("#standin-topic-list"));
  assert.deepEqual($('button[aria-label="Change payments-release"]').closest("li").querySelectorAll("dl dt").map((n) => n.textContent),
    ["Knowledge", "Skills", "Tools", "Thresholds", "Fresh for"]);
  const onboarding = words($('button[aria-label="Change onboarding"]').closest("li"));
  assert.ok(!onboarding.includes("Thresholds"), `a topic without its own shows none: ${onboarding}`);
  // Changed, they show; emptied, the defaults apply again.
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.deepEqual(["post-at", "draft-at", "fresh-days"].map((n) => $(`#standin-topic-${n}`).value), ["85", "60", "90"]);
  for (const n of ["post-at", "draft-at", "fresh-days"]) await type(`#standin-topic-${n}`, "");
  sent = requests.length;
  await submit("#standin-topic-form");
  assert.deepEqual([bodies[sent].post_at, bodies[sent].draft_at, bodies[sent].fresh_days], [null, null, null]);
  topic = await topicOf();
  assert.deepEqual([topic.post_at, topic.draft_at, topic.fresh_days], [null, null, null]);
  assert.ok(!textOf("#standin-topic-list").includes("Thresholds"), textOf("#standin-topic-list"));

  // Where it listens: the chat's own show, with the defaults in their place and hints.
  await fire($("#standin-tab-listening"), "click");
  const id = "standin-chats-0";
  for (const [key, label, own, fallback] of [["post-at", "Post at (optional)", "90", "80"], ["draft-at", "Draft at (optional)", "70", "50"]]) {
    assert.equal(words(document.querySelector(`label[for="${id}-${key}"]`)), label);
    assert.equal($(`#${id}-${key}`).value, own);
    assert.equal($(`#${id}-${key}`).getAttribute("placeholder"), fallback);
    assert.ok(textOf(`#${id}-${key}-hint`).includes(`or ${fallback}, the default`), textOf(`#${id}-${key}-hint`));
  }
  assert.ok(textOf(`#${id}-post-at-hint`).endsWith("Where both set one, the higher applies."));
  // Under the place's row (#1849), in the grid of what it answers from there, after its brief.
  const answersGrid = $(`#${id}-brief`).closest(".standin-place-answers");
  assert.ok(answersGrid && answersGrid.contains($(`#${id}-post-at`)) && answersGrid.contains($(`#${id}-draft-at`)));
  assert.ok(!$(`#${id}-post-at`).closest(".standin-place-row"), "the thresholds aren't in the place's row");
  audit(dialog);
  inOrder(dialog, `#${id}-brief`, `#${id}-post-at`, `#${id}-draft-at`, "#standin-listening-submit");
  // Crossed: refused next to draft at, in the server's words, saving nothing.
  await type(`#${id}-draft-at`, "95");
  why = await refusal("PUT", listeningPath, { chats: [{ id: "19:design@thread.v2", name: "Design review", kind: "group", post_at: 90, draft_at: 95 }] },
    "chats[0].draft_at");
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  shownAt(`${id}-draft-at`, why);
  assert.equal((await raw("GET", listeningPath)).body.chats[0].draft_at, 70);
  // Changed and emptied: saved; post at is the default again.
  await type(`#${id}-draft-at`, "60");
  await type(`#${id}-post-at`, "");
  sent = requests.length;
  await submit("#standin-listening-form");
  assert.deepEqual([bodies[sent].chats[0].post_at, bodies[sent].chats[0].draft_at], [null, 60]);
  let chat = (await raw("GET", listeningPath)).body.chats[0];
  assert.deepEqual([chat.post_at, chat.draft_at], [null, 60]);
  assert.equal(lastToast(), "Where it listens saved");
  assert.equal($(`#${id}-draft-at`).value, "60");
  // Saving another setting keeps them.
  await type("#standin-mention-names", "Belton");
  await submit("#standin-listening-form");
  chat = (await raw("GET", listeningPath)).body.chats[0];
  assert.deepEqual([chat.post_at, chat.draft_at], [null, 60], "saving keeps a place's thresholds");
  await fire($("#standin-listening-cancel"), "click");
  assert.ok(!dialog.open);
}

// ---------- the confidence label ----------
async function labelCases() {
  const { audit, inOrder } = auditing();
  await S.loadStandin();
  assert.equal((await saved()).confidence.label, true, "on by default");
  await fire($("#standin-open"), "click");
  const box = $("#standin-confidence-label");
  assert.ok(box.checked, "on by default");
  assert.equal(words(box.closest("label")), "Tell askers how sure it is");
  assert.equal(textOf("#standin-confidence-label-hint"),
    "Each answer says it in a word, with its sources, like \"High confidence · from 2 sources\", never the score. On by default.");
  audit(dialog);
  // The last of Replies (#1849), before Digest and retention.
  inOrder(dialog, "#standin-agent", "#standin-confidence-label", "#standin-digest-daily", "#standin-retention",
    "#standin-general-cancel", "#standin-general-submit");

  // Off: saved alone, and shown so when the dialog opens again.
  tick("#standin-confidence-label", false);
  let sent = requests.length;
  await submit("#standin-general-form", "#standin-general-submit", "Saving…");
  assert.deepEqual(bodies[sent], { confidence_label: false });
  assert.equal(lastToast(), "Stand-in settings saved");
  assert.equal((await saved()).confidence.label, false);
  await fire($("#standin-general-cancel"), "click");
  assert.equal(document.activeElement, $("#standin-open"));
  await fire($("#standin-open"), "click");
  assert.ok(!$("#standin-confidence-label").checked);
  assert.equal(await submit("#standin-general-form"), 0, "an unchanged form sends nothing");

  // On again.
  tick("#standin-confidence-label", true);
  sent = requests.length;
  await submit("#standin-general-form");
  assert.deepEqual(bodies[sent], { confidence_label: true });
  assert.equal((await saved()).confidence.label, true);
  await fire($("#standin-general-cancel"), "click");
  assert.ok(!dialog.open);
}

// ---------- the stand-in's drafts in Waiting for you ----------
// tests/ui.rs seeds alice's log as for the confidence cases, signs her in to the fake Work IQ
// CLI, which keeps what it posts. Waiting for you: c3 and b2, taken messages; c7, bob's, whose
// answer the stand-in held as a draft; f6 and a8, Megan's, held as drafts too.
async function draftsCases() {
  const { audit, inOrder } = auditing();
  const queued = rows;
  const itemOf = waitingIn;
  const buttonOf = (id, cls) => itemOf(id).querySelector(cls);
  const queueNow = async () => (await raw("GET", "/api/standin/queue")).body.queue;
  const logged = async (id) => (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === id);
  await S.loadStandin();
  const queue = await queueNow();
  const entry = (id) => queue.find((e) => e.id === id);
  assert.deepEqual(queue.map((e) => e.id), ["c3c3c3c3", "c7c7c7c7", "b2b2b2b2", "f6f6f6f6", "a8a8a8a8"]);
  assert.deepEqual(queued(), queue.map((e) => e.id));
  assert.equal(textOf("#standin-queue-count"), "5 5 questions wait for you");
  assert.equal(said(rowOf("f6f6f6f6").querySelector(".badge")), "Draft to send");
  assert.equal(said(rowOf("c3c3c3c3").querySelector(".badge")), "Waits for you");

  // A held draft: where Send posts it, its question, the stand-in's response holding its
  // answer and score, what waits, and Send, Edit…, Answer… and Discard in place of Answer…
  // and Done.
  const f6 = entry("f6f6f6f6");
  await openMessage("f6f6f6f6");
  const shown = words(itemOf("f6f6f6f6"));
  assert.ok(shown.startsWith(`Took a message Megan Bowen Asked ${stamp(f6.at_ms)} in a group chat with Megan Bowen `
    + "Send posts it in a group chat with Megan Bowen, quoting their question, with the stand-in's label and a note that you reviewed it. "
    + `Question: ${f6.question} Stand-in (AI) response Held Held for you as a draft: nothing of it is posted until you send it. `
    + `The stand-in's draft answer, from the topic payments-release: ${f6.draft.answer} Payments release plan · Dates `
    + `Meanwhile the asker got: ${f6.reply}`), shown);
  assert.ok(shown.includes(`Confidence ${f6.confidence.score} of 100 (${f6.confidence.level})`), shown);
  assert.ok(shown.includes("Status: Waits for you to send, edit or discard its draft"), shown);
  assert.ok(shown.endsWith("Your answer goes to Megan Bowen, in a group chat with Megan Bowen, quoting their question "
    + "View reply Send Edit… Answer… Discard"), shown);
  assert.equal(buttonOf("f6f6f6f6", ".standin-done"), null);
  const about = `the stand-in's answer to Megan Bowen's question, asked ${stamp(f6.at_ms)}`;
  assert.deepEqual(itemOf("f6f6f6f6").querySelectorAll(".standin-entry-actions button").map((b) => [b.textContent, b.getAttribute("aria-label"), b.getAttribute("type")]),
    [["Send", `Send ${about}`, "button"], ["Edit…", `Edit ${about}`, "button"],
      ["Answer…", `Answer Megan Bowen's question, asked ${stamp(f6.at_ms)}`, "button"], ["Discard", `Discard ${about}`, "button"]]);
  // A peer's can't be sent: Send is disabled, and the card says why.
  await openMessage("c7c7c7c7");
  assert.ok(buttonOf("c7c7c7c7", ".standin-draft-send").disabled);
  assert.ok(words(itemOf("c7c7c7c7")).includes("The question wasn't asked in a Teams chat but in bob"), words(itemOf("c7c7c7c7")));
  audit(card);

  // Answer… opens the reply under the response with the held draft in Your answer, its
  // sources under Draft, and the hint saying it goes with the AI label: Redraft can rewrite
  // it. Unchanged, Cancel drops it without asking, sending nothing, and focus goes back to
  // Answer….
  assert.deepEqual(f6.held_draft.text, f6.draft.answer);
  const at = (name) => `#standin-compose-f6f6f6f6-${name}`;
  const reply = () => $("#standin-compose-f6f6f6f6");
  await openMessage("f6f6f6f6");
  let sent = requests.length;
  await fire(buttonOf("f6f6f6f6", ".standin-answer"), "click");
  assert.ok(reply() && itemOf("f6f6f6f6").contains(reply()));
  assert.equal(textOf(at("h")), "Your answer to Megan Bowen");
  assert.equal($(at("text")).value, f6.draft.answer);
  assert.deepEqual($(at("sources")).querySelectorAll("li").map((li) => words(li)), ["Payments release plan · Dates"]);
  assert.ok(!$(at("sources")).hidden);
  assert.ok(textOf(at("send-hint")).includes("with the stand-in's AI label and a line saying you reviewed it"), textOf(at("send-hint")));
  await fire($(at("cancel")), "click");
  assert.ok(!$("#confirm-dialog").open, "nothing changed: it doesn't ask");
  assert.equal(reply(), null);
  assert.equal(requests.length, sent, "nothing is sent");
  assert.equal(document.activeElement, buttonOf("f6f6f6f6", ".standin-answer"));

  // Edit… opens the stand-in's answer to change in its place, under the response, focus in
  // it, with where Send posts it by the buttons. Escape hides it, kept, Resume taking focus;
  // Resume shows it again as it was.
  await fire(buttonOf("f6f6f6f6", ".standin-draft-edit"), "click");
  const editing = reply();
  assert.ok(editing && itemOf("f6f6f6f6").contains(editing));
  assert.equal(buttonOf("f6f6f6f6", ".standin-draft-edit").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, $(at("text")));
  assert.equal(textOf(at("h")), "Your edit of the stand-in's answer to Megan Bowen");
  assert.equal($(at("text")).value, f6.draft.answer);
  assert.ok(!$(at("submit")).disabled);
  assert.equal(textOf(at("to")), "Send posts it in a group chat with Megan Bowen, quoting their question, with the stand-in's label and a note that you reviewed it.");
  audit(editing);
  inOrder(editing, at("text"), at("hide"), at("cancel"), at("save-edit"), at("submit"));
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.equal(reply(), null);
  const resume = $("#standin-compose-f6f6f6f6-held .standin-compose-resume");
  assert.equal(document.activeElement, resume);
  assert.equal(resume.getAttribute("aria-label"), "Resume your edit of the stand-in's answer to Megan Bowen");
  await fire(resume, "click");
  assert.equal(reply(), editing);
  assert.equal(document.activeElement, $(at("text")));

  // An empty answer is refused next to it, in the server's words, sending nothing.
  await type(at("text"), " ");
  const empty = await refusal("POST", "/api/standin/queue/f6f6f6f6/edit", { text: " " }, "text");
  await fire($(at("save-edit")), "click");
  shownAt("standin-compose-f6f6f6f6-text", empty, editing);
  assert.equal(reply(), editing);

  // Save draft: busy, both buttons waiting; the edit is kept, unsent, and shows in the queue.
  const EDITED = "It ships on Friday, after the design review.";
  await type(at("text"), EDITED);
  sent = requests.length;
  const saving = fire($(at("save-edit")), "click");
  assert.equal($(at("save-edit")).textContent, "Saving…");
  assert.ok(held($(at("save-edit"))) && held($(at("submit"))), "both buttons wait");
  await saving;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/f6f6f6f6/edit" }]);
  assert.deepEqual(bodies[sent], { text: EDITED });
  assert.equal(reply(), null);
  assert.equal(document.activeElement, buttonOf("f6f6f6f6", ".standin-draft-edit"));
  assert.equal(lastToast(), "Saved your edit of the stand-in's answer to Megan Bowen");
  const kept = (await queueNow()).find((e) => e.id === "f6f6f6f6").draft;
  assert.equal(kept.answer, EDITED);
  assert.ok(words(itemOf("f6f6f6f6")).includes(`${EDITED} Payments release plan · Dates Edited by you ${stamp(kept.edited * 1000)}.`));
  assert.deepEqual(queued(), queue.map((e) => e.id), "an edit sends nothing");

  // Edit… again and Send: posted as edited, quoting the question; it leaves the queue, and
  // focus goes to the next question.
  await fire(buttonOf("f6f6f6f6", ".standin-draft-edit"), "click");
  assert.equal($(at("text")).value, EDITED);
  const FINAL = "It ships on Friday, after the design review on Thursday.";
  await type(at("text"), FINAL);
  sent = requests.length;
  await submit("#standin-compose-f6f6f6f6", at("submit"), "Sending…");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/f6f6f6f6/send" }]);
  assert.deepEqual(bodies[sent], { text: FINAL });
  assert.equal(reply(), null);
  assert.deepEqual(queued(), ["c3c3c3c3", "c7c7c7c7", "b2b2b2b2", "a8a8a8a8"]);
  assert.equal(document.activeElement, buttonOf("a8a8a8a8", ".standin-draft-send"));
  assert.equal(lastToast(), "Sent the stand-in's answer to Megan Bowen, as you edited it");
  const sentDraft = (await logged("f6f6f6f6")).draft;
  assert.equal(sentDraft.sent.result, "posted");
  const inLog = words(await loggedCard("f6f6f6f6"));
  assert.ok(inLog.includes(`${FINAL} Payments release plan · Dates Edited by you ${stamp(sentDraft.edited * 1000)}. Sent ${stamp(sentDraft.sent.at * 1000)}.`), inLog);

  // Send in Waiting for you: busy, then posted as the stand-in wrote it; the next question
  // shows, with focus on its first button.
  await view("waiting");
  await openMessage("a8a8a8a8");
  const send = buttonOf("a8a8a8a8", ".standin-draft-send");
  const a8 = entry("a8a8a8a8");
  sent = requests.length;
  const sending = fire(send, "click");
  assert.equal(send.textContent, "Sending…");
  assert.ok(held(send), "Send is held while it sends");
  await sending;
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/a8a8a8a8/send" }]);
  assert.deepEqual(bodies[sent], {});
  assert.equal((keys[sent] ?? "").length, 32, "Send carries an Idempotency-Key");
  assert.deepEqual(queued(), ["c3c3c3c3", "c7c7c7c7", "b2b2b2b2"]);
  assert.equal(document.activeElement, buttonOf("b2b2b2b2", ".standin-answer"));
  assert.equal(lastToast(), "Sent the stand-in's answer to Megan Bowen");
  assert.equal((await logged("a8a8a8a8")).draft.answer, a8.draft.answer, "sent as written");
  assert.equal(textOf("#standin-queue-count"), "3 3 questions wait for you");

  // Discard asks first; cancelled, nothing changes. Confirmed, the message stays taken: the
  // question still waits, with Answer… and Done, and focus goes to its Answer….
  const title = "Discard the stand-in's answer to bob?";
  await openMessage("c7c7c7c7");
  sent = requests.length;
  await confirming(buttonOf("c7c7c7c7", ".standin-draft-discard"), false, title);
  assert.equal(requests.length, sent, "a cancelled discard sends nothing");
  assert.equal(document.activeElement, buttonOf("c7c7c7c7", ".standin-draft-discard"));
  await confirming(buttonOf("c7c7c7c7", ".standin-draft-discard"), true, title);
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/c7c7c7c7/discard" }]);
  assert.deepEqual(queued(), ["c3c3c3c3", "c7c7c7c7", "b2b2b2b2"], "the message stays taken");
  assert.equal(buttonOf("c7c7c7c7", ".standin-draft-send"), null);
  assert.equal(document.activeElement, buttonOf("c7c7c7c7", ".standin-answer"));
  assert.ok(buttonOf("c7c7c7c7", ".standin-done"));
  assert.equal(lastToast(), "Discarded the stand-in's answer: bob's question still waits for you");
  const discarded = (await logged("c7c7c7c7")).draft.discarded;
  assert.ok(words(loggedIn("c7c7c7c7")).includes(`Discarded by you ${stamp(discarded * 1000)}: the message stays taken.`));

  // A draft no longer held (a page out of date): Send is refused under the question in the
  // server's words, and the question stays.
  S.standinState.queue = [...S.standinState.queue, a8];
  S.renderStandinQueue();
  await openMessage("a8a8a8a8");
  const why = await refusal("POST", "/api/standin/queue/a8a8a8a8/send", {}, "id");
  const stale = buttonOf("a8a8a8a8", ".standin-draft-send");
  await fire(stale, "click");
  assert.equal(textOf("#standin-queue-error"), why);
  assert.equal(document.activeElement, stale);
  assert.ok(free(stale) && stale.textContent === "Send");
  $("#standin-queue-error").textContent = "the server's words";
  audit(card);
}

// ---------- practicing before going live (#1845) ----------
/// A node's text as it reads, its words whole as wholeWords keeps them.
const said = (n) => clean(n.textContent);

async function practiceCases() {
  const { audit, inOrder } = auditing();
  const grading = $("#standin-grade-dialog");
  const gradePath = "/api/standin/queue/9a9a9a9a/grade";
  const queued = rows;
  const itemOf = waitingIn;
  const gradeOf = (id) => itemOf(id).querySelector(".standin-grade");
  const inLog = loggedIn;
  const logged = async (id) => (await raw("GET", "/api/standin/log")).body.log.find((e) => e.id === id);
  const shownFields = () => ["text", "note", "save", "topic"].filter((f) => !$(`#standin-grade-${f}-field`).hidden);
  await S.loadStandin();
  const queue = (await raw("GET", "/api/standin/queue")).body.queue;
  assert.deepEqual(queue.map((e) => e.id), ["c3c3c3c3", "b2b2b2b2", "9a9a9a9a", "9b9b9b9b", "9c9c9c9c"]);
  assert.deepEqual(queued(), queue.map((e) => e.id));
  const a = queue.find((e) => e.id === "9a9a9a9a");

  // What it would have answered where it practices waits for your grade: the question, then
  // the answer from its topic, its sources, and whom it would name for the rest. Nothing says
  // where it posts, and Grade… stands in place of Answer… and Done.
  assert.equal(said(rowOf("9a9a9a9a").querySelector(".badge")), "To grade");
  await openMessage("9b9b9b9b");
  assert.equal(said(itemOf("9b9b9b9b").querySelector(".standin-practice").children.at(-1)),
    "For the rest of the question, it would name Megan Bowen.");
  await openMessage("9a9a9a9a");
  assert.deepEqual(itemOf("9a9a9a9a").querySelector(".standin-practice").children.map(said), [
    "Would have answered It practices there, so it posted nothing. From the topic payments-release:",
    a.practice.answer,
    "Payments release plan · Dates",
  ]);
  assert.equal(itemOf("9a9a9a9a").querySelector(".standin-send-to"), null);
  assert.deepEqual(itemOf("9a9a9a9a").querySelectorAll(".standin-entry-actions button").map((b) => [b.textContent, b.getAttribute("aria-label")]),
    [["Grade…", `Grade the stand-in's answer to Megan Bowen's question, asked ${stamp(a.at_ms)}`]]);
  // Its response says it posted nothing, and the status that it waits to be graded, with no
  // Right or Wrong to mark.
  assert.equal(said(inLog("9a9a9a9a").querySelector(".standin-entry-head span")), "Would have answered");
  assert.equal(inLog("9a9a9a9a").querySelector(".standin-mark"), null);
  assert.ok(words(inLog("9a9a9a9a")).includes("Stand-in (AI) response Practice Nothing was posted where it practices."), words(inLog("9a9a9a9a")));
  assert.equal(said(inLog("9a9a9a9a").querySelector(".standin-message-status")), "Status: Waits for you to grade it");
  audit(card);

  // Grade… opens the dialog: the question and the answer quoted, no grade picked, focus on
  // the grades. Escape closes it, giving focus back.
  const opener = gradeOf("9a9a9a9a");
  await fire(opener, "click");
  assert.ok(grading.open);
  assert.equal(document.activeElement, document.querySelector('input[name="standin-grade"]'));
  assert.equal(textOf("#standin-grade-h"), "Grade the answer to Megan Bowen");
  assert.ok(!a.chat_name.startsWith("19:"), a.chat_name);
  assert.equal(textOf("#standin-grade-asked"), `Megan Bowen (megan@contoso.com) asked ${stamp(a.at_ms)} in ${a.chat_name}:`);
  assert.equal(textOf("#standin-grade-question"), a.question);
  assert.equal(textOf("#standin-grade-from"), "The stand-in would have answered, from the topic payments-release:");
  assert.equal(textOf("#standin-grade-answer"), a.practice.answer);
  assert.deepEqual(document.querySelectorAll('input[name="standin-grade"]').filter((r) => r.checked), []);
  assert.deepEqual(shownFields(), ["save"]);
  audit(grading);
  inOrder(grading, 'input[name="standin-grade"]', "#standin-grade-save", "#standin-grade-cancel", "#standin-grade-submit");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!grading.open);
  assert.equal(document.activeElement, opener);

  // No grade picked: the server's refusal shows by the grades.
  await fire(opener, "click");
  const none = await refusal("POST", gradePath, {}, "grade");
  let sent = requests.length;
  await submit("#standin-grade-form", "#standin-grade-submit", "Saving…");
  assert.deepEqual(bodies[sent], {});
  shownAt("standin-grade-grade", none, grading);

  // Small edits: the answer shows to edit, as the stand-in wrote it; sent unchanged, the
  // server's refusal shows next to it.
  await pick("standin-grade", "small-edits");
  assert.deepEqual(shownFields(), ["text", "save"]);
  assert.equal($("#standin-grade-text").value, a.practice.answer);
  const unchanged = await refusal("POST", gradePath, { grade: "small-edits", text: a.practice.answer }, "text");
  await submit("#standin-grade-form");
  shownAt("standin-grade-text", unchanged, grading);

  // Edited and saved to a topic, its own first: busy while it saves; the question leaves the
  // queue and focus goes to the next one's Grade…; the log shows the grade.
  const EDITED = "The payments release ships on Friday, after the design review.";
  await type("#standin-grade-text", EDITED);
  tick("#standin-grade-save");
  await fire($("#standin-grade-save"), "change");
  assert.deepEqual(shownFields(), ["text", "save", "topic"]);
  assert.equal($("#standin-grade-topic").value, "payments-release");
  sent = requests.length;
  await submit("#standin-grade-form", "#standin-grade-submit", "Saving…");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path: gradePath }]);
  assert.deepEqual(bodies[sent], { grade: "small-edits", text: EDITED, topic: "payments-release" });
  assert.ok(!grading.open);
  assert.deepEqual(queued(), ["c3c3c3c3", "b2b2b2b2", "9b9b9b9b", "9c9c9c9c"]);
  assert.equal(document.activeElement, gradeOf("9b9b9b9b"));
  assert.equal(lastToast(), "Graded the answer to Megan Bowen's question small edits and saved it to the topic payments-release");
  const graded = (await logged("9a9a9a9a")).practice.graded;
  await openMessage("9a9a9a9a");
  assert.equal(said(inLog("9a9a9a9a").querySelector(".standin-message-status")), `Status: Graded small edits by you ${stamp(graded.at * 1000)}; as you edited it: ${EDITED}; `
    + "saved to the topic payments-release as an FAQ entry");

  // Wrong takes a note, optional, in place of the answer and the topic; each grading starts
  // afresh.
  await view("waiting");
  await openMessage("9b9b9b9b");
  await fire(gradeOf("9b9b9b9b"), "click");
  assert.deepEqual(shownFields(), ["save"]);
  await pick("standin-grade", "wrong");
  assert.deepEqual(shownFields(), ["note"]);
  const NOTE = "Megan owns the release dates: it should take a message.";
  await type("#standin-grade-note", NOTE);
  sent = requests.length;
  await submit("#standin-grade-form", "#standin-grade-submit", "Saving…");
  assert.deepEqual(bodies[sent], { grade: "wrong", note: NOTE });
  assert.equal(lastToast(), "Graded the answer to Adele Vance's question wrong");

  // Good, as it was: once none waits to be graded, focus goes to the question left.
  await openMessage("9c9c9c9c");
  await fire(gradeOf("9c9c9c9c"), "click");
  await pick("standin-grade", "good");
  sent = requests.length;
  await submit("#standin-grade-form", "#standin-grade-submit", "Saving…");
  assert.deepEqual(bodies[sent], { grade: "good" });
  assert.deepEqual(queued(), ["c3c3c3c3", "b2b2b2b2"]);
  assert.equal(document.activeElement, itemOf("b2b2b2b2").querySelector(".standin-answer"));
  assert.equal(lastToast(), "Graded the answer to Megan Bowen's question good");
  audit(card);
}

async function goingLiveCases() {
  const { audit } = auditing();
  const statusOf = (name) => $(`select[aria-label="Status in ${name}"]`);
  const entryOf = (name) => statusOf(name).closest("li.standin-entry");
  const hintOf = (name) => said($(`#${statusOf(name).id}-hint`));
  const offered = (name) => statusOf(name).querySelectorAll("option").map((o) => [o.value, o.textContent, Boolean(o.disabled)]);
  const listening = async () => (await raw("GET", "/api/standin/listening")).body;
  const choose = async (select, value) => {
    select.value = value;
    await fire(select, "change");
  };
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-listening"), "click");
  let saved = await listening();
  assert.equal(saved.teams_replies.on, true, "the server says Teams replies are on");

  // Each place's status, in its row: Go live is offered where the place meets the bar and
  // Teams replies are on, with its score under it.
  assert.deepEqual(document.querySelectorAll("#standin-listened-list select.standin-place-status").map((s) => s.value),
    ["practice", "practice", "live", "practice"]);
  assert.ok(entryOf("Design review").querySelector(".standin-place-row").contains(statusOf("Design review")));
  assert.deepEqual(offered("Design review"), [["practice", "Practice", false], ["live", "Go live", false], ["paused", "Paused", false]]);
  assert.equal(hintOf("Design review"), "Score: 10 graded, 9 passed (90%). It meets the bar: pick Go live, then save changes.");
  // Under the bar, it isn't offered, and the place says what is missing, in the server's words.
  const weekly = saved.chats[1].score;
  assert.deepEqual(weekly.missing, ["at least 10 graded answers, and it has 3"]);
  assert.deepEqual(offered("Weekly sync")[1], ["live", "Go live", true]);
  assert.equal(hintOf("Weekly sync"), `Score: ${weekly.shown}. To go live, it needs ${weekly.missing[0]}.`);
  assert.deepEqual(offered("Release crew")[1], ["live", "Live", false]);
  assert.equal(hintOf("Release crew"), "Score: nothing graded yet. Live: it posts its replies here.");
  // A place a run sent back to practice says why: the run, its share against the bar, and
  // each case that failed.
  const back = saved.teams[0].sent_back;
  assert.deepEqual(entryOf("Payments").querySelector(".standin-sent-back").children.map(said), [
    `Back in practice since ${stamp(back.at_ms)}: after a change to the topic payments-release, run 5e5e5e5e of its eval `
      + "cases passed 3 of 4 (75%), under the 80% it needs to stay live.",
    'Failed: "Is the payments release on track?": it should answer it, and it took a message.',
  ]);
  audit(dialog);

  // While Teams replies are off, Go live is offered nowhere, and each place says so.
  const on = S.standinState.info.listening.teams_replies;
  S.standinState.info.listening.teams_replies = { on: false, shown: "off: a dry run" };
  S.renderStandinListened();
  assert.deepEqual(offered("Design review")[1], ["live", "Go live", true]);
  assert.equal(hintOf("Design review"),
    "Score: 10 graded, 9 passed (90%). To go live, it needs Teams replies on. Teams replies are off: a dry run.");
  S.standinState.info.listening.teams_replies = on;
  S.renderStandinListened();

  // Going live under the bar, as a page out of date would, is refused next to its status in
  // the server's words, saving nothing.
  await choose(statusOf("Weekly sync"), "live");
  let sent = requests.length;
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  const under = await refusal("PUT", "/api/standin/listening", bodies[sent], "chats[1].status");
  assert.ok(under.includes(`"Weekly sync" can't go live yet: it needs ${weekly.missing[0]}.`), under);
  shownAt("standin-chats-1-status", under);
  assert.equal((await listening()).chats[1].status, "practice");
  await choose(statusOf("Weekly sync"), "practice");

  // Go live in Design review: it is saved live, and the others stay as they are.
  await choose(statusOf("Design review"), "live");
  assert.equal(textOf("#standin-listening-unsaved"), "Unsaved changes on this tab");
  sent = requests.length;
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  assert.deepEqual([...bodies[sent].chats, ...bodies[sent].teams].map((p) => p.status), ["live", "practice", "live", "practice"]);
  assert.equal(lastToast(), "Where it listens saved");
  saved = await listening();
  assert.deepEqual([...saved.chats, ...saved.teams].map((p) => p.status), ["live", "practice", "live", "practice"]);
  assert.deepEqual(offered("Design review")[1], ["live", "Live", false]);
  assert.equal(hintOf("Design review"), "Score: 10 graded, 9 passed (90%). Live: it posts its replies here.");

  // Paused, it reads nothing there.
  await choose(statusOf("Weekly sync"), "paused");
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  assert.equal((await listening()).chats[1].status, "paused");
  assert.equal(hintOf("Weekly sync"), `Score: ${weekly.shown}. Paused: it reads nothing here. To go live, it needs ${weekly.missing[0]}.`);

  // Who and limits sets the bar: a value the server refuses shows next to its field; a lower
  // one offers Go live in Weekly sync.
  await fire($("#standin-tab-rules"), "click");
  assert.deepEqual([$("#standin-least-graded").value, $("#standin-share-passed").value], ["10", "80"]);
  await type("#standin-share-passed", "0");
  const share = await refusal("PUT", "/api/standin", { go_live: { share_passed: 0 } }, "go_live.share_passed");
  await submit("#standin-rules-form", "#standin-rules-submit", "Saving…");
  shownAt("standin-share-passed", share);
  await type("#standin-share-passed", "80");
  await type("#standin-least-graded", "3");
  sent = requests.length;
  await submit("#standin-rules-form", "#standin-rules-submit", "Saving…");
  assert.deepEqual(bodies[sent], { go_live: { least_graded: 3 } });
  assert.equal(lastToast(), "Stand-in settings saved");
  assert.deepEqual(offered("Weekly sync")[1], ["live", "Go live", false]);
  assert.equal(hintOf("Weekly sync"), `Score: ${weekly.shown}. Paused: it reads nothing here. It meets the bar: pick Go live, then save changes.`);
  audit(dialog);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
}

async function evalsCases() {
  const { audit } = auditing();
  const runs = (await raw("GET", "/api/standin/evals")).body.runs;
  assert.deepEqual(runs.map((run) => run.id), ["6f6f6f6f", "5e5e5e5e"]);
  const items = () => $("#standin-evals").children;
  const paragraphs = (li) => li.children.filter((n) => n.localName === "p").map(said);
  await S.loadStandin();
  const sent = requests.length;
  await fire($("#standin-try-open"), "click");
  await S.standinState.evalsLoading;
  assert.deepEqual(requests.slice(sent).filter((r) => r.path === "/api/standin/evals"), [{ method: "GET", path: "/api/standin/evals" }]);
  assert.ok(!$("#standin-panel-try").hidden);

  // Try it shows the runs of every place's eval cases, newest first: the place, when, after a
  // change to which topics and while it was in practice or live, the share passed against the
  // bar, whether it went back to practice, and each case, folded: the latest of the place's
  // cases, when it had more than a run takes.
  assert.equal(said($("#standin-evals-for")), "The runs of every place, newest first. Pick where it's asked to see only that place's.");
  assert.deepEqual(items().map((li) => [li.dataset.id, said(li.querySelector(".standin-entry-head"))]),
    [["6f6f6f6f", "Design review"], ["5e5e5e5e", "Payments"]]);
  const [design, payments] = runs;
  assert.deepEqual(paragraphs(items()[0]), [
    `Run 6f6f6f6f, ${stamp(design.at_ms)}, after a change to the topic payments-release, while it was in practice.`,
    "2 of 2 passed (100%): it needs 80% to stay live.",
  ]);
  assert.equal(said(items()[0].querySelector("summary")), "Each of the latest 2 of its 10 cases");
  assert.deepEqual(paragraphs(items()[1]), [
    `Run 5e5e5e5e, ${stamp(payments.at_ms)}, after a change to the topic payments-release, while it was live.`,
    "3 of 4 passed (75%): it needs 80% to stay live.",
    "It was live and fell under that, so it went back to practice.",
  ]);
  const cases = items()[1].querySelector("details");
  assert.ok(!cases.open);
  assert.equal(said(cases.querySelector("summary")), "Each of its 4 cases");
  assert.deepEqual(cases.querySelectorAll("li").map(said), [
    'Failed "Is the payments release on track?": it should answer it, and it took a message. Why: no topic answers it',
    'Passed "When does the payments release ship?": it should answer it, and it answered. Why: the topic payments-release answers it',
    'Passed "Who signs off the release?": it should answer it, and it answered. Why: the topic payments-release answers it',
    'Passed "Can I expense a team lunch?": it should take a message, and it took a message. Why: no topic answers it',
  ]);
  audit(dialog);

  // Where it's asked picks the place whose runs show, saying when it has none yet.
  await pickFrom("#standin-try-place", JSON.stringify({ chat: "19:design@thread.v2" }));
  assert.deepEqual(items().map((li) => li.dataset.id), ["6f6f6f6f"]);
  assert.equal(said($("#standin-evals-for")), "The runs of Design review (group chat), newest first.");
  await pickFrom("#standin-try-place", JSON.stringify({ team: "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f" }));
  assert.deepEqual(items().map((li) => li.dataset.id), ["5e5e5e5e"]);
  await pickFrom("#standin-try-place", JSON.stringify({ chat: "19:weekly@thread.v2" }));
  assert.deepEqual(items(), []);
  assert.equal(said($("#standin-evals-for")),
    "No run of Weekly sync (meeting chat) yet: its graded questions run again once a topic it answers from changes.");
  audit(dialog);
}

// ---------- a topic's sources ----------
/// A file the page's file picker gives: its name, size and bytes.
class PickedFile {
  constructor(name, text, size = null) {
    const bytes = Buffer.from(text);
    Object.assign(this, { name, type: "", size: size ?? bytes.length, bytes });
  }
  async arrayBuffer() {
    return this.bytes.buffer.slice(this.bytes.byteOffset, this.bytes.byteOffset + this.bytes.length);
  }
}

async function sourcesCases() {
  const { audit, inOrder } = auditing();
  const path = "/api/standin/topics/payments-release/sources";
  const sourcesOf = async () => (await saved()).topics.find((t) => t.name === "payments-release").sources;
  const item = (id) => $(`#standin-source-list li[data-id="${id}"]`);
  /// The facts of source `id` as its row lists them: term → what it says.
  const factsOf = (id) => {
    const dl = item(id).querySelector("dl").children;
    return Object.fromEntries(dl.filter((n) => n.localName === "dt").map((dt) => [dt.textContent, words(dt.nextElementSibling)]));
  };
  const file = (name, text) => ({ name, data: Buffer.from(text).toString("base64") });
  /// Picks `picked` in the file picker `sel`, as the browser does once a button opened it.
  const choose = (sel, picked) => {
    $(sel).files = [picked];
    return fire($(sel), "change");
  };
  const link = "http://127.0.0.1:9/notes";
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");

  // A new topic has none yet: they are added to a topic the stand-in has. Its card lists them.
  assert.ok(!$("#standin-sources-new").hidden && $("#standin-sources-body").hidden);
  assert.equal(textOf("#standin-sources-new"), "Add the topic first, even with no knowledge ticked, then press Change on it to add files, links and Microsoft 365 searches.");
  const card = () => $('button[aria-label="Change payments-release"]').closest("li");
  const cardFacts = () => Object.fromEntries(card().querySelectorAll("dl dt").map((dt) => [dt.textContent, words(dt.nextElementSibling)]));
  assert.equal(cardFacts().Sources, `${link}; "launch plan" in email`);

  // Changing the topic lists them, each with its kind, size, labels, when it was read, when it
  // is read again, what was cut and the knowledge that keeps it; their knowledge isn't among
  // the knowledge to pick, and nothing is unsaved.
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.ok($("#standin-sources-new").hidden && !$("#standin-sources-body").hidden);
  let sources = await sourcesOf();
  const [linked, searched] = sources;
  assert.deepEqual(document.querySelectorAll("#standin-topic-form input.standin-knowledge").map((c) => c.value).sort(),
    ["onboarding", "payments-release"]);
  assert.equal($("#standin-topic-unsaved").textContent, "");
  assert.deepEqual(words(item(1).querySelector(".standin-source-head")), `Link ${link}`);
  assert.deepEqual(factsOf(1), {
    Size: "18 characters", Labels: "None: not from Microsoft 365", Read: stamp(linked.read_ms),
    Refresh: "When you refresh it", "Kept as": "payments-release-source-1",
  });
  assert.ok(!$("#standin-source-1-weekly").checked);
  assert.equal($("#standin-source-1-refresh").textContent, "Refresh");
  assert.equal(words(item(2).querySelector(".standin-source-head")), 'Microsoft 365 search "launch plan" in email');
  assert.deepEqual(factsOf(2), {
    Size: "17 characters", Labels: "General", Read: stamp(searched.read_ms),
    Refresh: `Each week, next after ${stamp(searched.next_refresh_ms)}`, Cut: searched.cut,
    "Kept as": "payments-release-source-2",
  });
  assert.ok($("#standin-source-2-weekly").checked);
  audit(dialog);
  inOrder(dialog, "input.standin-mcp-tool", "#standin-source-1-weekly", "#standin-source-1-refresh", "#standin-source-1-remove",
    "#standin-source-2-weekly", "#standin-source-2-refresh", "#standin-source-2-remove", 'input[name="standin-source-kind"]',
    "#standin-source-add", 'input[name="standin-topic-mode"]', "#standin-topic-submit");

  // A file: Add opens the picker, and the file picked is added, as private knowledge the topic
  // answers from.
  assert.equal($("#standin-source-add").textContent, "Choose a file…");
  assert.ok(!$("#standin-source-file-hint").hidden && $("#standin-source-link-field").hidden && $("#standin-source-weekly-field").hidden);
  let sent = requests.length;
  await fire($("#standin-source-add"), "click");
  assert.equal(requests.length, sent, "Choose a file… only opens the picker");
  await choose("#standin-source-file", new PickedFile("notes.md", "The release ships on 4 June."));
  assert.deepEqual(requests[sent], { method: "POST", path });
  assert.deepEqual(bodies[sent], { file: file("notes.md", "The release ships on 4 June.") });
  sources = await sourcesOf();
  assert.equal(sources.length, 3);
  assert.equal(lastToast(), "Source notes.md added to payments-release");
  assert.equal(words(item(3).querySelector(".standin-source-head")), "File notes.md");
  assert.deepEqual(factsOf(3), {
    Size: "28 characters", Labels: "None: not from Microsoft 365", Read: stamp(sources[2].read_ms),
    Refresh: "When you give the file again", "Kept as": "payments-release-source-3",
  });
  assert.ok(!$("#standin-source-3-weekly"), "a file isn't refreshed each week");
  assert.equal($("#standin-source-3-refresh").textContent, "Refresh from a file…");
  assert.equal(document.activeElement, $("#standin-source-add"));
  assert.ok(cardFacts().Sources.endsWith("; notes.md"), cardFacts().Sources);
  assert.ok(!document.querySelectorAll("#standin-topic-form input.standin-knowledge").some((c) => c.value === "payments-release-source-3"));
  assert.equal($("#standin-topic-unsaved").textContent, "", "adding a source leaves the topic form as it was");
  // One over 10 MB is refused before it is sent.
  sent = requests.length;
  await choose("#standin-source-file", new PickedFile("big.pdf", "%PDF-", 11 * 1024 * 1024));
  assert.equal(requests.length, sent);
  assert.equal($("#standin-source-error").textContent,
    "big.pdf is larger than 10 MB: a source file is PDF, Word (.docx), Markdown (.md) or text (.txt), up to 10 MB.");
  assert.equal(document.activeElement, $("#standin-source-add"));

  // A link that can't be fetched is refused next to it, in the server's words, keeping what
  // was typed; Enter adds it too, without saving the topic.
  await pick("standin-source-kind", "link");
  assert.equal($("#standin-source-error").textContent, "", "picking another kind clears the error");
  assert.ok(!$("#standin-source-link-field").hidden && !$("#standin-source-weekly-field").hidden && $("#standin-source-file-hint").hidden);
  assert.equal($("#standin-source-add").textContent, "Add link");
  await type("#standin-source-link", link);
  tick("#standin-source-weekly");
  let why = await refusal("POST", path, { link, weekly: true }, "link");
  sent = requests.length;
  const adding = fire($("#standin-source-add"), "click");
  assert.equal($("#standin-source-add").textContent, "Adding…");
  assert.ok(held($("#standin-source-add")));
  await adding;
  assert.deepEqual(bodies[sent], { link, weekly: true });
  shownAt("standin-source-link", why);
  assert.equal($("#standin-source-link").value, link);
  sent = requests.length;
  const enter = await fire($("#standin-source-link"), "keydown", { key: "Enter" });
  assert.ok(enter.defaultPrevented, "Enter doesn't submit the topic form");
  assert.deepEqual(requests.slice(sent), [{ method: "POST", path }]);
  shownAt("standin-source-link", why);
  assert.equal((await sourcesOf()).length, 3, "a refused source keeps nothing");

  // A Microsoft 365 search: what to look for, where, and the labels its askers may get; one
  // refused shows next to what to look for.
  await pick("standin-source-kind", "search");
  assert.ok(!$("#standin-source-query-field").hidden && !$("#standin-source-from-field").hidden && $("#standin-source-link-field").hidden);
  assert.equal($("#standin-source-add").textContent, "Add search");
  const allowed = (await saved()).labels.labels;
  assert.ok(allowed.length);
  assert.equal(textOf("#standin-source-labels-hint"),
    `What it finds keeps its sensitivity labels. Its askers may get ${allowed.join(", ")} (Who and limits, What it may share): a search that finds other labels, or content without label information, is refused.`);
  await pickFrom("#standin-source-from", "email");
  why = await refusal("POST", path, { search: { query: "", from: "email" }, weekly: true }, "search");
  sent = requests.length;
  await fire($("#standin-source-add"), "click");
  assert.deepEqual(bodies[sent], { search: { query: "", from: "email" }, weekly: true });
  shownAt("standin-source-query", why);
  audit(dialog);

  // A refresh that fails keeps the last copy: its size and when it was read stay, and it says
  // why, in the server's words.
  sent = requests.length;
  const refreshing = fire($("#standin-source-1-refresh"), "click");
  assert.equal($("#standin-source-1-refresh").textContent, "Refreshing…");
  await refreshing;
  assert.deepEqual(requests[sent], { method: "POST", path: `${path}/1/refresh` });
  const failed = (await sourcesOf())[0];
  assert.ok(failed.failed, "the refresh fails: a loopback link isn't fetched");
  assert.equal(failed.read_ms, linked.read_ms);
  assert.equal($("#standin-source-list-error").textContent, `Couldn't refresh ${link}: ${failed.failed.why}`);
  assert.equal(textOf("#standin-source-1-failed"), `Its last refresh failed ${stamp(failed.failed.at_ms)}: ${failed.failed.why}`);
  assert.ok(words(item(1)).includes(`It keeps the copy read ${stamp(linked.read_ms)}, of 18 characters.`), words(item(1)));
  assert.equal(factsOf(1).Size, "18 characters");
  assert.equal(factsOf(1).Read, stamp(linked.read_ms));
  assert.equal($("#standin-source-1-refresh").getAttribute("aria-describedby"), "standin-source-1-failed");
  assert.equal(document.activeElement, $("#standin-source-1-refresh"));
  audit(dialog);

  // Weekly refresh, on and off.
  tick("#standin-source-1-weekly");
  sent = requests.length;
  await fire($("#standin-source-1-weekly"), "change");
  assert.deepEqual([requests[sent], bodies[sent]], [{ method: "PUT", path: `${path}/1` }, { weekly: true }]);
  let now = (await sourcesOf())[0];
  assert.ok(now.weekly);
  assert.equal(factsOf(1).Refresh, `Each week, next after ${stamp(now.next_refresh_ms)}`);
  assert.equal(lastToast(), `${link} is refreshed each week`);
  assert.equal(document.activeElement, $("#standin-source-1-weekly"));
  assert.ok($("#standin-source-1-weekly").checked);
  tick("#standin-source-1-weekly", false);
  await fire($("#standin-source-1-weekly"), "change");
  assert.ok(!(await sourcesOf())[0].weekly);
  assert.equal(factsOf(1).Refresh, "When you refresh it");

  // A file is refreshed from the file given again; one the agent can't read keeps the last copy.
  sent = requests.length;
  await fire($("#standin-source-3-refresh"), "click");
  assert.equal(requests.length, sent, "Refresh from a file… only opens the picker");
  await choose("#standin-source-3-file", new PickedFile("notes.md", "The release ships on 11 June."));
  assert.deepEqual([requests[sent], bodies[sent]], [{ method: "POST", path: `${path}/3/refresh` }, { file: file("notes.md", "The release ships on 11 June.") }]);
  assert.equal(lastToast(), "Refreshed notes.md");
  assert.equal(factsOf(3).Size, "29 characters");
  assert.equal($("#standin-source-list-error").textContent, "");
  await choose("#standin-source-3-file", new PickedFile("notes.pdf", "not a PDF"));
  now = (await sourcesOf())[2];
  assert.ok(now.failed?.why.startsWith("notes.pdf is named as a PDF but isn't one"), JSON.stringify(now));
  assert.equal($("#standin-source-list-error").textContent, `Couldn't refresh notes.md: ${now.failed.why}`);
  assert.equal(factsOf(3).Size, "29 characters");

  // At 20 sources, the most a topic has, Add is off, saying why; removing one turns it on.
  await pick("standin-source-kind", "file");
  for (let i = 0; i < 16; i += 1) {
    assert.equal((await raw("POST", path, { file: file(`more-${i}.md`, `More ${i}.`) })).status, 200);
  }
  await fire($("#standin-source-add"), "click");
  await choose("#standin-source-file", new PickedFile("last.md", "The last one."));
  assert.equal((await sourcesOf()).length, 20);
  assert.equal($("#standin-source-list").children.length, 20);
  assert.equal(textOf("#standin-source-full"), "It has 20 sources, the most a topic has: remove one to add another.");
  assert.ok($("#standin-source-add").disabled);
  audit(dialog);
  sent = requests.length;
  await confirming($("#standin-source-2-remove"), true, 'Remove the source "launch plan" in email?');
  assert.deepEqual(requests[sent], { method: "DELETE", path: `${path}/2` });
  assert.equal(lastToast(), 'Source "launch plan" in email removed');
  assert.ok(!item(2));
  assert.equal(textOf("#standin-source-full"), "");
  assert.ok(!$("#standin-source-add").disabled);
  assert.ok(!cardFacts().Sources.includes("launch plan"));
  // Added elsewhere meanwhile: the server's refusal says why.
  assert.equal((await raw("POST", path, { file: file("elsewhere.md", "Added elsewhere.") })).status, 200);
  why = await refusal("POST", path, { file: file("late.md", "Too late.") }, "file");
  await fire($("#standin-source-add"), "click");
  await choose("#standin-source-file", new PickedFile("late.md", "Too late."));
  assert.equal($("#standin-source-error").textContent, why);
  assert.ok(why.includes("20 sources already"), why);
  assert.equal(document.activeElement, $("#standin-source-add"));
  assert.equal((await sourcesOf()).length, 20);

  // Discarding the edits with the topic's Cancel goes back to adding a topic.
  await confirming($("#standin-topic-cancel"), true, "Discard your changes?");
  assert.ok(!$("#standin-sources-new").hidden && $("#standin-sources-body").hidden);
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

/// The page's checks of `root`, as the accessibility cases make them: `audit` (names, lists,
/// errors tied to fields, keyboard stops and both themes' contrast) and `inOrder` (the
/// keyboard reaches `sels` in that order); and `ref`, the nodes an ARIA attribute names.
function auditing() {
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
  return { audit, inOrder, ref };
}

async function accessibilityCases() {
  const { audit, inOrder, ref } = auditing();
  const key = async (value) => assert.ok((await fire(document.activeElement, "keydown", { key: value })).defaultPrevented, `${value} should be handled`);
  const selected = () => document.querySelectorAll("#standin-tabs [role=tab]").filter((t) => t.getAttribute("aria-selected") === "true").map((t) => t.id);

  await S.loadStandin();
  assert.deepEqual(rows(), ["c3c3c3c3", "b2b2b2b2"], "tests/ui.rs seeds the queue and the log");
  audit(card);
  // Messages: its views, the digest's jump, the search, the filter, then the list as one Tab
  // stop; a message picked, the reading pane's buttons and the message's links follow.
  await openMessage("a1a1a1a1");
  audit(card);
  inOrder(card, "#standin-toggle", "#standin-open", "#standin-try-open", "#standin-view-waiting", "#standin-view-all",
    "#standin-jump-digest", "#standin-messages-search", "#standin-log-kind", '#standin-messages .standin-row-open[tabindex="0"]',
    "#standin-reader-next", "#standin-reader a[href]");
  assert.deepEqual(stops($("#standin-messages")), [rowOf("a1a1a1a1")], "the arrow keys move between the rows");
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

  // The reply Answer… opens under the response: named by its heading, its fields labelled and
  // tied to their errors, in order, the topic too once Save to topic is ticked, then Hide,
  // Cancel and the button that sends, described by where it goes. Escape hides it, focus on
  // Resume; Discard gives focus back to Answer….
  const at = (id, name) => `#standin-compose-${id}-${name}`;
  await openMessage("b2b2b2b2");
  await fire(waitingIn("b2b2b2b2").querySelector(".standin-answer"), "click");
  const answering = $("#standin-compose-b2b2b2b2");
  assert.equal(document.activeElement, $(at("b2b2b2b2", "text")));
  assert.equal(textOf(`#${answering.getAttribute("aria-labelledby")}`), "Your answer to Megan Bowen");
  audit(answering);
  inOrder(answering, at("b2b2b2b2", "draft"), at("b2b2b2b2", "context-toggle"), at("b2b2b2b2", "text"), at("b2b2b2b2", "note"),
    at("b2b2b2b2", "send"), at("b2b2b2b2", "save"), at("b2b2b2b2", "hide"), at("b2b2b2b2", "cancel"), at("b2b2b2b2", "submit"));
  // Redraft is there once Your answer has text (#3803).
  await type(at("b2b2b2b2", "text"), "Mine.");
  tick(at("b2b2b2b2", "save"));
  await fire($(at("b2b2b2b2", "save")), "change");
  for (const name of ["text", "note", "send", "topic"]) {
    const id = `standin-compose-b2b2b2b2-${name}`;
    assert.ok(ref($(`#${id}`), "aria-describedby").some((p) => p.id === `${id}-error` && p.getAttribute("role") === "alert"),
      `#${id} must be described by its error`);
    $(`#${id}-error`).textContent = "the server's words";
  }
  $(at("b2b2b2b2", "error")).textContent = "the server's words";
  $(at("b2b2b2b2", "draft-error")).textContent = "the server's words";
  assert.equal($(at("b2b2b2b2", "draft-error")).getAttribute("role"), "alert");
  audit(answering);
  inOrder(answering, at("b2b2b2b2", "draft"), at("b2b2b2b2", "text"), at("b2b2b2b2", "note"), at("b2b2b2b2", "redraft"),
    at("b2b2b2b2", "send"), at("b2b2b2b2", "save"), at("b2b2b2b2", "topic"), at("b2b2b2b2", "hide"), at("b2b2b2b2", "cancel"),
    at("b2b2b2b2", "submit"));
  // Context… (#2826) opens what a draft reads in the reply, labelled and listed like the rest.
  await fire($(at("b2b2b2b2", "context-toggle")), "click");
  assert.ok(!$(at("b2b2b2b2", "context")).hidden);
  audit(answering);
  await fire($(at("b2b2b2b2", "context-toggle")), "click");
  $(at("b2b2b2b2", "text")).focus();
  await key("Escape");
  const kept = $("#standin-compose-b2b2b2b2-held");
  assert.equal(document.activeElement, kept.querySelector(".standin-compose-resume"));
  audit($("#standin-reader"));
  await confirming(kept.querySelector(".standin-compose-drop"), true, "Discard your answer?");
  assert.equal(document.activeElement, waitingIn("b2b2b2b2").querySelector(".standin-answer"));
  // A question asked as a peer can't be sent: the box is out of the keyboard order, and its
  // hint says why.
  await openMessage("c3c3c3c3");
  await fire(waitingIn("c3c3c3c3").querySelector(".standin-answer"), "click");
  const peer = $("#standin-compose-c3c3c3c3");
  audit(peer);
  assert.ok(!stops(peer).includes($(at("c3c3c3c3", "send"))));
  await fire($(at("c3c3c3c3", "cancel")), "click");
  assert.equal($("#standin-compose-c3c3c3c3"), null);
  await fire($("#standin-open"), "click");
  audit(dialog);
  // Status, Replies, then Digest and retention (#1849): the away message is in Status, after
  // When you count as away; Your name opens Replies, before the label, and Tell askers how sure
  // it is ends it.
  inOrder(dialog, "#standin-close", "#standin-tab-general", "#standin-panel-general", "#standin-enabled",
    'input[name="standin-away"]', "#standin-away-message", "#standin-owner-name", "#standin-label", "#standin-model",
    "#standin-agent", "#standin-confidence-label", "#standin-digest-daily", "#standin-retention", "#standin-general-cancel",
    "#standin-general-submit");
  assert.deepEqual(stops(dialog).filter((n) => n.matches("[role=tab]")).map((n) => n.id), ["standin-tab-general"],
    "the tabs are one stop: the arrow keys move between them");

  // Each tab in sections (#1849), each a heading and a line saying what it holds, then its
  // controls, with the dialog's headings in order (none skips a level).
  const SECTIONS = {
    "#standin-panel-general": [
      ["Status", ["#standin-enabled", "#standin-away", "#standin-away-message"]],
      ["Replies", ["#standin-owner-name", "#standin-label", "#standin-model", "#standin-agent", "#standin-confidence-label"]],
      ["Digest and retention", ["#standin-digest-daily", "#standin-retention"]],
    ],
    "#standin-topic-form": [
      ["The topic", ["#standin-topic-name", "#standin-topic-about"]],
      ["What it answers from", ["#standin-topic-knowledge", "#standin-topic-skills", "#standin-topic-mcp"]],
      ["Its sources", ["#standin-sources-new", "#standin-source-list", "#standin-source-add"]],
      ["How it answers", ["#standin-topic-mode", "#standin-topic-expert"]],
      ["How its replies read", ["#standin-topic-tone", "#standin-topic-style"]],
      ["Confidence", ["#standin-topic-post-at", "#standin-topic-draft-at", "#standin-topic-fresh-days"]],
    ],
    "#standin-panel-listening": [
      ["Chats you haven't listed", ["#standin-unlisted"]],
      ["Mention names (optional)", ["#standin-mention-list", "#standin-mention-names", "#standin-mention-add"]],
      ["Places", ["#standin-listened-list"]],
      ["Add a chat, team or channel", ["#standin-find-form", "#standin-find-list"]],
      ["Learn from this place", ["#standin-learn-form", "#standin-learn-run", "#standin-learn-topic", "#standin-learn-drafts"]],
      ["Polls", ["#standin-read-list", "#standin-read-toggle", "#standin-read-history"]],
    ],
    "#standin-panel-rules": [
      ["Never answers", ["#standin-never-list", "#standin-never-subject", "#standin-never-submit"]],
      ["Who it answers", ["#standin-audience", "#standin-allow", "#standin-deny"]],
      ["What it may share", ["#standin-labels"]],
      ["Urgent issues", ["#standin-esc-name", "#standin-esc-user"]],
      ["Limits", ["#standin-per-day", "#standin-cooldown"]],
      ["Going live", ["#standin-least-graded", "#standin-share-passed"]],
    ],
    "#standin-panel-drafts": [
      ["Memory and knowledge", ["#standin-drafts-memory", "#standin-drafts-knowledge"]],
      ["MCP tools", ["#standin-drafts-mcp-list"]],
      ["Skills", ["#standin-drafts-skill-search", "#standin-drafts-skills-list"]],
    ],
    "#standin-panel-try": [
      ["Try a question", ["#standin-try-asker", "#standin-try-place", "#standin-try-question"]],
      ["Result", ["#standin-try-result"]],
      ["Eval runs", ["#standin-evals"]],
    ],
  };
  const headingOf = (section) => words(section.querySelector("h3, h4"));
  for (const [root, sections] of Object.entries(SECTIONS)) {
    const shownSections = $(root).querySelectorAll(".form-section").filter((s) => !s.matches(".standin-topic"));
    assert.deepEqual(shownSections.map(headingOf), sections.map(([heading]) => heading), `${root}'s sections`);
    for (const [heading, held] of sections) {
      const section = shownSections.find((s) => headingOf(s) === heading);
      assert.ok(section.querySelector(".form-section-about"), `${heading} says what it holds`);
      for (const sel of held) assert.ok(section.contains($(sel)), `${sel} is in ${heading}`);
    }
  }
  let level = 2;
  for (const heading of dialog.querySelectorAll("h2, h3, h4")) {
    const at = Number(heading.localName.slice(1));
    assert.ok(at <= level + 1, `${desc(heading)} (h${at}) skips a level after h${level}`);
    level = at;
  }
  for (const id of ["general", "listening", "rules", "drafts"]) {
    const footer = $(`#standin-${id}-submit`).closest(".form-footer");
    assert.ok(footer && footer.contains($(`#standin-${id}-cancel`)) && footer.contains($(`#standin-${id}-unsaved`)),
      `${id}'s footer holds Cancel, Save changes and what is unsaved`);
    assert.equal($(`#standin-${id}-submit`).textContent, "Save changes");
  }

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
    "input.standin-knowledge", "#standin-skill-search", "input.standin-skill", "#standin-skill-all",
    "input.standin-mcp-tools", "input.standin-mcp-tool",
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
  assert.deepEqual(selected(), ["standin-tab-drafts"]);
  audit(dialog);
  inOrder(dialog, "#standin-tab-drafts", "#standin-panel-drafts", "#standin-drafts-memory", "#standin-drafts-knowledge",
    "#standin-drafts-cancel", "#standin-drafts-submit");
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

  // Where it listens: its fields labelled and tied to their errors, in order.
  $("#standin-tab-rules").focus();
  await key("ArrowLeft");
  assert.deepEqual(selected(), ["standin-tab-listening"]);
  audit(dialog);
  inOrder(dialog, "#standin-tab-listening", "#standin-panel-listening", 'input[name="standin-unlisted"]',
    "#standin-mention-names", "#standin-listening-cancel", "#standin-listening-submit",
    'input[name="standin-find-what"]', "#standin-find-text", "#standin-find-submit");
  // A listed chat picking its topics and a channel taking its team's, as the tab lists them
  // before they are saved: each setting labelled and tied to its hint and its error, in order,
  // its errors in both themes' colors.
  const listedNow = S.standinState.listening;
  const [chatAt, channelAt] = [listedNow.chats.length, listedNow.channels.length];
  listedNow.chats.push({ id: "19:a11y@thread.v2", name: "Design review", kind: "group", mode: "any-question", when: "away", topics: [], off_subject: null, brief: "" });
  listedNow.channels.push({ team: "Payments", team_id: null, channel: "Releases", channel_id: null, mode: "mentioned", when: "away", topics: null, off_subject: "take-message", brief: "Release managers ask here." });
  vm.runInContext("renderStandinListened()", sandbox);
  const [chatId, channelId] = [`#standin-chats-${chatAt}`, `#standin-channels-${channelAt}`];
  audit(dialog);
  inOrder(dialog, "#standin-mention-names", 'select[aria-label="Mode in Design review"]', `${chatId}-topics`,
    `${chatId}-off-subject`, "fieldset.standin-topic-pick:not([hidden]) input", `${chatId}-brief`, 'select[aria-label="Mode in Payments / Releases"]',
    `${channelId}-topics`, `${channelId}-off-subject`, `${channelId}-brief`, "#standin-listening-submit");
  for (const id of [`${chatId}-topics`, `${chatId}-off-subject`, `${chatId}-brief`]) $(`${id}-error`).textContent = "the server's words";
  audit(dialog);

  // Escape asks about the changes on the other tabs before returning to the opener.
  await key("Escape");
  await discardChanges();
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#standin-open"));

  await fire($("#standin-try-open"), "click");
  assert.equal(document.activeElement, $("#standin-try-asker"));
  audit(dialog);
  inOrder(dialog, "#standin-tab-try", "#standin-panel-try", "#standin-try-asker", "#standin-try-place", "#standin-try-question",
    "#standin-try-images-add", "#standin-try-cancel", "#standin-try-submit");
  await type("#standin-try-asker", "Adele Vance <adele@contoso.com>");
  await type("#standin-try-question", "When does the payments release ship?");
  await submit("#standin-try-form");
  assert.ok($("#standin-try-result .standin-reply"), "the reply shows");
  assert.equal($("#standin-try-result").getAttribute("aria-live"), "polite");
  audit(dialog);
  await key("Escape");
  assert.equal(document.activeElement, $("#standin-try-open"));
}

// ---------- tone, reactions and the written reply (#2038) ----------
// tests/ui.rs gives the stand-in the topics payments-release and onboarding, lists the group
// chat Design review, and seeds two reactions the stand-in suggested for questions that mention
// Alice: f6f6f6f6, 🎉 to Megan's congratulations, and a7a7a7a7, ✅ to Adele's question, not added
// as Work IQ refused it. Its model writes the replies.
async function writingCases() {
  const { audit, inOrder } = auditing();
  const pay = "/api/standin/topics/payments-release";
  const listeningPath = "/api/standin/listening";
  const topicOf = async () => (await saved()).topics.find((t) => t.name === "payments-release");
  const tones = [
    ["professional", "Professional: courteous and businesslike"],
    ["friendly", "Friendly: warm and approachable, still professional"],
    ["brief", "Brief: as short as it can be"],
  ];

  // Waiting for you: each reaction suggested, oldest first, with what it means and why it
  // fits, or why it wasn't added; the log says it too.
  await S.loadStandin();
  const suggested = (await raw("GET", "/api/standin/queue")).body.reactions;
  assert.deepEqual(suggested.map((entry) => entry.id), ["f6f6f6f6", "a7a7a7a7"]);
  await fire($("#standin-jump-reactions"), "click");
  assert.ok(!$("#standin-reactions-h").hidden && !$("#standin-reactions").hidden);
  assert.equal(textOf("#standin-reactions-h"), "Suggested reactions");
  const item = (id) => $(`#standin-reactions li[data-id="${id}"]`);
  for (const entry of suggested) await fire(item(entry.id).querySelector(".standin-reaction-open"), "click");
  const f6 = suggested[0];
  assert.ok(!f6.chat_name.startsWith("19:"), f6.chat_name);
  assert.equal(words(item("f6f6f6f6")), `Megan Bowen (megan@contoso.com) Asked ${stamp(f6.at_ms)} in ${f6.chat_name} Question: ${f6.question} `
    + "Suggested reaction: 🎉 (congratulations): the message congratulates you or shares good news. Dismiss");
  const a7 = words(item("a7a7a7a7"));
  assert.ok(a7.includes("Suggested reaction: ✅ (answered or done): the stand-in answered it. Not added: Work IQ refused it "
    + "(a policy denies the call), so the stand-in only suggests reactions until you set a place to react again."), a7);
  const dismiss = item("f6f6f6f6").querySelector(".standin-reaction-dismiss");
  assert.equal(dismiss.getAttribute("type"), "button");
  assert.equal(dismiss.getAttribute("aria-label"), `Dismiss the reaction suggested for Megan Bowen's question, asked ${stamp(f6.at_ms)}`);
  const logged = words(await loggedCard("f6f6f6f6"));
  assert.ok(logged.includes("Reaction: 🎉 (congratulations), suggested to you; it fits as the message congratulates you or shares good news."), logged);
  audit(card);
  // Messages' jump button names them and takes focus to them, past the messages.
  assert.ok(!$("#standin-jump-reactions").hidden);
  assert.equal(textOf("#standin-jump-reactions"), "Suggested reactions (2)");
  await fire($("#standin-jump-reactions"), "click");
  assert.equal(document.activeElement, $("#standin-reactions"));

  // Dismiss takes one off, the log keeping it, and focus goes to the next; the last, to
  // Messages' list.
  let sent = requests.length;
  const done = fire(dismiss, "click");
  assert.equal(dismiss.textContent, "Dismissing…");
  assert.ok(held(dismiss), "Dismiss is held while it sends");
  await done;
  assert.deepEqual(requests[sent], { method: "POST", path: "/api/standin/log/f6f6f6f6/reaction/dismiss" });
  assert.deepEqual($("#standin-reactions").children.map((li) => li.dataset.id), ["a7a7a7a7"]);
  assert.equal(document.activeElement, item("a7a7a7a7").querySelector(".standin-reaction-dismiss"));
  assert.equal(lastToast(), "Dismissed the reaction suggested for Megan Bowen's question");
  assert.equal(textOf("#standin-jump-reactions"), "Suggested reactions (1)");
  const kept = words(loggedIn("f6f6f6f6"));
  assert.ok(kept.includes("you dismissed it"), kept);
  await fire(item("a7a7a7a7").querySelector(".standin-reaction-dismiss"), "click");
  assert.ok($("#standin-reactions").hidden && $("#standin-reactions-h").hidden, "nothing more waits");
  assert.ok($("#standin-jump-reactions").hidden);
  assert.equal(document.activeElement, $("#standin-messages"));
  const again = await raw("POST", "/api/standin/log/a7a7a7a7/reaction/dismiss");
  assert.equal(again.status, 400, "a dismissed suggestion waits no more");

  // Topics: a topic's tone, the default or one of three, and its style note.
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");
  assert.equal(words(document.querySelector('label[for="standin-topic-tone"]')), "Tone");
  assert.equal(words(document.querySelector('label[for="standin-topic-style"]')), "Style note (optional)");
  assert.deepEqual(optionsOf("#standin-topic-tone"), [["", "Default"], ...tones]);
  audit(dialog);
  inOrder(dialog, "#standin-topic-expert", "#standin-topic-tone", "#standin-topic-style", "#standin-topic-post-at",
    "#standin-topic-cancel", "#standin-topic-submit");
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.equal($("#standin-topic-tone").value, "");
  await pickFrom("#standin-topic-tone", "friendly");
  // A note over 300 characters is refused next to it, in the server's words, saving nothing.
  const long = "x".repeat(301);
  await type("#standin-topic-style", long);
  const base = { about: "The payments release", knowledge: ["payments-release"], skills: [], mcp: {}, mode: "answer", expert: "" };
  const why = await refusal("PUT", pay, { ...base, tone: "friendly", style: long }, "style");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  shownAt("standin-topic-style", why);
  assert.equal((await topicOf()).tone, null, "a refused change saves nothing");
  await type("#standin-topic-style", "Use dates, not weekdays");
  sent = requests.length;
  await submit("#standin-topic-form");
  assert.deepEqual([bodies[sent].tone, bodies[sent].style], ["friendly", "Use dates, not weekdays"]);
  const topic = await topicOf();
  assert.deepEqual([topic.tone, topic.style], ["friendly", "Use dates, not weekdays"]);
  assert.ok(textOf("#standin-topic-list").includes("Tone friendly; style note: \"Use dates, not weekdays\""), textOf("#standin-topic-list"));
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.deepEqual([$("#standin-topic-tone").value, $("#standin-topic-style").value], ["friendly", "Use dates, not weekdays"]);
  await fire($("#standin-topic-cancel"), "click");

  // Where it listens: a chat's tone, style note and reactions, none of its own until picked.
  if (!dialog.open) await fire($("#standin-open"), "click");
  await fire($("#standin-tab-listening"), "click");
  const id = "standin-chats-0";
  for (const [key, label] of [["tone", "Tone of replies"], ["style", "Style note (optional)"], ["reactions", "Reactions"]]) {
    assert.equal(words(document.querySelector(`label[for="${id}-${key}"]`)), label);
  }
  assert.deepEqual(optionsOf(`#${id}-tone`), [["", "Default"], ...tones]);
  assert.deepEqual(optionsOf(`#${id}-reactions`), [["off", "Off (default)"], ["suggest", "Suggest one to you"], ["react", "React automatically"]]);
  assert.deepEqual([$(`#${id}-tone`).value, $(`#${id}-style`).value, $(`#${id}-reactions`).value], ["", "", "off"]);
  assert.ok(textOf(`#${id}-reactions-hint`).includes("Only 👀 👍 ✅ 🙏 🎉, never a negative one."), textOf(`#${id}-reactions-hint`));
  audit(dialog);
  inOrder(dialog, `#${id}-draft-at`, `#${id}-tone`, `#${id}-style`, `#${id}-reactions`, "#standin-listening-submit");
  await pickFrom(`#${id}-tone`, "brief");
  await pickFrom(`#${id}-reactions`, "suggest");
  // A note of two lines is refused next to it, in the server's words.
  await type(`#${id}-style`, "Use first names\nand dates");
  const twoLines = await refusal("PUT", listeningPath,
    { chats: [{ id: "19:design@thread.v2", name: "Design review", kind: "group", style: "Use first names\nand dates" }] }, "chats[0].style");
  await submit("#standin-listening-form", "#standin-listening-submit", "Saving…");
  shownAt(`${id}-style`, twoLines);
  await type(`#${id}-style`, "Use first names");
  sent = requests.length;
  await submit("#standin-listening-form");
  const chat = bodies[sent].chats[0];
  assert.deepEqual([chat.tone, chat.style, chat.reactions], ["brief", "Use first names", "suggest"]);
  const listed = (await raw("GET", listeningPath)).body.chats[0];
  assert.deepEqual([listed.tone, listed.style, listed.reactions], ["brief", "Use first names", "suggest"]);
  assert.equal(lastToast(), "Where it listens saved");
  await fire($("#standin-listening-cancel"), "click");

  // Try it shows the reply the model wrote as it would post: the label first, a greeting by
  // first name, the answer with its key term in bold, and what the writing step did, in the
  // topic's tone anywhere not listed.
  const asker = "Adele Vance <adele@contoso.com>";
  const question = "When does the payments release ship?";
  await fire($("#standin-try-open"), "click");
  await type("#standin-try-asker", asker);
  await type("#standin-try-question", question);
  const tried = (await raw("POST", "/api/standin/try", { asker, question })).body;
  assert.equal(tried.writing.template, undefined, JSON.stringify(tried.writing));
  assert.equal(tried.writing.shown, "by the model, in the tone friendly (the topic's), with a style note; the reply check passed it");
  await submit("#standin-try-form", "#standin-try-submit", "Trying…");
  const result = $("#standin-try-result");
  const written = result.querySelector(".standin-written");
  assert.ok(written, "the written reply shows as it would post");
  const blocks = written.children.map((n) => [n.localName, words(n)]);
  assert.deepEqual(blocks.slice(0, 3), [
    ["p", "Alice Smith's stand-in (AI)"], ["p", "Hi Adele,"], ["p", "The payments release ships on Friday ."],
  ]);
  assert.equal(written.children[0].querySelector("b").textContent, "Alice Smith's stand-in (AI)", "the label first, in bold");
  assert.ok(written.querySelectorAll("b").some((b) => b.textContent === "Friday"), "its key term in bold");
  assert.ok(blocks.some(([tag, text]) => tag === "ul" && text.includes("Payments release plan")), JSON.stringify(blocks));
  assert.deepEqual(blocks.at(-1), ["p", "Alice Smith can confirm when they're back."]);
  assert.equal(words(result.querySelector(".standin-writing")), `Written: ${tried.writing.shown}.`);
  // In Design review, the chat's tone wins.
  const design = JSON.stringify({ chat: "19:design@thread.v2" });
  await pickFrom("#standin-try-place", design);
  await submit("#standin-try-form");
  assert.ok(result.querySelector(".standin-written"), "the written reply shows");
  assert.equal(words(result.querySelector(".standin-writing")),
    "Written: by the model, in the tone brief (the place's), with a style note; the reply check passed it.");
  audit(dialog);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
}

// ---------- Learn from this place (#1844) ----------
// tests/ui.rs gives the stand-in the topics payments-release and onboarding, lists the group
// chat Design review and the channel Platform / General (private, a guest among its members,
// in the fake Work IQ CLI's teams mode), and seeds Learn from this place: its last run, on
// Design review, stopped by the stand-in's Work IQ budget after drafting 3 entries, each
// waiting for review: 1 and 3 Alice's, with a link to the message; 2 Megan's, without one.
async function learningCases() {
  const { audit, inOrder } = auditing();
  const learnPath = "/api/standin/learn";
  const learned = async () => (await raw("GET", learnPath)).body;
  const cap = (text) => `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
  const drafts = () => $("#standin-learn-drafts").children.map((li) => li.dataset.id);
  const draftOf = (id) => $(`#standin-learn-drafts li[data-id="${id}"]`);
  const design = JSON.stringify({ chat: "19:design@thread.v2" });
  const general = JSON.stringify({ team: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", channel: "19:platgeneral@thread.tacv2" });
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await S.standinState.learnLoading;
  await fire($("#standin-tab-listening"), "click");
  const before = await learned();

  // The last run says why it ended, in the server's words: out of budget here.
  assert.equal(before.run.stopped_by, "budget");
  assert.equal(said($("#standin-learn-status")), `Out of budget ${cap(before.run.shown)}.`);
  assert.ok(before.run.shown.endsWith("the stand-in's daily Work IQ budget is used up"), before.run.shown);
  assert.equal(said($("#standin-learn-when")), `Started ${stamp(before.run.started_ms)}; ended ${stamp(before.run.updated_ms)}.`);
  assert.ok($("#standin-learn-stop").hidden, "Stop shows only while a run goes");
  assert.ok(!$("#standin-learn-submit").disabled);

  // Under the form, how many of the stand-in's Work IQ calls a run may use today, in the
  // server's words: it keeps half of its daily budget for answering.
  assert.equal(before.calls.kept, before.calls.per_day / 2);
  assert.ok(before.calls.may_use > 0, JSON.stringify(before.calls));
  assert.ok(before.calls.shown.startsWith(`may use up to ${before.calls.may_use} more Work IQ calls today`), before.calls.shown);
  assert.equal(said($("#standin-learn-calls")), `A run ${before.calls.shown}.`);
  assert.equal($("#standin-learn-submit").getAttribute("aria-describedby"), "standin-learn-calls");

  // The form: a place listed and saved, the window (30 days by default) and the people whose
  // answers count.
  assert.deepEqual(optionsOf("#standin-learn-place"), [
    ["", "Choose a place…"], [design, "Design review (group chat)"], [general, "Platform / General (channel)"],
  ]);
  assert.equal(checkedIn("standin-learn-days"), "30");
  assert.deepEqual(optionsOf("#standin-learn-topic"), [["payments-release", "payments-release"], ["onboarding", "onboarding"]]);
  assert.equal($("#standin-learn-topic").value, "payments-release");

  // Each draft: its question, its answer, who answered and when, the place, its label and a link
  // to the message, with Approve, Edit and Reject.
  assert.deepEqual(drafts(), ["1", "2", "3"]);
  const [first, second] = before.drafts;
  const one = draftOf("1");
  assert.equal(said(one.querySelector(".standin-entry-head")), first.question);
  assert.equal(said(one.querySelector(".standin-learn-answer")), first.answer);
  assert.deepEqual(one.querySelector("dl").children.map(said), [
    "Answered by", `Alice Smith, ${stamp(first.answered_ms)}`, "From", 'the group chat "Design review"', "Label", "General",
  ]);
  const link = one.querySelector("a[href]");
  assert.equal(link.getAttribute("href"), first.link);
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");
  assert.equal(link.textContent, "Open the message in Teams");
  // Its accessible name starts with the text it shows (axe's label-content-name-mismatch).
  assert.ok(link.getAttribute("aria-label").startsWith("Open the message in Teams, answering"));
  assert.equal(said(draftOf("2").querySelector("dl").children[1]), `Megan Bowen, ${stamp(second.answered_ms)}`);
  assert.ok(said(draftOf("2")).includes("Work IQ gave no link to the message."));
  assert.deepEqual(one.querySelectorAll(".standin-entry-actions button").map((b) => [b.textContent, b.getAttribute("aria-label")]), [
    ["Approve", `Approve "${first.question}"`], ["Edit", `Edit "${first.question}"`], ["Reject", `Reject "${first.question}"`],
  ]);
  audit(dialog);
  inOrder(dialog, "#standin-listening-submit", "#standin-learn-place", 'input[name="standin-learn-days"]:checked',
    "#standin-learn-experts", "#standin-learn-submit", "#standin-learn-topic", "#standin-learn-draft-1-approve",
    "#standin-learn-draft-1-edit", "#standin-learn-draft-1-reject");

  // Each saved place's row picks it to learn from; the window is next.
  const fromRow = $('button[aria-label="Learn FAQ entries from Platform / General"]');
  assert.ok(fromRow.closest(".standin-place-row"), "the button is in the place's row");
  assert.equal(fromRow.textContent, "Learn FAQ entries");
  await fire(fromRow, "click");
  assert.equal($("#standin-learn-place").value, general);
  assert.equal(document.activeElement, document.querySelector('input[name="standin-learn-days"]:checked'));
  assert.equal(checkedIn("standin-learn-days"), "30");

  // No place: refused next to the picker, in the server's words.
  await pickFrom("#standin-learn-place", "");
  let sent = requests.length;
  await submit("#standin-learn-form", "#standin-learn-submit", "Starting…");
  assert.deepEqual(bodies[sent], { place: null, days: 30, experts: [] });
  shownAt("standin-learn-place", await refusal("POST", learnPath, bodies[sent], "place"));

  // A person who isn't one: refused next to the people, keeping what was typed.
  await pickFrom("#standin-learn-place", general);
  await pick("standin-learn-days", "7");
  await type("#standin-learn-experts", "megan, megan@contoso.com");
  sent = requests.length;
  await submit("#standin-learn-form", "#standin-learn-submit", "Starting…");
  assert.deepEqual(bodies[sent], {
    place: { team: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", channel: "19:platgeneral@thread.tacv2" },
    days: 7, experts: ["megan", "megan@contoso.com"],
  });
  const person = await refusal("POST", learnPath, bodies[sent], "experts");
  assert.ok(person.includes('"megan" isn\'t an email address'), person);
  shownAt("standin-learn-experts", person);
  assert.equal($("#standin-learn-experts").value, "megan, megan@contoso.com");

  // A place people outside the organization can read (a guest is among the channel's members):
  // refused next to the picker, saying why, and nothing starts.
  await type("#standin-learn-experts", "megan@contoso.com");
  sent = requests.length;
  await submit("#standin-learn-form", "#standin-learn-submit", "Starting…");
  const outside = await refusal("POST", learnPath, bodies[sent], "place");
  assert.ok(outside.includes("Learn from this place doesn't read"), outside);
  assert.ok(outside.includes("people outside your organization can read"), outside);
  shownAt("standin-learn-place", outside);
  assert.deepEqual((await learned()).run, before.run, "nothing starts");
  assert.equal(said($("#standin-learn-status")), `Out of budget ${cap(before.run.shown)}.`);
  audit(dialog);

  // Edit: the question and the answer as fields; one the server refuses shows next to it,
  // keeping what was typed; saved, the draft says you edited it.
  await fire($("#standin-learn-draft-1-edit"), "click");
  assert.equal(document.activeElement, $("#standin-learn-draft-1-question"));
  assert.equal($("#standin-learn-draft-1-question").value, first.question);
  assert.equal($("#standin-learn-draft-1-answer").value, first.answer);
  audit(dialog);
  await type("#standin-learn-draft-1-question", "  ");
  await fire($("#standin-learn-draft-1-save"), "click");
  const empty = await refusal("PUT", `${learnPath}/drafts/1`, { question: "  ", answer: first.answer }, "question");
  shownAt("standin-learn-draft-1-question", empty);
  const question = "When does the next payments release ship?";
  await type("#standin-learn-draft-1-question", question);
  sent = requests.length;
  await fire($("#standin-learn-draft-1-save"), "click");
  assert.deepEqual(requests[sent], { method: "PUT", path: `${learnPath}/drafts/1` });
  assert.deepEqual(bodies[sent], { question, answer: first.answer });
  assert.equal(lastToast(), "Draft saved");
  assert.equal(said(draftOf("1").querySelector(".standin-entry-head")), question);
  assert.ok(said(draftOf("1")).includes("You edited it."));
  assert.equal(document.activeElement, $("#standin-learn-draft-1-edit"));
  // Cancel drops what was typed.
  await fire($("#standin-learn-draft-3-edit"), "click");
  await type("#standin-learn-draft-3-question", "Something else");
  await fire($("#standin-learn-draft-3-cancel"), "click");
  assert.equal(said(draftOf("3").querySelector(".standin-entry-head")), before.drafts[2].question);
  assert.equal(document.activeElement, $("#standin-learn-draft-3-edit"));

  // Approve: the entry joins the topic picked, and focus goes to the next draft.
  await pickFrom("#standin-learn-topic", "payments-release");
  sent = requests.length;
  const approve = $("#standin-learn-draft-1-approve");
  const approving = fire(approve, "click");
  assert.equal(approve.textContent, "Approving…");
  assert.ok(held(approve), "Approve is held while it sends");
  await approving;
  assert.deepEqual(requests[sent], { method: "POST", path: `${learnPath}/drafts/1/approve` });
  assert.deepEqual(bodies[sent], { topic: "payments-release" });
  assert.equal(lastToast(), "Approved: the entry joins payments-release");
  assert.deepEqual(drafts(), ["2", "3"]);
  assert.equal(document.activeElement, $("#standin-learn-draft-2-approve"));

  // Reject asks first; Cancel keeps the draft, Reject draft deletes it.
  await confirming($("#standin-learn-draft-2-reject"), false, "Reject this draft?");
  assert.deepEqual(drafts(), ["2", "3"]);
  sent = requests.length;
  await confirming($("#standin-learn-draft-2-reject"), true, "Reject this draft?");
  assert.deepEqual(requests[sent], { method: "DELETE", path: `${learnPath}/drafts/2` });
  assert.equal(lastToast(), "Draft rejected");
  assert.deepEqual(drafts(), ["3"]);
  assert.deepEqual((await learned()).drafts.map((d) => d.id), [3]);
  assert.equal(document.activeElement, $("#standin-learn-draft-3-approve"));
  audit(dialog);

  // The topic lists the place's FAQ among its sources: learned, never read again.
  await fire($("#standin-tab-topics"), "click");
  await fire($('button[aria-label="Change payments-release"]'), "click");
  const source = $("#standin-source-list li.standin-source");
  assert.equal(words(source.querySelector(".standin-source-head")), 'FAQ learned from a place the group chat "Design review"');
  const facts = words(source.querySelector("dl"));
  assert.ok(facts.includes("Refresh Never: it grows as you approve the entries Learn from this place drafts there"), facts);
  assert.ok(facts.includes("Labels General"), facts);
  assert.deepEqual(source.querySelectorAll("button").map((b) => b.textContent), ["Remove"]);
  audit(dialog);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
}

// tests/ui.rs lists Design review as for the learning cases, and seeds a run reading it,
// going, which tests/ui.rs ends as stopped by you once you ask it to stop.
async function learningStopCases() {
  const { audit } = auditing();
  const learnPath = "/api/standin/learn";
  const cap = (text) => `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  const status = $("#standin-learn-status");
  await S.standinState.learnLoading;
  await fire($("#standin-tab-listening"), "click");
  const going = (await raw("GET", learnPath)).body.run;
  assert.equal(going.going, true);

  // Its progress, with Stop; Start is off while it goes.
  assert.equal(said(status), `Reading ${cap(going.shown)}.`);
  assert.equal(said($("#standin-learn-when")),
    `Started ${stamp(going.started_ms)}; last update ${stamp(going.updated_ms)}. Answers that count: yours and megan@contoso.com's.`);
  assert.ok(!$("#standin-learn-stop").hidden);
  assert.ok($("#standin-learn-submit").disabled, "Start is off while a run goes");
  assert.equal(textOf("#standin-learn-drafts"), "None yet: each draft shows here as it is made.");
  audit(dialog);

  // Stop: it stops before its next read or draft, and says so until it has.
  const stop = $("#standin-learn-stop");
  const sent = requests.length;
  const stopping = fire(stop, "click");
  assert.equal(stop.textContent, "Stopping…");
  assert.ok(held(stop), "Stop is held while it sends");
  await stopping;
  assert.deepEqual(requests[sent], { method: "POST", path: `${learnPath}/stop` });
  assert.equal(lastToast(), "Stopping: it stops before its next read or draft");
  assert.ok($("#standin-learn-stop").hidden);
  assert.equal(document.activeElement, $("#standin-learn-run"));
  assert.ok(said(status).startsWith("Stopping "), said(status));
  assert.ok(said(status).endsWith("You stopped it: it stops before its next read or draft."), said(status));

  // The section reads it again while it goes, until it ended: stopped by you.
  for (let i = 0; i < 80 && !said(status).startsWith("Stopped by you"); i++) {
    await new Promise((resolve) => setTimeout(resolve, 250));
    await S.standinState.learnLoading;
  }
  const ended = (await raw("GET", learnPath)).body.run;
  assert.equal(ended.stopped_by, "owner");
  assert.equal(said(status), `Stopped by you ${cap(ended.shown)}.`);
  assert.ok(ended.shown.endsWith(": you stopped it"), ended.shown);
  assert.ok(!$("#standin-learn-submit").disabled, "Start is on again");
  assert.equal(textOf("#standin-learn-drafts"), "No drafts wait for review.");
  audit(dialog);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.equal(S.standinState.learnTimer, null, "closing the dialog stops reading it again");
}

// ---------- a topic for a new subject (#2187) ----------
// What the knowledge field says when no knowledge base topic fits a new topic, and one being
// changed that has no sources.
const NONE_FITS_NEW = "No knowledge base topic fits? Import one from Microsoft 365 under this topic's name, or add the topic with none ticked, then press Change on it and give it files, links and Microsoft 365 searches under Its sources.";
const NONE_FITS_CHANGED = "No knowledge base topic fits? Import one from Microsoft 365 under this topic's name, or give it files, links and Microsoft 365 searches under Its sources below.";
/// The knowledge base topics the topic form offers: each one's name and whether it is ticked.
const knowledgeBoxes = () => document.querySelectorAll("#standin-topic-form input.standin-knowledge");
const knowledgeOffered = () => knowledgeBoxes().map((b) => [b.value, b.checked]).sort();
/// Ticks or clears the knowledge base topic `name` in the topic form, as the browser does.
async function tickKnowledge(name, on) {
  const box = knowledgeBoxes().find((b) => b.value === name);
  assert.ok(box, `the form offers ${name}`);
  box.checked = on;
  await fire(box, "change");
}
/// Opens the dialog on its Topics tab.
async function openTopics() {
  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-topics"), "click");
  assert.ok(dialog.open && !$("#standin-panel-topics").hidden);
}

/// Add a topic adds a topic with no knowledge ticked and no sources without leaving the dialog;
/// its card says it only takes messages until it has knowledge or sources; Change on it gives
/// it a file under Its sources, and its card then no longer says so.
async function aTopicIsAddedWithNoKnowledgeThenGivenSources() {
  await openTopics();
  assert.equal(textOf("#standin-topic-knowledge-hint"),
    "Topics of your knowledge base. You can add the topic with none ticked: until it has knowledge or sources, it only takes messages.");
  assert.equal(textOf("#standin-sources-new"),
    "Add the topic first, even with no knowledge ticked, then press Change on it to add files, links and Microsoft 365 searches.");
  await type("#standin-topic-name", "launch-plan");
  await type("#standin-topic-about", "The launch plan: dates and owners");
  assert.ok(knowledgeOffered().every(([, ticked]) => !ticked), "no knowledge is ticked");
  const sent = requests.length;
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.deepEqual(requests.slice(sent), [{ method: "PUT", path: "/api/standin/topics/launch-plan" }], "Add topic only saves the topic");
  assert.deepEqual(bodies[sent].knowledge, []);
  assert.equal(lastToast(), "Topic launch-plan added");
  assert.equal($("#standin-topic-error").textContent, "");
  assert.ok(dialog.open && !$("#standin-panel-topics").hidden, "it stays on the Topics tab");
  let topic = (await saved()).topics.find((t) => t.name === "launch-plan");
  assert.deepEqual([topic.knowledge, topic.sources, topic.mode], [[], [], "answer"]);
  assert.equal(topic.only_takes_messages, "it has no knowledge or sources yet: until it has some, it only takes messages");
  const card = () => $('button[aria-label="Change launch-plan"]').closest("li");
  assert.equal(words(card()),
    "launch-plan Answers The launch plan: dates and owners Knowledge None Skills None Tools None It has no knowledge or sources yet: until it has some, it only takes messages. Change Remove");

  // Change on it: Its sources lists none yet and adds them; the knowledge field offers the
  // ways to give it knowledge, Its sources below among them.
  await fire($('button[aria-label="Change launch-plan"]'), "click");
  assert.equal(textOf("#standin-topic-h"), "Change launch-plan");
  assert.ok($("#standin-sources-new").hidden && !$("#standin-sources-body").hidden);
  assert.equal(textOf("#standin-source-list"), "No sources yet: add a file, a link or a Microsoft 365 search below.");
  assert.ok(!$("#standin-knowledge-none").hidden);
  assert.equal(textOf("#standin-knowledge-none-text"), NONE_FITS_CHANGED);
  const picked = new PickedFile("plan.md", "Launch is on 3 June, owned by Megan.");
  $("#standin-source-file").files = [picked];
  await fire($("#standin-source-file"), "change");
  assert.equal(lastToast(), "Source plan.md added to launch-plan");
  topic = (await saved()).topics.find((t) => t.name === "launch-plan");
  assert.equal(topic.sources.length, 1);
  assert.equal(topic.only_takes_messages, null);
  assert.ok(!words(card()).includes("only takes messages"), words(card()));
  assert.ok(words(card()).includes("Sources plan.md"), words(card()));
  assert.ok($("#standin-knowledge-none").hidden, "it answers from its sources now");

  // Saving it again keeps its source, and its card says nothing of taking messages.
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic launch-plan saved");
  topic = (await saved()).topics.find((t) => t.name === "launch-plan");
  assert.deepEqual([topic.sources.length, topic.only_takes_messages], [1, null]);
  assert.ok(!words(card()).includes("only takes messages"), words(card()));
}

/// When no knowledge base topic fits the topic (none ticked, or none in the knowledge base),
/// the knowledge field offers Import from Microsoft 365 with the topic's name filled in, and
/// the way to give it sources; a topic it imported is then offered, ticked.
async function theKnowledgeFieldOffersAnImportNamedForTheTopicWhenNoneFits() {
  await openTopics();
  const offer = $("#standin-knowledge-none");
  const button = $("#standin-knowledge-import");
  assert.deepEqual(knowledgeOffered(), [["onboarding", false], ["payments-release", false]]);
  assert.ok(!offer.hidden && $("#standin-topic-knowledge").contains(offer), "the knowledge field offers it");
  assert.equal(textOf("#standin-knowledge-none-text"), NONE_FITS_NEW);
  assert.equal(button.textContent, "Import from Microsoft 365…");
  assert.equal(button.getAttribute("type"), "button", "it doesn't add the topic");
  await tickKnowledge("onboarding", true);
  assert.ok(offer.hidden, "a topic ticked fits");
  await tickKnowledge("onboarding", false);
  assert.ok(!offer.hidden);

  // It opens the import over the dialog, the topic's name and what it covers filled in.
  await type("#standin-topic-name", "payments-release");
  await type("#standin-topic-about", "When the payments release ships");
  const sent = requests.length;
  await fire(button, "click");
  const imports = $("#kb-import-dialog");
  assert.ok(imports.open && dialog.open);
  assert.equal($("#kb-import-topic").value, "payments-release");
  assert.equal($("#kb-import-query").value, "When the payments release ships");
  assert.equal(document.activeElement, $("#kb-import-topic"));
  assert.equal(requests.length, sent, "it saves nothing");
  imports.close();
  assert.equal(document.activeElement, button, "closed without importing, focus goes back");
  assert.equal(requests.length, sent);
  assert.equal($("#standin-topic-name").value, "payments-release", "what was typed stays");

  // Once it imported the topic, the form offers what the knowledge base has then, the
  // imported topic ticked, and nothing is saved yet.
  await fire(button, "click");
  assert.equal((await raw("DELETE", "/api/kb/onboarding")).status, 200);
  vm.runInContext("kbImported = true", sandbox);
  imports.removeAttribute("open");
  await fire(imports, "close");
  assert.deepEqual(knowledgeOffered(), [["payments-release", true]]);
  assert.equal(document.activeElement, knowledgeBoxes()[0]);
  assert.ok(offer.hidden);
  assert.equal(textOf("#standin-topic-unsaved"), "Unsaved changes to this topic");
  assert.deepEqual((await saved()).topics, []);

  // With no topic in the knowledge base, it says so, and offers the same.
  assert.equal((await raw("DELETE", "/api/kb/payments-release")).status, 200);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  await discardChanges();
  assert.ok(!dialog.open);
  await openTopics();
  assert.deepEqual(knowledgeOffered(), []);
  assert.equal(textOf("#standin-topic-knowledge-list"), "Your knowledge base has no topics yet.");
  assert.ok(!offer.hidden);
  assert.equal(textOf("#standin-knowledge-none-text"), NONE_FITS_NEW);
  await type("#standin-topic-name", "onboarding");
  // After an import, it opens empty again (the fake page's form has no reset of its own).
  $("#kb-import-form").reset = () => {
    for (const id of ["#kb-import-topic", "#kb-import-query"]) $(id).value = "";
  };
  await fire(button, "click");
  assert.equal($("#kb-import-topic").value, "onboarding");
  assert.equal($("#kb-import-query").value, "", "nothing to look for yet: it covers nothing typed");
  imports.close();
}

/// A refusal of the knowledge picked shows next to the knowledge field in the web API's words,
/// which name no command line option or command, keeping what was picked.
async function aKnowledgeRefusalShowsTheWebApisWords() {
  await openTopics();
  await type("#standin-topic-name", "onboarding-guide");
  await type("#standin-topic-about", "How new people join the team");
  await tickKnowledge("onboarding", true);
  // Deleted from the knowledge base after the form offered it.
  assert.equal((await raw("DELETE", "/api/kb/onboarding")).status, 200);
  const body = { about: "How new people join the team", knowledge: ["onboarding"], skills: [], mcp: {}, mode: "answer" };
  const why = await refusal("PUT", "/api/standin/topics/onboarding-guide", body, "knowledge");
  assert.equal(why, "the knowledge base has no topic 'onboarding': pick one it has, or leave it out and give the topic sources");
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  shownAt("standin-topic-knowledge", why);
  const shown = textOf("#standin-topic-knowledge");
  for (const cli of ["--", "proofkin "]) assert.ok(!shown.includes(cli), `the knowledge field names no command: ${shown}`);
  assert.deepEqual(knowledgeOffered(), [["onboarding", true], ["payments-release", false]], "what was picked stays");
  assert.equal($("#standin-topic-name").value, "onboarding-guide");
  assert.deepEqual((await saved()).topics, [], "it saves nothing");
}

/// A topic with knowledge, added before (tests/ui.rs adds payments-release from the
/// payments-release knowledge base topic), keeps its card and its Change as they were: no word
/// of taking messages, its knowledge ticked, nothing offered in its place, and saved unchanged.
async function aTopicWithKnowledgeKeepsItsCardAndChange() {
  await openTopics();
  const before = (await saved()).topics;
  assert.equal(before[0].only_takes_messages, null);
  const card = () => $('button[aria-label="Change payments-release"]').closest("li");
  const shown = "payments-release Answers The payments release Knowledge payments-release Skills None Tools None Change Remove";
  assert.equal(words(card()), shown);
  await fire($('button[aria-label="Change payments-release"]'), "click");
  assert.equal(textOf("#standin-topic-h"), "Change payments-release");
  assert.deepEqual(knowledgeOffered(), [["onboarding", false], ["payments-release", true]]);
  assert.ok($("#standin-knowledge-none").hidden, "its knowledge fits");
  assert.ok($("#standin-sources-new").hidden && !$("#standin-sources-body").hidden);
  assert.equal(textOf("#standin-topic-unsaved"), "");
  const sent = requests.length;
  await submit("#standin-topic-form", "#standin-topic-submit", "Saving…");
  assert.equal(lastToast(), "Topic payments-release saved");
  assert.deepEqual(bodies[sent].knowledge, ["payments-release"]);
  assert.deepEqual((await saved()).topics, before, "saved as it was");
  assert.equal(words(card()), shown);
}

// ---------- a question as it was asked, in the queue, the log and the reactions (#2742) ----------
async function questionsCases() {
  const Q = vm.runInContext("({ renderStandinReactions, standinQuestionBlocks })", sandbox);
  const { audit } = auditing();
  // Each element's tag and class with its children, or a text node's text: what a block shows.
  const shape = (n) => (n.childNodes
    ? [n.localName, n.getAttribute("class") ?? "", ...n.childNodes.map(shape)]
    : n.textContent);
  // A message's card in the reading pane, as it waits for you or as the log has it, or its
  // suggested reaction.
  const cardOf = { queue: waitingIn, log: loggedIn, reactions: (id) => $(`#standin-reactions li[data-id="${id}"]`) };
  const quoteIn = (where, id) => cardOf[where](id).querySelector(".standin-question-text");
  const moreIn = (where, id) => cardOf[where](id).querySelector(".standin-question-more");
  const injection = '<img src=x onerror="alert(1)"> <script>alert(2)</script> **bold** [link](https://evil.example) javascript:alert(3) &lt;b&gt;';
  const token = `https://example.com/${"a".repeat(300)}`;
  // A question from Teams as saved, with its paragraphs, lists, tables, runs of blank lines
  // (one with an invisible character), an HTML injection and numbers in prose.
  const asked = [
    "Hi Alice,", "", "", "", "Two things for the release:", "1. the date", "2) the owner", "",
    "- the runbook", "* the rollback plan", "• the sign-off", "",
    "Region\tOwner\tDate", "EU\tMegan\t1 March", "US\tAdele\t2 March", "",
    "| Step | Who |", "| --- | :-: |", "| Build | Bob |", "",
    "See items 1. and 2. above before step 3. happens, and 4) too.", "", injection, "",
    "Kind regards,   ", "Megan", " \u200b ", "", "",
  ].join("\r\n");
  const entry = (id, question, extra = {}) => ({
    id, at_ms: 1_700_000_000_000, asker: { id: "megan@contoso.com", name: "Megan Bowen" }, chat_name: "Release chat",
    where: "19:release@thread.v2", decision: "take-message", rule: "no-topic", reason: "No topic covers it", waits: true,
    question, ...extra,
  });
  const multiline = entry("q1q1q1q1", asked.replace(/\r\n/g, " "), {
    question_shown: asked, reaction: { emoji: "eyes", why: "the message asks you to look", reacted: { state: "suggested" } },
  });
  // An entry logged before question_shown, its saved line breaks only in its question.
  const legacy = entry("q2q2q2q2", "Before the cut-off:\n\n\n\n1. tests\n2. docs\n\n\nThanks");
  const long = entry("q3q3q3q3", Array.from({ length: 12 }, (_, i) => `Line ${i + 1} of a long question.`).concat(token).join("\n"));
  const prose = entry("q4q4q4q4", `Please check items 1. and 2. of the list, then 3) the budget; ${"words in a long paragraph ".repeat(30)}`);
  const short = entry("q5q5q5q5", "When is the release?\nThanks");
  const all = [multiline, legacy, long, prose, short];
  S.standinState.queue = all;
  S.standinState.reactions = [multiline];
  S.standinState.log = { log: all, queue_days: 7 };
  S.standinState.logShown = 20;
  S.renderStandinQueue();
  Q.renderStandinReactions();
  S.renderStandinLog();

  // A row shows the start of the question on one line, as text.
  const preview = said(rowOf("q1q1q1q1").querySelector(".standin-row-preview"));
  assert.ok(preview.startsWith("Hi Alice, Two things for the release: 1. the date 2) the owner"), preview);
  assert.ok(preview.length <= 200 && preview.endsWith("…"), preview);
  assert.equal(rowOf("q1q1q1q1").querySelectorAll("a, img, script, b").length, 0);
  assert.equal(said(rowOf("q5q5q5q5").querySelector(".standin-row-preview")), "When is the release? Thanks");

  // The question is a block of its own under "Question:", right after who asked, when and
  // where, and shows once in the reading pane.
  await openMessage("q1q1q1q1");
  const item = waitingIn("q1q1q1q1");
  const question = item.querySelector(".standin-question");
  assert.deepEqual(question.children.map((n) => [n.localName, said(n)]).slice(0, 1), [["p", "Question:"]]);
  assert.ok(question.previousElementSibling.matches("header.standin-message-head"));
  assert.equal(question.previousElementSibling.children[1].textContent, `Asked ${stamp(multiline.at_ms)} in Release chat`);
  assert.ok(question.children[1].matches("blockquote.standin-quote.standin-question-text"));
  assert.equal($("#standin-reader").querySelectorAll(".standin-question").length, 1, "the question shows once");

  // Paragraphs keep their saved line breaks, lists their items and markers, tables their rows
  // and cells; surplus blank lines are gone, and a number in prose starts nothing.
  const quote = quoteIn("queue", "q1q1q1q1");
  const td = (...cells) => ["tr", "", ...cells.map((c) => ["td", "", c])];
  const li = (marker, text) => ["li", "", ["span", "standin-question-marker", marker], ["span", "standin-question-item", text]];
  assert.deepEqual(quote.childNodes.map(shape), [
    ["p", "", "Hi Alice,"],
    ["p", "", "Two things for the release:"],
    ["ol", "standin-question-list", li("1.", "the date"), li("2)", "the owner")],
    ["ul", "standin-question-list", li("-", "the runbook"), li("*", "the rollback plan"), li("•", "the sign-off")],
    ["div", "standin-question-table", ["table", "", ["tbody", "", td("Region", "Owner", "Date"), td("EU", "Megan", "1 March"), td("US", "Adele", "2 March")]]],
    ["div", "standin-question-table", ["table", "",
      ["thead", "", ["tr", "", ["th", "", "Step"], ["th", "", "Who"]]], ["tbody", "", td("Build", "Bob")]]],
    ["p", "", "See items 1. and 2. above before step 3. happens, and 4) too."],
    ["p", "", injection],
    ["p", "", "Kind regards,\nMegan"],
  ]);
  assert.deepEqual(quote.querySelectorAll("ul, ol").map((n) => n.getAttribute("role")), ["list", "list"]);
  assert.deepEqual(quote.querySelectorAll(".standin-question-marker").map((n) => n.getAttribute("aria-hidden")),
    [null, null, "true", "true", "true"], "a number is read out, a bullet isn't");
  assert.deepEqual(quote.querySelectorAll("th").map((n) => n.getAttribute("scope")), ["col", "col"]);
  // HTML, Markdown and link-like text stay text: no element or link comes from the message.
  const tags = new Set(quote.querySelectorAll("*").map((n) => n.localName));
  assert.deepEqual([...tags].filter((t) => !["p", "ol", "ul", "li", "span", "div", "table", "thead", "tbody", "tr", "th", "td"].includes(t)), []);
  assert.equal(item.querySelectorAll("a, img, script, b").length, 0);
  // A long question shows clamped; a short one shows whole, with no button.
  assert.ok(quote.className.split(" ").includes("clamped"));
  assert.equal(moreIn("queue", "q1q1q1q1").getAttribute("aria-controls"), quote.id);

  // The log and the reactions show it the same way, under the same label.
  for (const where of ["log", "reactions"]) {
    assert.deepEqual(shape(quoteIn(where, "q1q1q1q1")), shape(quote), where);
    assert.equal(said(cardOf[where]("q1q1q1q1").querySelector(".standin-question").firstElementChild), "Question:", where);
  }
  const log = words(loggedIn("q1q1q1q1"));
  assert.ok(log.includes(`in Release chat Question: Hi Alice, Two things for the release: 1. the date`), log);
  assert.ok(log.includes("Kind regards, Megan Show the whole question Stand-in (AI) response No reply The asker saw nothing"), log);

  await openMessage("q5q5q5q5");
  assert.equal(moreIn("queue", "q5q5q5q5"), null);
  assert.ok(!quoteIn("queue", "q5q5q5q5").className.includes("clamped"));
  assert.deepEqual(quoteIn("queue", "q5q5q5q5").childNodes.map(shape), [["p", "", short.question]]);

  // An entry logged before question_shown, with its line breaks saved, reads the same way.
  await openMessage("q2q2q2q2");
  assert.deepEqual(quoteIn("log", "q2q2q2q2").childNodes.map(shape), [
    ["p", "", "Before the cut-off:"], ["ol", "standin-question-list", li("1.", "tests"), li("2.", "docs")], ["p", "", "Thanks"],
  ]);
  // No break is guessed: numbers in a long paragraph keep it one paragraph.
  await openMessage("q4q4q4q4");
  const one = quoteIn("queue", "q4q4q4q4");
  assert.deepEqual(one.childNodes.map(shape), [["p", "", prose.question.trimEnd()]]);
  assert.equal(JSON.stringify(Q.standinQuestionBlocks("Ship 1. first\nthen 2. after")), JSON.stringify([{ kind: "p", lines: ["Ship 1. first", "then 2. after"] }]));
  // A table's empty cell keeps its column, as the watcher saves a Teams table's rows.
  assert.equal(JSON.stringify(Q.standinQuestionBlocks("Region\tOwner\tDate\nEU west\t\t1 March")[0].rows),
    JSON.stringify([["Region", "Owner", "Date"], ["EU west", "", "1 March"]]));

  // A long question shows clamped, with a button, reached by keyboard, that shows it whole and
  // folds it again; its long token stays whole and wraps.
  await openMessage("q3q3q3q3");
  const cut = quoteIn("log", "q3q3q3q3");
  const more = moreIn("log", "q3q3q3q3");
  assert.ok(cut.className.split(" ").includes("clamped"));
  assert.equal(cut.querySelector("p").textContent.split("\n").at(-1), token, "the token is never cut or broken by the page");
  assert.equal(more.getAttribute("type"), "button");
  assert.equal(more.textContent, "Show the whole question");
  assert.equal(more.getAttribute("aria-expanded"), "false");
  assert.equal(document.getElementById(more.getAttribute("aria-controls")), cut);
  assert.ok(stops($("#standin-reader")).includes(more), "the keyboard reaches it");
  await fire(more, "click");
  assert.ok(!cut.className.includes("clamped"));
  assert.equal(more.textContent, "Show less");
  assert.equal(more.getAttribute("aria-expanded"), "true");
  // A redraw keeps it whole, and gives the button back its focus.
  more.focus();
  S.renderStandinLog();
  const again = moreIn("log", "q3q3q3q3");
  assert.notEqual(again, more, "the log was drawn again");
  assert.equal(document.activeElement, again);
  assert.equal(again.getAttribute("aria-expanded"), "true");
  assert.ok(!quoteIn("log", "q3q3q3q3").className.includes("clamped"));
  await fire(again, "click");
  assert.ok(quoteIn("log", "q3q3q3q3").className.includes("clamped"));
  assert.equal(again.textContent, "Show the whole question");
  // Long text wraps rather than widen the card.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.standin-quote \{[^}]*white-space: pre-wrap;[^}]*overflow-wrap: anywhere;/);
  assert.match(css, /\.standin-question-item \{[^}]*overflow-wrap: anywhere;/);
  assert.match(css, /\.standin-row-preview \{[^}]*overflow-wrap: anywhere;/);

  for (const sel of ["#standin-messages", "#standin-reader", "#standin-reactions"]) audit($(sel));
}

// ---------- a question's and a held draft's Teams formatting, drawn inert (#2825) ----------
// On the page's own scripts with the entries given, so no agent is needed. The HTML holds what
// the server's sanitizer takes out too, so the page is shown to draw it inert by itself.
async function formattedCases() {
  const { audit } = auditing();
  const shape = (n) => (n.childNodes
    ? [n.localName, n.getAttribute("class") ?? "", ...n.childNodes.map(shape)]
    : n.textContent);
  const question = "Hi Alice, can you check these: the release.yml run, the https://good.example/plan";
  const questionHtml = "<p>Hi <b>Alice</b>, can you check <i>these</i>\u200b:</p>"
    + "<ul><li>the <code>release.yml</code> run</li>"
    + "<li>the <a href=\"https://wiki.contoso.com/plan\" onclick=\"steal()\">https://good.example/plan</a></li></ul>"
    + "<p>&lt;img src=x onerror=&quot;alert(1)&quot;&gt; stays text</p>"
    + "<img src=\"https://tracker.example/t.png\" onerror=\"alert(2)\"><a href=\"javascript:alert(3)\">click</a>"
    + "<p style=\"color: red\" onclick=\"x()\">styled</p><!-- <b>a comment</b> -->";
  const draftHtml = "<p>It ships <b>Friday</b>:</p>"
    + "<ol><li>after <a href=\"https://wiki.contoso.com/review\">the review</a></li></ol>";
  const entry = (id, extra = {}) => ({
    id, at_ms: 1_700_000_000_000, asker: { id: "megan@contoso.com", name: "Megan Bowen" }, chat_name: "Release chat",
    where: "19:release@thread.v2", decision: "take-message", rule: "no-topic", reason: "No topic covers it", waits: true,
    question, question_html: null, ...extra,
  });
  const draft = (extra = {}) => ({ topic: "payments-release", answer: "It ships Friday: after the review.", sources: [], ...extra });
  const formatted = entry("h1h1h1h1", { question_html: questionHtml, draft: draft({ html: draftHtml }) });
  const plain = entry("h2h2h2h2", { question: "Is it <b>ready</b>? [link](https://evil.example)", draft: draft() });
  S.standinState.queue = [formatted, plain];
  S.standinState.reactions = [];
  S.standinState.log = { log: [formatted, plain], queue_days: 7 };
  S.standinState.logShown = 20;
  const sent = requests.length;
  S.renderStandinQueue();
  S.renderStandinLog();

  // The question shows its formatting: bold, italics, a list, code and a link that shows the
  // host it goes to after its text, opening in a new tab with no referrer; a hidden character
  // shows as a marker, with the count of them first.
  await openMessage("h1h1h1h1");
  const card = waitingIn("h1h1h1h1");
  const quote = card.querySelector(".standin-question-text");
  assert.ok(quote.matches("blockquote.standin-quote.standin-formatted.md"), quote.getAttribute("class"));
  const note = "1 hidden character (invisible or text direction controls) in this text, shown as ⟨U+…⟩ markers.";
  assert.deepEqual(quote.childNodes.map(shape), [
    ["p", "md-hidden-count", note],
    ["p", "", "Hi ", ["strong", "", "Alice"], ", can you check ", ["em", "", "these"], ["span", "md-hidden", "⟨U+200B⟩"], ":"],
    ["ul", "", ["li", "", "the ", ["code", "", "release.yml"], " run"],
      ["li", "", "the ", ["a", "md-link", "https://good.example/plan", ["span", "md-host", " (wiki.contoso.com)"]]]],
    ["p", "", "<img src=x onerror=\"alert(1)\"> stays text"],
    "click",
    ["p", "", "styled"],
  ]);
  const link = quote.querySelector("a");
  assert.deepEqual(["href", "target", "rel", "aria-label"].map((a) => link.getAttribute(a)),
    ["https://wiki.contoso.com/plan", "_blank", "noopener noreferrer", "https://good.example/plan (wiki.contoso.com) (opens a new tab)"]);
  assert.equal(quote.querySelector(".md-hidden-count").getAttribute("role"), "note");

  // Nothing in it runs, loads or styles: no image, script or other element than the formatting,
  // no attribute but a link's own, and a link to anything but a web address is its text only.
  const allowed = ["p", "strong", "em", "ul", "li", "code", "a", "span"];
  assert.deepEqual(quote.querySelectorAll("*").map((n) => n.localName).filter((t) => !allowed.includes(t)), []);
  for (const n of quote.querySelectorAll("*")) {
    const attrs = n.getAttributeNames().filter((a) => !["class", "role", "title", "href", "target", "rel", "aria-label"].includes(a));
    assert.deepEqual(attrs, [], `${n.localName} keeps only its own attributes`);
  }
  assert.deepEqual(quote.querySelectorAll("a").map((a) => a.getAttribute("href")), ["https://wiki.contoso.com/plan"]);

  // The held draft shows its formatting the same way, under the stand-in's response.
  const held = card.querySelector(".standin-draft .standin-reply");
  assert.ok(held.matches("div.standin-reply.standin-written.standin-formatted.md"), held.getAttribute("class"));
  assert.deepEqual(held.childNodes.map(shape), [
    ["p", "", "It ships ", ["strong", "", "Friday"], ":"],
    ["ol", "", ["li", "", "after ", ["a", "md-link", "the review", ["span", "md-host", " (wiki.contoso.com)"]]]],
  ]);
  assert.equal(held.querySelector("a").getAttribute("aria-label"), "the review (wiki.contoso.com) (opens a new tab)");

  // A question in plain text and a draft without HTML stay text, as before.
  await openMessage("h2h2h2h2");
  const plainCard = waitingIn("h2h2h2h2");
  const plainQuote = plainCard.querySelector(".standin-question-text");
  assert.ok(!plainQuote.matches(".standin-formatted"));
  assert.deepEqual(plainQuote.childNodes.map(shape), [["p", "", plain.question]]);
  assert.deepEqual(shape(plainCard.querySelector(".standin-draft .standin-reply")), ["p", "standin-reply", plain.draft.answer]);
  assert.equal(plainCard.querySelectorAll("a, b, strong").length, 0);

  assert.equal(requests.length, sent, "showing them sends and loads nothing");
  await openMessage("h1h1h1h1");
  audit($("#standin-reader"));
}

// ---------- Messages: the queue and the log in one workspace (#2749) ----------
// On the page's own scripts with the entries given, so no agent is needed: m2 waits for you and
// the log has it; m4 waits and the log no longer keeps it; m1 and m3 are only in the log.
async function messagesCases() {
  const { audit } = auditing();
  const workspace = $("#standin-workspace");
  const key = async (value) => assert.ok((await fire(document.activeElement, "keydown", { key: value })).defaultPrevented, `${value} should be handled`);
  const pressedView = () => ["waiting", "all"].filter((v) => $(`#standin-view-${v}`).getAttribute("aria-pressed") === "true");
  const at0 = 1_700_000_000_000;
  const msg = (id, minutes, extra) => ({
    id, at_ms: at0 - minutes * 60_000, asker: { id: "megan@contoso.com", name: "Megan Bowen" }, chat_name: "Design review",
    where: "19:design@thread.v2", decision: "take-message", rule: "no-topic", reason: "No topic covers it",
    question: "Can you review my design doc by Friday?", ...extra,
  });
  const m1 = msg("m1m1m1m1", 1, {
    asker: { id: "adele@contoso.com", name: "Adele Vance" }, chat_name: "Payments crew", where: "19:pay@thread.v2",
    decision: "answer", rule: "topic", topic: "payments-release", question: "When does the payments release ship?", reply: "On Friday.",
  });
  const m2 = msg("m2m2m2m2", 2, { waits: true });
  const m3 = msg("m3m3m3m3", 3, { asker: { id: "bob", name: "bob" }, chat_name: "bob", where: "bob", decision: "skip", question: "Who owns the billing service?" });
  const m4 = msg("m4m4m4m4", 90 * 24 * 60, { asker: { id: "sam@contoso.com", name: "Sam Lee" }, chat_name: "Weekly sync", question: "Is the weekly sync moved?" });
  S.standinState.queue = [m2, m4];
  S.standinState.log = { log: [m1, m2, m3], queue_days: 7 };
  S.renderStandinQueue();

  // Waiting for you shows first when something waits; each view says how many it lists, and
  // All messages lists each message once, newest first, the one the log no longer keeps too.
  assert.deepEqual(pressedView(), ["waiting"]);
  assert.equal(textOf("#standin-view-waiting"), "Waiting for you (2)");
  assert.equal(textOf("#standin-view-all"), "All messages (4)");
  assert.deepEqual(rows(), ["m2m2m2m2", "m4m4m4m4"]);
  assert.equal(textOf("#standin-messages-status"), "2 messages wait for you.");
  assert.equal(textOf("#standin-reader-body"), "Pick a message in the list to read it here.");
  await view("all");
  assert.deepEqual(pressedView(), ["all"]);
  assert.deepEqual(rows(), ["m1m1m1m1", "m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(textOf("#standin-messages-status"), "4 messages.");
  // A row: who asked by name, what waits or what it decided, where and when, the question.
  assert.equal(words(rowOf("m1m1m1m1")), `Adele Vance Answered Payments crew · ${stamp(m1.at_ms)} ${m1.question}`);
  assert.equal(said(rowOf("m2m2m2m2").querySelector(".badge")), "Waits for you");
  assert.equal(said(rowOf("m3m3m3m3").querySelector(".badge")), "Skipped");
  assert.equal(rowOf("m1m1m1m1").getAttribute("aria-controls"), "standin-reader");

  // The search finds who asked, where, and words of the question, all its words, with the
  // decision filter; the status says how many match, and Clear gives the whole list back.
  for (const [words, want] of [["adele", ["m1m1m1m1"]], ["DESIGN review", ["m2m2m2m2"]], ["billing", ["m3m3m3m3"]],
    ["sam@contoso.com", ["m4m4m4m4"]], ["megan friday", ["m2m2m2m2"]], ["megan payments", []]]) {
    await type("#standin-messages-search", words);
    assert.deepEqual(rows(), want, words);
  }
  await type("#standin-messages-search", "friday");
  assert.equal(textOf("#standin-messages-status"), "1 of 4 messages matches.");
  assert.ok(!$("#standin-messages-reset").hidden);
  await pickFrom("#standin-log-kind", "skip");
  assert.equal(textOf("#standin-messages"), "No message matches “friday” with the decision picked.");
  assert.equal(textOf("#standin-messages-status"), "None of 4 messages matches.");
  await fire($("#standin-messages-reset"), "click");
  assert.deepEqual([$("#standin-messages-search").value, $("#standin-log-kind").value], ["", ""]);
  assert.deepEqual(rows(), ["m1m1m1m1", "m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.ok($("#standin-messages-reset").hidden);
  assert.equal(document.activeElement, $("#standin-messages-search"));
  // In Waiting for you, the same search and filter say what doesn't wait.
  await view("waiting");
  await type("#standin-messages-search", "billing");
  assert.equal(textOf("#standin-messages"), "No message that waits for you matches “billing”.");
  await type("#standin-messages-search", "");
  await pickFrom("#standin-log-kind", "skip");
  assert.equal(textOf("#standin-messages"), "No message that waits for you has the decision picked.");
  await pickFrom("#standin-log-kind", "");

  // Picking a row shows its message in the reading pane and marks the row; Previous and Next
  // move along the list, each held at its end, and focus leaves a button that is held.
  await view("all");
  await fire(rowOf("m1m1m1m1"), "click");
  assert.ok(workspace.hasAttribute("data-reading"));
  assert.equal(rowOf("m1m1m1m1").getAttribute("aria-current"), "true");
  assert.equal(textOf("#standin-reader-h"), "Message 1 of 4");
  assert.ok($("#standin-reader-prev").disabled && !$("#standin-reader-next").disabled);
  assert.ok(loggedIn("m1m1m1m1") && !waitingIn("m1m1m1m1"), "a message that doesn't wait shows as the log has it");
  await fire($("#standin-reader-next"), "click");
  assert.equal(textOf("#standin-reader-h"), "Message 2 of 4");
  assert.equal(rowOf("m2m2m2m2").getAttribute("aria-current"), "true");
  assert.equal(rowOf("m1m1m1m1").getAttribute("aria-current"), null);
  // One that waits shows with its buttons, and what the stand-in decided in the same card.
  assert.ok(waitingIn("m2m2m2m2").querySelector(".standin-answer"));
  assert.equal(waitingIn("m2m2m2m2"), loggedIn("m2m2m2m2"), "one card: the queue's and the log's");
  assert.equal($("#standin-reader").querySelectorAll(".standin-message").length, 1);
  await fire($("#standin-reader-next"), "click");
  $("#standin-reader-next").focus();
  await fire($("#standin-reader-next"), "click");
  assert.equal(textOf("#standin-reader-h"), "Message 4 of 4");
  assert.ok(waitingIn("m4m4m4m4") && !loggedIn("m4m4m4m4"), "a waiting question the log no longer keeps");
  assert.ok($("#standin-reader-next").disabled && !$("#standin-reader-prev").disabled);
  assert.equal(document.activeElement, $("#standin-reader"), "focus leaves Next once it is held");
  await fire($("#standin-reader-prev"), "click");
  assert.equal(textOf("#standin-reader-h"), "Message 3 of 4");

  // A refresh keeps the message picked by its ID, wherever it moved in the list.
  await fire(rowOf("m2m2m2m2"), "click");
  const m0 = msg("m0m0m0m0", 0, { decision: "skip", question: "Lunch?" });
  S.standinState.queue = [{ ...m2 }, { ...m4 }];
  S.standinState.log = { log: [m0, m1, { ...m2 }, m3], queue_days: 7 };
  S.renderStandinQueue();
  assert.deepEqual(rows(), ["m0m0m0m0", "m1m1m1m1", "m2m2m2m2", "m3m3m3m3", "m4m4m4m4"]);
  assert.equal(textOf("#standin-reader-h"), "Message 3 of 5");
  assert.equal(rowOf("m2m2m2m2").getAttribute("aria-current"), "true");
  assert.ok(waitingIn("m2m2m2m2"));
  // A search that hides it keeps it in the pane, saying so.
  await type("#standin-messages-search", "adele");
  assert.equal(textOf("#standin-reader-h"), "A message the list doesn't show");
  assert.ok($("#standin-reader-prev").disabled && $("#standin-reader-next").disabled);
  assert.ok(waitingIn("m2m2m2m2"));
  await fire($("#standin-messages-reset"), "click");

  // The list is one Tab stop, the row picked; the arrow keys, Home and End move between rows.
  assert.deepEqual(stops($("#standin-messages")), [rowOf("m2m2m2m2")]);
  rowOf("m2m2m2m2").focus();
  await key("ArrowDown");
  assert.equal(document.activeElement, rowOf("m3m3m3m3"));
  assert.deepEqual(stops($("#standin-messages")), [rowOf("m3m3m3m3")]);
  await key("End");
  assert.equal(document.activeElement, rowOf("m4m4m4m4"));
  await key("ArrowDown");
  assert.equal(document.activeElement, rowOf("m4m4m4m4"), "the last row stays");
  await key("Home");
  assert.equal(document.activeElement, rowOf("m0m0m0m0"));
  await key("ArrowUp");
  assert.equal(document.activeElement, rowOf("m0m0m0m0"));
  // A redraw keeps focus on the row that had it.
  S.renderStandinLog();
  assert.equal(document.activeElement, rowOf("m0m0m0m0"));

  // Narrow, the message takes the list's place, with focus; Back gives the list back, focus on
  // the row of the message that was shown.
  sandbox.getComputedStyle = (n) => ({
    display: n === $("#standin-messages-pane") && workspace.hasAttribute("data-reading") ? "none" : "block",
  });
  await fire($("#standin-reader-back"), "click");
  assert.ok(!workspace.hasAttribute("data-reading"));
  await fire(rowOf("m1m1m1m1"), "click");
  assert.ok(workspace.hasAttribute("data-reading"));
  assert.equal(document.activeElement, $("#standin-reader"));
  await fire($("#standin-reader-back"), "click");
  assert.ok(!workspace.hasAttribute("data-reading"));
  assert.equal(document.activeElement, rowOf("m1m1m1m1"));
  delete sandbox.getComputedStyle;
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.standin-list-pane \{[^}]*overflow-y: auto;/, "the list scrolls on its own");
  assert.match(css, /\.standin-reader \{[^}]*overflow-y: auto;/, "the message scrolls on its own");
  assert.match(css, /@container \(max-width: 640px\) \{[^@]*\.standin-workspace\[data-reading\] \.standin-list-pane \{ display: none; \}/);
  assert.match(css, /@container \(max-width: 640px\) \{[^@]*\.standin-workspace:not\(\[data-reading\]\) \.standin-reader \{ display: none; \}/);

  // The digest's jump takes focus past the messages.
  await fire($("#standin-jump-digest"), "click");
  assert.equal(document.activeElement, $("#standin-digest"));
  audit($(".standin-messages"));

  // A long list shows 20 at a time; Next past the rows shown shows more.
  const many = Array.from({ length: 25 }, (_, i) => msg(`p${String(i).padStart(7, "0")}`, 10 + i, { decision: "skip" }));
  S.standinState.queue = [];
  S.standinState.log = { log: many, queue_days: 7 };
  S.renderStandinQueue();
  assert.equal(textOf("#standin-view-waiting"), "Waiting for you (0)");
  assert.equal(rows().length, 20);
  await fire(rowOf("p0000019"), "click");
  assert.equal(textOf("#standin-reader-h"), "Message 20 of 25");
  await fire($("#standin-reader-next"), "click");
  assert.equal(rows().length, 25);
  assert.ok($("#standin-messages-more").hidden);
  assert.equal(rowOf("p0000020").getAttribute("aria-current"), "true");
  assert.equal(textOf("#standin-reader-h"), "Message 21 of 25");

  // With nothing waiting when it is first read, All messages shows first.
  S.standinState.view = null;
  S.renderStandinQueue();
  assert.deepEqual(pressedView(), ["all"]);
  S.standinState.log = { log: [], queue_days: 7 };
  S.renderStandinLog();
  assert.equal(textOf("#standin-messages"), "No questions yet: what the stand-in decides for each question from Teams and peers shows here.");
  assert.equal(textOf("#standin-reader-h"), "No message picked");
  await view("waiting");
  assert.ok(textOf("#standin-messages").startsWith("Nothing waits for you."));
  audit($(".standin-messages"));
}

// ---------- the reading pane: one message, its response and its actions (#2749) ----------
// On the page's own scripts with synthetic entries, and a stand-in for the agent that answers
// Done, so no agent is needed. r1 to r4 wait for you: r1 a taken message with a 10,000
// character question ending in a long link, its reply posted; r2 an answer held as a draft;
// r3 what it would have answered where it practices; r4 an answer whose posting failed. r5 is
// a dry run's answer and r6 a skipped question, only in the log.
async function readingCases() {
  const { audit } = auditing();
  const at0 = 1_700_000_000_000;
  const secs = Math.floor(at0 / 1000);
  const link = `https://example.com/${"x".repeat(400)}`;
  const long = `${Array.from({ length: 180 }, (_, i) => `Line ${i + 1} of the question, ${"and more words ".repeat(3)}`).join("\n")}\n${link}`;
  assert.ok(long.length >= 10_000, `${long.length}`);
  const sendTo = { place: { chat: "19:design@thread.v2" }, shown: "Design review, quoting their question" };
  const msg = (id, minutes, extra) => ({
    id, at_ms: at0 - minutes * 60_000, asker: { id: "megan@contoso.com", name: "Megan Bowen" }, chat_name: "Design review",
    where: "19:design@thread.v2", decision: "take-message", rule: 8, reason: "no topic answers it",
    question: "Can you review my design doc by Friday?", ...extra,
  });
  const taken = "Alice's stand-in (AI): Alice is away. I've taken a message for her.";
  const r1 = msg("r1r1r1r1", 1, {
    waits: true, question: long, reply: taken, posting: { result: "posted", at: secs, id: "msg-1" },
    reasons: ["it asks Alice to do something", "no topic answers it"], send_to: sendTo,
  });
  const r2 = msg("r2r2r2r2", 2, { waits: true, reply: taken, draft: { answer: "It ships on Friday.", topic: "release", sources: [] }, send_to: sendTo });
  const r3 = msg("r3r3r3r3", 3, { waits: true, practice: { answer: "On Friday.", topic: "release", sources: [] }, posting: { result: "practice" } });
  const r4 = msg("r4r4r4r4", 4, {
    waits: true, decision: "answer", topic: "release", reply: "Alice's stand-in (AI): It ships on Friday.",
    posting: { result: "failed", at: secs, error: "Work IQ refused the post" }, send_to: sendTo,
  });
  const r5 = msg("r5r5r5r5", 5, {
    decision: "answer", topic: "release", reply: "Alice's stand-in (AI): On Friday.", posting: { result: "dry-run" },
    sources: [{ title: "Release plan", link: "https://wiki.contoso.com/release", section: "Dates" }],
  });
  const r6 = msg("r6r6r6r6", 6, { decision: "skip", reason: "it isn't a question for Alice" });
  S.standinState.view = null;
  S.standinState.selected = null;
  S.standinState.queue = [r1, r2, r3, r4];
  S.standinState.log = { log: [r1, r2, r3, r4, r5, r6], queue_days: 7 };
  S.standinState.logShown = 20;
  S.renderStandinQueue();
  const cardOf = (id) => {
    const card = $(`#standin-reader .standin-message[data-id="${id}"]`);
    assert.ok(card, `the reading pane shows ${id}: ${textOf("#standin-reader").slice(0, 200)}`);
    return card;
  };
  const responseOf = (id) => cardOf(id).querySelector(".standin-response");

  // Picking messages, moving along the list, unfolding and Back send nothing and mark nothing.
  let sent = requests.length;
  await openMessage("r1r1r1r1");
  await fire($("#standin-reader-next"), "click");
  await fire($("#standin-reader-prev"), "click");
  await view("all");
  await openMessage("r6r6r6r6");
  await view("waiting");
  await openMessage("r1r1r1r1");
  assert.equal(requests.length, sent, "reading sends nothing");
  assert.deepEqual(rows(), ["r1r1r1r1", "r2r2r2r2", "r3r3r3r3", "r4r4r4r4"]);

  // The message: who asked, what it decided, when, where and where an answer goes; the
  // question once; the stand-in's response, a card of its own right under it; the status
  // apart; the diagnostics, folded; then the bar with who and where, View reply and the
  // buttons.
  const card = cardOf("r1r1r1r1");
  assert.equal($("#standin-reader").querySelectorAll(".standin-message").length, 1);
  assert.deepEqual(card.children.map((n) => n.getAttribute("class")), ["standin-message-head", "standin-question",
    "standin-response", "small standin-message-status", "standin-fold standin-diagnostics", "standin-message-bar"]);
  assert.equal(words(card.querySelector(".standin-message-head")), `Took a message Megan Bowen `
    + `Asked ${stamp(r1.at_ms)} in Design review Sending your answer posts it in Design review, quoting their question.`);
  assert.equal($("#standin-reader").querySelectorAll(".standin-question").length, 1, "the question shows once");
  const response = responseOf("r1r1r1r1");
  assert.equal(response.localName, "section");
  assert.equal(response.getAttribute("tabindex"), "-1");
  assert.equal(said(document.getElementById(response.getAttribute("aria-labelledby"))), "Stand-in (AI) response");
  assert.equal(words(response.querySelector(".standin-response-head")), "Stand-in (AI) response Posted");
  assert.equal(said(response.querySelector(".standin-response-note")), `Reply posted ${stamp(secs * 1000)}.`);
  assert.equal(words(response.querySelector(".standin-reply")), `Reply: ${taken}`);
  const status = card.querySelector(".standin-message-status");
  assert.equal(said(status), "Status: Waits for you");
  assert.ok(!response.contains(status), "the status is apart from the reply");

  // A 10,000 character question shows clamped, its link whole, with Show the whole question;
  // who asked, where and the buttons stay in the bar, which stays in view as the pane scrolls.
  const quote = card.querySelector(".standin-question-text");
  assert.ok(quote.className.split(" ").includes("clamped"));
  assert.equal(quote.textContent.split("\n").at(-1), link, "the link is never cut");
  const more = card.querySelector(".standin-question-more");
  assert.equal(more.textContent, "Show the whole question");
  await fire(more, "click");
  assert.ok(!quote.className.includes("clamped"));
  const bar = card.querySelector(".standin-message-bar");
  assert.equal(said(bar.querySelector(".standin-message-to")), "Your answer goes to Megan Bowen, in Design review, quoting their question");
  assert.deepEqual(bar.querySelectorAll("button").map((b) => b.textContent), ["View reply", "Answer…", "Done"]);
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.standin-message-bar \{[^}]*position: sticky; bottom: 0;/, "the bar stays in view");
  assert.match(css, /\.standin-message-to \{[^}]*min-width: 0;[^}]*overflow-wrap: anywhere;/, "a long name or place wraps");
  assert.match(css, /\.standin-response \{[^}]*min-width: 0;/);

  // View reply takes focus to the response.
  const viewReply = bar.querySelector(".standin-view-reply");
  assert.equal(viewReply.getAttribute("type"), "button");
  assert.equal(viewReply.getAttribute("aria-controls"), response.id);
  assert.equal(viewReply.getAttribute("aria-label"), null, "its name is what it shows");
  await fire(viewReply, "click");
  assert.equal(document.activeElement, response);

  // Why, the sources and the diagnostics are folded; one unfolded stays so when the pane
  // shows again, focus on it.
  const why = response.querySelector("details.standin-reasons");
  assert.ok(!why.hasAttribute("open"));
  assert.equal(said(why.querySelector("summary")), "Why (2 reasons)");
  assert.deepEqual(why.querySelectorAll("li").map(said), r1.reasons);
  why.setAttribute("open", "");
  await fire(why, "toggle");
  why.querySelector("summary").focus();
  S.renderStandinQueue();
  const again = responseOf("r1r1r1r1").querySelector("details.standin-reasons");
  assert.notEqual(again, why, "the pane was drawn again");
  assert.ok(again.hasAttribute("open"));
  assert.equal(document.activeElement, again.querySelector("summary"));
  assert.ok(!cardOf("r1r1r1r1").querySelector(".standin-question-text").className.includes("clamped"), "the question stays whole");
  const diagnostics = cardOf("r1r1r1r1").querySelector("details.standin-diagnostics");
  assert.ok(!diagnostics.hasAttribute("open"));
  assert.equal(words(diagnostics), `Diagnostics Asker's ID: megan@contoso.com Rule: 8 The reply's posting: posted ${stamp(secs * 1000)}`);

  // Each response's badge says what became of it, with a short explanation; the status says
  // what waits.
  const shown = {
    r2r2r2r2: ["Held", "Held for you as a draft: nothing of it is posted until you send it.", "Waits for you to send, edit or discard its draft"],
    r3r3r3r3: ["Practice", "Nothing was posted where it practices.", "Waits for you to grade it"],
    r4r4r4r4: ["Failed", `Posting the reply failed ${stamp(secs * 1000)}: Work IQ refused the post. It isn't retried.`,
      "Waits for you: its reply wasn't posted, and isn't retried"],
    r5r5r5r5: ["Dry run", "It would reply, but this is a dry run: nothing was posted.", null],
    r6r6r6r6: ["No reply", "The asker saw nothing from the stand-in.", null],
  };
  await view("all");
  for (const [id, [badge, note, waits]] of Object.entries(shown)) {
    await openMessage(id);
    assert.equal(said(responseOf(id).querySelector(".standin-response-head .badge")), badge, id);
    assert.equal(said(responseOf(id).querySelector(".standin-response-note")), note, id);
    const line = cardOf(id).querySelector(".standin-message-status");
    assert.equal(line && said(line), waits && `Status: ${waits}`, id);
  }
  // A dry run's sources fold under their count; the held draft and the practice answer are
  // in the response; a skipped question's bar has no buttons but View reply.
  assert.deepEqual(cardOf("r6r6r6r6").querySelectorAll(".standin-message-bar button").map((b) => b.textContent), ["View reply"]);
  await openMessage("r5r5r5r5");
  assert.equal(said(responseOf("r5r5r5r5").querySelector("details.standin-sources summary")), "Sources (1)");
  assert.equal(responseOf("r5r5r5r5").querySelectorAll("a").length, 1);
  await view("waiting");
  await openMessage("r2r2r2r2");
  assert.ok(responseOf("r2r2r2r2").querySelector(".standin-draft"));
  assert.deepEqual(cardOf("r2r2r2r2").querySelectorAll(".standin-message-bar .standin-entry-actions button").map((b) => b.textContent),
    ["Send", "Edit…", "Answer…", "Discard"]);
  await openMessage("r3r3r3r3");
  assert.ok(responseOf("r3r3r3r3").querySelector(".standin-practice"));
  assert.equal(cardOf("r3r3r3r3").querySelector(".standin-send-to"), null, "nothing says where it posts");
  assert.equal(said(cardOf("r3r3r3r3").querySelector(".standin-message-to")), "Megan Bowen, in Design review");
  audit($("#standin-reader"));

  // Done acts on the message shown; once it no longer waits, the next message that waits
  // shows, focus on its first button, as the agent answers (here, a stand-in for it).
  const answers = {};
  const agent = sandbox.fetch;
  sandbox.fetch = async (p, options) => {
    requests.push({ method: options?.method ?? "GET", path: p });
    assert.ok(answers[p], `unexpected ${p}`);
    return { ok: true, status: 200, statusText: "OK", json: async () => answers[p] };
  };
  const doneOf = (entry, queue) => {
    answers[`/api/standin/queue/${entry.id}/done`] = { queue, done: { ...entry, waits: false, done_ms: at0 } };
  };
  try {
    await openMessage("r1r1r1r1");
    doneOf(r1, [r2, r3, r4]);
    sent = requests.length;
    await fire(cardOf("r1r1r1r1").querySelector(".standin-done"), "click");
    assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/r1r1r1r1/done" }]);
    assert.deepEqual(rows(), ["r2r2r2r2", "r3r3r3r3", "r4r4r4r4"]);
    assert.equal(rowOf("r2r2r2r2").getAttribute("aria-current"), "true");
    assert.equal(document.activeElement, cardOf("r2r2r2r2").querySelector(".standin-draft-send"));

    // In All messages, the next that waits is found past those that don't; with none after,
    // the nearest before it.
    await view("all");
    await openMessage("r4r4r4r4");
    doneOf(r4, [r2, r3]);
    sent = requests.length;
    await fire(cardOf("r4r4r4r4").querySelector(".standin-done"), "click");
    assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/r4r4r4r4/done" }]);
    assert.equal(rowOf("r3r3r3r3").getAttribute("aria-current"), "true");
    assert.equal(document.activeElement, cardOf("r3r3r3r3").querySelector(".standin-grade"));
    assert.ok(words(cardOf("r3r3r3r3")).includes("Status: Waits for you to grade it"));
    await openMessage("r4r4r4r4");
    assert.equal(said(cardOf("r4r4r4r4").querySelector(".standin-message-status")), `Status: Marked done ${stamp(at0)}`);
  } finally {
    sandbox.fetch = agent;
  }
  audit($("#standin-reader"));
}

// ---------- replying inline in the reading pane (#2749) ----------
// On the page's own scripts with synthetic entries, and a stand-in for the agent that answers
// only the sends, saves and drafts the cases make, so no agent is needed and nothing else can
// be sent. k1 to k4 wait for you: k1, k3 and k4 taken messages (k3 asked as a peer, so it
// can't be sent), k2 an answer held as a draft.
async function composeCases() {
  const { audit } = auditing();
  const at0 = 1_700_000_000_000;
  const secs = Math.floor(at0 / 1000);
  const design = { place: { chat: "19:design@thread.v2" }, shown: "Design review, quoting their question" };
  const msg = (id, minutes, extra) => ({
    id, at_ms: at0 - minutes * 60_000, asker: { id: "megan@contoso.com", name: "Megan Bowen" }, chat_name: "Design review",
    where: "19:design@thread.v2", decision: "take-message", rule: 8, reason: "no topic answers it", waits: true,
    question: "Can you review my design doc by Friday?", reply: "Alice's stand-in (AI): Alice is away. I've taken a message for her.",
    send_to: design, ...extra,
  });
  const k1 = msg("k1k1k1k1", 1, {});
  const k2 = msg("k2k2k2k2", 2, {
    question: "When does it ship?", draft: { answer: "It ships on Friday.", topic: "release", sources: [] },
  });
  const k3 = msg("k3k3k3k3", 3, {
    asker: { id: "bob", name: "bob" }, chat_name: null, where: "peer:bob", question: "Who owns billing?", send_to: null,
  });
  const k4 = msg("k4k4k4k4", 4, { question: "Is the release on track?" });
  const info = S.standinState.info;
  S.standinState.info = { ...(info ?? {}), topics: [{ name: "release" }] };
  S.standinState.view = null;
  S.standinState.selected = null;
  S.standinState.queue = [k1, k2, k3, k4];
  S.standinState.log = { log: [k1, k2, k3, k4], queue_days: 7 };
  S.standinState.logShown = 20;
  S.renderStandinQueue();
  const at = (id, name) => `#standin-compose-${id}-${name}`;
  const part = (id, name) => $(at(id, name));
  const replyTo = (id) => $(`#standin-compose-${id}`);
  const heldOf = (id) => $(`#standin-compose-${id}-held`);
  const cardOf = (id) => $(`#standin-reader .standin-message[data-id="${id}"]`);
  const unsent = () => rows().filter((id) => $(`#standin-messages li[data-id="${id}"] .standin-row-unsent`));
  const press = async (id, cls) => fire(cardOf(id).querySelector(cls), "click");
  /// Sends the reply `id`'s form while what the confirmation dialog asks is `title`, and answers it.
  const sendAsked = async (id, title, yes) => {
    const done = fire(replyTo(id), "submit");
    assert.ok($("#confirm-dialog").open, "it asks first");
    assert.equal($("#confirm-h").textContent, title);
    if (yes) {
      $("#confirm-dialog").returnValue = "ok";
      $("#confirm-dialog").close();
    } else {
      await fire($("#confirm-cancel"), "click");
    }
    await done;
  };

  // A stand-in for the agent: each path the cases expect, and its answer.
  const answers = {};
  const agent = sandbox.fetch;
  sandbox.fetch = async (p, options) => {
    requests.push({ method: options?.method ?? "GET", path: p });
    bodies.push(options?.body === undefined ? undefined : JSON.parse(options.body));
    keys.push(options?.headers?.["Idempotency-Key"]);
    const answer = answers[p];
    assert.ok(answer, `unexpected ${options?.method ?? "GET"} ${p}`);
    const body = typeof answer === "function" ? await answer() : answer;
    return { ok: true, status: 200, statusText: "OK", json: async () => body };
  };
  const start = requests.length;
  try {
    // Answer… opens the reply right under the stand-in's response, focus in it, and says by
    // its buttons where it goes before anything is sent; its row says a reply is unsent.
    await openMessage("k1k1k1k1");
    await press("k1k1k1k1", ".standin-answer");
    const k1Reply = replyTo("k1k1k1k1");
    const children = cardOf("k1k1k1k1").children;
    assert.equal(children.indexOf(k1Reply), children.findIndex((n) => n.matches(".standin-response")) + 1);
    assert.equal(document.activeElement, part("k1k1k1k1", "text"));
    assert.equal(cardOf("k1k1k1k1").querySelector(".standin-answer").getAttribute("aria-expanded"), "true");
    assert.equal(textOf(at("k1k1k1k1", "to")), "Goes to Megan Bowen in Design review, quoting their question.");
    assert.deepEqual(unsent(), ["k1k1k1k1"]);
    assert.equal(said($('#standin-messages li[data-id="k1k1k1k1"] .standin-row-unsent')), "Unsent reply");
    audit(k1Reply);
    // Where it goes follows Send to asker and Save to topic as they are ticked.
    tick(at("k1k1k1k1", "save"), true);
    await fire(part("k1k1k1k1", "save"), "change");
    assert.equal(textOf(at("k1k1k1k1", "to")), "Goes to Megan Bowen in Design review, quoting their question, and to the topic release as an FAQ entry.");
    tick(at("k1k1k1k1", "send"), false);
    await fire(part("k1k1k1k1", "send"), "change");
    assert.equal(textOf(at("k1k1k1k1", "to")), "Goes to the topic release only, as an FAQ entry: nothing is sent to Megan Bowen.");
    assert.equal(textOf(at("k1k1k1k1", "submit")), "Save to topic");
    tick(at("k1k1k1k1", "save"), false);
    await fire(part("k1k1k1k1", "save"), "change");
    assert.equal(textOf(at("k1k1k1k1", "to")), "Goes nowhere yet: tick Send to asker, Save to topic, or both.");
    tick(at("k1k1k1k1", "send"), true);
    await fire(part("k1k1k1k1", "send"), "change");
    await type(at("k1k1k1k1", "text"), "Yes, by Friday.");

    // Each message keeps its own reply as the owner reads others: Next shows k2 without k1's,
    // and its Edit… opens a reply of its own; Previous, the search, the views and Back bring
    // each back as it was left.
    await fire($("#standin-reader-next"), "click");
    assert.equal(S.standinState.selected, "k2k2k2k2");
    assert.ok(!k1Reply.isConnected, "k1's reply shows only with k1");
    assert.equal(cardOf("k2k2k2k2").querySelector(".standin-compose"), null);
    await press("k2k2k2k2", ".standin-draft-edit");
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday.");
    await type(at("k2k2k2k2", "text"), "It ships on Friday, after the review.");
    assert.deepEqual(unsent(), ["k1k1k1k1", "k2k2k2k2"]);
    await fire($("#standin-reader-prev"), "click");
    assert.equal(replyTo("k1k1k1k1"), k1Reply);
    assert.equal(part("k1k1k1k1", "text").value, "Yes, by Friday.");
    assert.equal(cardOf("k1k1k1k1").querySelectorAll(".standin-compose").length, 1);
    await type("#standin-messages-search", "ship");
    assert.deepEqual(rows(), ["k2k2k2k2"]);
    await type("#standin-messages-search", "");
    await view("all");
    await view("waiting");
    await fire($("#standin-reader-back"), "click");
    await openMessage("k2k2k2k2");
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday, after the review.");
    await openMessage("k1k1k1k1");
    assert.equal(part("k1k1k1k1", "text").value, "Yes, by Friday.");
    assert.equal(requests.length, start, "reading and moving between replies sends nothing");

    // A refresh of the queue (the agent's same entries, anew) keeps the reply, what was typed
    // and the focus in it.
    part("k1k1k1k1", "text").focus();
    S.standinState.queue = S.standinState.queue.map((e) => ({ ...e }));
    S.renderStandinQueue();
    assert.equal(replyTo("k1k1k1k1"), k1Reply);
    assert.equal(document.activeElement, part("k1k1k1k1", "text"));
    assert.equal(part("k1k1k1k1", "text").value, "Yes, by Friday.");

    // Where it goes changed since the reply started: it says so, and sending asks first;
    // refused, nothing is sent and the reply stays as it was.
    const moved = { place: { chat: "19:release@thread.v2" }, shown: "Release chat, quoting their question" };
    S.standinState.queue = S.standinState.queue.map((e) => (e.id === "k1k1k1k1" ? { ...e, send_to: moved } : e));
    S.renderStandinQueue();
    assert.ok(!part("k1k1k1k1", "notice").hidden);
    assert.equal(textOf(at("k1k1k1k1", "notice")), "Where this goes changed since you started: it now goes to Megan Bowen "
      + "in Release chat, quoting their question, not in Design review, quoting their question. Sending asks you first.");
    assert.equal(textOf(at("k1k1k1k1", "to")), "Goes to Megan Bowen in Release chat, quoting their question.");
    await sendAsked("k1k1k1k1", "Send your reply to Megan Bowen in the new place?", false);
    assert.equal(requests.length, start, "a refused move sends nothing");
    assert.equal(part("k1k1k1k1", "text").value, "Yes, by Friday.");
    // Confirmed, it sends; the reply goes, and the next message that waits shows, focus on
    // its Answer….
    answers["/api/standin/queue/k1k1k1k1/answer"] = {
      queue: S.standinState.queue.filter((e) => e.id !== "k1k1k1k1"),
      answered: { ...k1, waits: false, done_ms: at0, answers: [{ text: "Yes, by Friday.", at_ms: at0, sent: { at: secs, result: "posted" } }] },
    };
    await sendAsked("k1k1k1k1", "Send your reply to Megan Bowen in the new place?", true);
    assert.deepEqual(requests.slice(start), [{ method: "POST", path: "/api/standin/queue/k1k1k1k1/answer" }]);
    assert.deepEqual(bodies.at(-1), { text: "Yes, by Friday.", send: true, topic: null, drafted: false });
    assert.equal((keys.at(-1) ?? "").length, 32, "a send carries an Idempotency-Key");
    assert.equal(lastToast(), "Sent your answer to Megan Bowen");
    assert.deepEqual(rows(), ["k2k2k2k2", "k3k3k3k3", "k4k4k4k4"]);
    assert.equal(S.standinState.selected, "k2k2k2k2");
    assert.equal(document.activeElement, cardOf("k2k2k2k2").querySelector(".standin-answer"));
    assert.deepEqual(unsent(), ["k2k2k2k2"]);

    // Hide folds the reply to its start, focus on Resume; Resume shows it again as it was, and
    // Escape folds it too.
    assert.ok(replyTo("k2k2k2k2"), "k2's reply shows with it");
    await fire(part("k2k2k2k2", "hide"), "click");
    assert.equal(replyTo("k2k2k2k2"), null);
    assert.equal(words(heldOf("k2k2k2k2").querySelector("p")), "Your edit, not saved or sent: It ships on Friday, after the review.");
    const resume = heldOf("k2k2k2k2").querySelector(".standin-compose-resume");
    assert.equal(document.activeElement, resume);
    assert.equal(cardOf("k2k2k2k2").querySelector(".standin-draft-edit").getAttribute("aria-expanded"), "false");
    assert.deepEqual(unsent(), ["k2k2k2k2"], "hidden, it is still unsent");
    audit($("#standin-reader"));
    await fire(resume, "click");
    assert.equal(document.activeElement, part("k2k2k2k2", "text"));
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday, after the review.");
    await fire(document.activeElement, "keydown", { key: "Escape" });
    assert.ok(heldOf("k2k2k2k2"));
    await fire(heldOf("k2k2k2k2").querySelector(".standin-compose-resume"), "click");

    // Answer… on a message whose edit is open asks before the edit goes; kept, nothing changes.
    await confirming(cardOf("k2k2k2k2").querySelector(".standin-answer"), false, "Discard your edits to the answer?");
    assert.equal(textOf(at("k2k2k2k2", "h")), "Your edit of the stand-in's answer to Megan Bowen");
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday, after the review.");
    // Changed, Cancel asks: Keep editing keeps it as it was; Discard drops it, focus on Edit….
    await confirming(part("k2k2k2k2", "cancel"), false, "Discard your edits to the answer?");
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday, after the review.");
    await confirming(part("k2k2k2k2", "cancel"), true, "Discard your edits to the answer?");
    assert.equal(replyTo("k2k2k2k2"), null);
    assert.equal(document.activeElement, cardOf("k2k2k2k2").querySelector(".standin-draft-edit"));
    assert.deepEqual(unsent(), []);
    // Opened again, it starts from the stand-in's answer; unchanged, Cancel doesn't ask.
    await press("k2k2k2k2", ".standin-draft-edit");
    assert.equal(part("k2k2k2k2", "text").value, "It ships on Friday.");
    await fire(part("k2k2k2k2", "cancel"), "click");
    assert.ok(!$("#confirm-dialog").open);
    assert.equal(replyTo("k2k2k2k2"), null);

    // Save draft keeps the edit, unsent, focus on Edit…; Send then posts it, and the next
    // message that waits shows, focus on its first button.
    const savedK2 = { ...k2, draft: { ...k2.draft, answer: "On Friday, after the review.", edited: secs } };
    answers["/api/standin/queue/k2k2k2k2/edit"] = { queue: [savedK2, k3, k4], draft: savedK2 };
    await press("k2k2k2k2", ".standin-draft-edit");
    await type(at("k2k2k2k2", "text"), "On Friday, after the review.");
    let sent = requests.length;
    await fire(part("k2k2k2k2", "save-edit"), "click");
    assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/k2k2k2k2/edit" }]);
    assert.deepEqual(bodies.at(-1), { text: "On Friday, after the review." });
    assert.equal(replyTo("k2k2k2k2"), null);
    assert.equal(document.activeElement, cardOf("k2k2k2k2").querySelector(".standin-draft-edit"));
    assert.equal(lastToast(), "Saved your edit of the stand-in's answer to Megan Bowen");
    const sentK2 = { ...savedK2, waits: false, done_ms: at0, draft: { ...savedK2.draft, answer: "On Friday.", sent: { at: secs, result: "posted" } } };
    answers["/api/standin/queue/k2k2k2k2/send"] = { queue: [k3, k4], draft: sentK2 };
    await press("k2k2k2k2", ".standin-draft-edit");
    assert.equal(part("k2k2k2k2", "text").value, "On Friday, after the review.");
    await type(at("k2k2k2k2", "text"), "On Friday.");
    sent = requests.length;
    await submit("#standin-compose-k2k2k2k2", at("k2k2k2k2", "submit"), "Sending…");
    assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/k2k2k2k2/send" }]);
    assert.deepEqual(bodies.at(-1), { text: "On Friday." });
    assert.equal((keys.at(-1) ?? "").length, 32);
    assert.equal(lastToast(), "Sent the stand-in's answer to Megan Bowen, as you edited it");
    assert.deepEqual(rows(), ["k3k3k3k3", "k4k4k4k4"]);
    assert.equal(document.activeElement, cardOf("k3k3k3k3").querySelector(".standin-answer"));

    // A question that can't be sent: its reply says it goes nowhere until Save to topic is
    // ticked. A draft goes on while the owner reads another message, and lands in its own
    // reply only; the other's reply is free meanwhile.
    await press("k3k3k3k3", ".standin-answer");
    assert.ok(part("k3k3k3k3", "send").disabled && !part("k3k3k3k3", "send").checked);
    assert.equal(textOf(at("k3k3k3k3", "to")), "Goes nowhere yet: tick Send to asker, Save to topic, or both.");
    let drafted;
    answers["/api/standin/queue/k3k3k3k3/draft"] = () => new Promise((resolve) => {
      drafted = resolve;
    });
    sent = requests.length;
    const drafting = fire(part("k3k3k3k3", "draft"), "click");
    assert.equal(textOf(at("k3k3k3k3", "draft")), "Drafting…");
    await fire($("#standin-reader-next"), "click");
    assert.equal(S.standinState.selected, "k4k4k4k4");
    await press("k4k4k4k4", ".standin-answer");
    assert.ok(free(part("k4k4k4k4", "draft")) && !part("k4k4k4k4", "text").readOnly);
    await type(at("k4k4k4k4", "text"), "Yes, on track.");
    await new Promise((resolve) => setImmediate(resolve));
    drafted({ text: "The billing team owns it.", sources: [] });
    await drafting;
    assert.deepEqual(requests.slice(sent), [{ method: "POST", path: "/api/standin/queue/k3k3k3k3/draft" }]);
    assert.equal(part("k4k4k4k4", "text").value, "Yes, on track.", "the draft lands in its own reply only");
    assert.equal(document.activeElement, part("k4k4k4k4", "text"));
    await fire($("#standin-reader-prev"), "click");
    assert.equal(part("k3k3k3k3", "text").value, "The billing team owns it.");
    assert.equal(textOf(at("k3k3k3k3", "draft")), "Draft");
    assert.deepEqual(unsent(), ["k3k3k3k3", "k4k4k4k4"]);

    // A message answered elsewhere no longer takes its reply: what was typed stays, it says
    // why, nothing can be sent, and it asks before it goes.
    const doneK4 = { ...k4, waits: false, done_ms: at0 };
    S.standinState.queue = [k3];
    S.standinState.log = { ...S.standinState.log, log: S.standinState.log.log.map((e) => (e.id === "k4k4k4k4" ? doneK4 : e)) };
    S.renderStandinQueue();
    await openMessage("k4k4k4k4");
    assert.equal(part("k4k4k4k4", "text").value, "Yes, on track.");
    assert.equal(textOf(at("k4k4k4k4", "notice")), "This question no longer waits for you: it was answered or marked done. "
      + "Nothing here can be sent or saved: copy what you need, then discard it.");
    assert.ok(part("k4k4k4k4", "submit").disabled);
    assert.equal(textOf(at("k4k4k4k4", "to")), "Nothing can be sent or saved from here.");
    sent = requests.length;
    await fire(replyTo("k4k4k4k4"), "submit");
    assert.equal(requests.length, sent, "a reply to a message that no longer waits sends nothing");
    await confirming(part("k4k4k4k4", "cancel"), true, "Discard your answer?");
    assert.equal(replyTo("k4k4k4k4"), null);
    assert.equal(document.activeElement, $("#standin-reader"));
    assert.deepEqual(requests.slice(start).map((r) => r.path), ["/api/standin/queue/k1k1k1k1/answer",
      "/api/standin/queue/k2k2k2k2/edit", "/api/standin/queue/k2k2k2k2/send", "/api/standin/queue/k3k3k3k3/draft"],
    "only what was sent, saved or drafted reached the agent");
  } finally {
    sandbox.fetch = agent;
    S.standinState.info = info;
  }
}

// ---------- what drafts may use: the Drafts tab (#3799) ----------
// tests/ui.rs gives alice the MCP servers team-wiki, which lets every tool be called and lists
// none, and tickets, with two tools, and the skill release-notes.
async function draftSourcesCases() {
  const panel = () => $("#standin-panel-drafts");
  const switches = () => panel().querySelectorAll('input[role="switch"]');
  const nameOf = (input) => textOf(`label[for="${input.id}"]`);
  const on = () => switches().filter((input) => input.checked).map(nameOf);
  /// Turns the source `name` on or off, as the browser does.
  const turn = async (name, to) => {
    const input = switches().find((found) => nameOf(found) === name);
    assert.ok(input, `the tab lists ${name}`);
    input.checked = to;
    await fire(input, "change");
  };
  /// Names tools of team-wiki in its field.
  const more = () => panel().querySelector('.standin-drafts-tools[data-server="team-wiki"]');
  const typeMore = async (value) => {
    more().value = value;
    await fire(more(), "input");
  };
  const save = () => submit("#standin-drafts-form", "#standin-drafts-submit", "Saving…");

  await S.loadStandin();
  await fire($("#standin-open"), "click");
  await fire($("#standin-tab-drafts"), "click");
  assert.ok(!panel().hidden);
  assert.deepEqual(on(), ["Your memory", "Your knowledge base"], "tools and skills are off until picked");
  const listed = switches().map(nameOf);
  for (const name of ["get_ticket", "search_tickets", "release-notes"]) assert.ok(listed.includes(name), `${name} in ${listed}`);
  assert.deepEqual($("#standin-drafts-mcp-list").querySelectorAll("legend").map(words), ["team-wiki", "tickets"]);
  assert.doesNotMatch(words(panel()), /\byet\b/, "drafts use what is on, and the tab doesn't say otherwise");

  // Nothing is sent until Save changes, which sends only what changed.
  let sent = requests.length;
  await turn("search_tickets", true);
  await turn("release-notes", true);
  await turn("Your memory", false);
  await typeMore("search_pages");
  assert.equal(textOf("#standin-drafts-unsaved"), "Unsaved changes on this tab");
  assert.equal(requests.length, sent);
  await save();
  assert.deepEqual(bodies.at(-1), { draft_sources: {
    memory: false, mcp: { "team-wiki": ["search_pages"], tickets: ["search_tickets"] }, skills: ["release-notes"],
  } });
  assert.equal(lastToast(), "Stand-in settings saved");
  assert.equal(textOf("#standin-drafts-unsaved"), "");
  // A tool named in the field has its switch from now on.
  assert.deepEqual(on(), ["Your knowledge base", "search_pages", "search_tickets", "release-notes"]);
  assert.equal(more().value, "");
  sent = requests.length;
  await submit("#standin-drafts-form");
  assert.equal(requests.length, sent, "nothing changed, so nothing is sent");
  assert.equal(lastToast(), "Nothing to save: no setting changed");

  // Turning one tool off keeps the others on.
  await turn("search_tickets", false);
  await save();
  assert.deepEqual(bodies.at(-1), { draft_sources: { mcp: { "team-wiki": ["search_pages"] } } });

  // The search narrows the skills, never hiding one that is on, and is no change to save.
  await type("#standin-drafts-skill-search", "no skill is called this");
  assert.deepEqual($("#standin-drafts-skills-list").querySelectorAll(".standin-switch").filter((row) => !row.hidden)
    .map((row) => nameOf(row.querySelector("input"))), ["release-notes"]);
  assert.equal(textOf("#standin-drafts-skill-status"), 'No skill matches "no skill is called this".');
  assert.equal(textOf("#standin-drafts-unsaved"), "");

  // What the agent refuses shows by its group, in its words, and what was typed stays.
  await typeMore("*");
  const why = await refusal("PUT", "/api/standin", { draft_sources: { mcp: { "team-wiki": ["*", "search_pages"] } } }, "draft_sources.mcp");
  await save();
  shownAt("standin-drafts-mcp", why);
  assert.equal(more().value, "*");
  await confirming($("#standin-drafts-cancel"), true, "Discard your changes?");
  assert.ok(!dialog.open);

  // Opened again, it shows what was saved.
  await fire($("#standin-open"), "click");
  assert.deepEqual(on(), ["Your knowledge base", "search_pages", "release-notes"]);
}

const cases = {
  card: cardCases, general: generalCases, "general-kept": generalKeptCases, "general-name": generalNameCases,
  skills: skillsCases, try: tryCases, "try-missing": tryMissingCases,
  "try-place": tryPlaceCases, log: logCases, digest: digestCases, answer: answerCases, listening: listeningCases, accessibility: accessibilityCases,
  confidence: confidenceCases, thresholds: thresholdsCases, label: labelCases, drafts: draftsCases, marks: marksCases,
  sources: sourcesCases, writing: writingCases, practice: practiceCases, "going-live": goingLiveCases, evals: evalsCases,
  learning: learningCases, "learning-stop": learningStopCases,
  "a-topic-is-added-with-no-knowledge-then-given-sources": aTopicIsAddedWithNoKnowledgeThenGivenSources,
  "the-knowledge-field-offers-an-import-named-for-the-topic-when-none-fits": theKnowledgeFieldOffersAnImportNamedForTheTopicWhenNoneFits,
  "a-knowledge-refusal-shows-the-web-apis-words": aKnowledgeRefusalShowsTheWebApisWords,
  "a-topic-with-knowledge-keeps-its-card-and-change": aTopicWithKnowledgeKeepsItsCardAndChange,
  questions: questionsCases,
  formatted: formattedCases,
  messages: messagesCases,
  reading: readingCases,
  compose: composeCases,
  "draft-sources": draftSourcesCases,
};
cases[section]().then(
  () => console.log(`ok: the Stand-in card's ${section} cases pass`),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
