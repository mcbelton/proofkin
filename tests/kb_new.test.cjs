// Cases for the Knowledge panel's New topic dialog and its list's filter (#4329), run by
// tests/ui.rs: the Health and Knowledge sections, the dialog and the confirmation of
// ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app/ (openKbNew, submitKbNew, topicEditor, loadOps, api...). The agent is a fake one here
// (`agent`), which keeps topics in memory and answers as the API's contract says.
//
//   node tests/kb_new.test.cjs [topic|refusals|filter]
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the fake agent ----------
const agent = {
  topics: new Map(),
  // What the page sent, but its reads of /api/ops: { method, path, type, body }.
  sent: [],
  // Answers for the next requests, by "METHOD /path": a function of the request.
  next: new Map(),
};
const reply = (status, body) => ({ ok: status < 400, status, statusText: "", headers: { get: () => null }, json: async () => body });
/// How many characters of a step's context= a topic takes, as the agent answers it: its heading
/// and envelope with its text, whose own closing tags it escapes.
const contextChars = (name, text) => [
  `\n### Knowledge: ${name}\n<external_content source="knowledge:${name}">\n`,
  text.trim().replaceAll("</external_content", "<\\/external_content"), "\n</external_content>\n",
].reduce((chars, part) => chars + [...part].length, 0);
const listed = (names) => names.map((name) => {
  const { text, sharing } = agent.topics.get(name);
  return { name, chars: [...text].length, modified_unix: 1, sharing };
});
const topicNames = () => [...agent.topics.keys()].sort();

// What a topic written on the page keeps before its text.
const NOTE = "<!-- source: added in the web UI -->\n";

function save(name, text, replace) {
  const had = agent.topics.get(name);
  if (had && !replace) {
    return reply(400, {
      error: `There is a topic '${name}' already: choose to replace it, or save this under another name.`, field: "replace",
    });
  }
  const sharing = had?.sharing ?? { scope: "own", why: "default" };
  agent.topics.set(name, { text, sharing });
  return reply(200, { topic: name, chars: [...text].length, context_chars: contextChars(name, text), sharing, version: "v1" });
}

async function answer(p, options = {}) {
  const url = new URL(p, "http://agent.test");
  const method = options.method ?? "GET";
  if (url.pathname === "/api/ops") {
    return reply(200, {
      state_at_ms: 1, state_refreshing: false, open_incidents: 0, monitors: [], incidents: [], checks: [],
      tasks: { total: 0 }, runs: { total: 0 }, knowledge: listed(topicNames()),
    });
  }
  const json = typeof options.body === "string" ? JSON.parse(options.body) : null;
  const request = { method, path: url.pathname + url.search, type: options.headers["Content-Type"], body: json ?? options.body };
  if (url.pathname.startsWith("/api/kb") || url.pathname.startsWith("/api/scopes/")) agent.sent.push(request);
  const key = `${method} ${url.pathname}`;
  if (agent.next.has(key)) {
    const act = agent.next.get(key);
    agent.next.delete(key);
    return act(request);
  }
  if (url.pathname === "/api/kb") {
    const words = (url.searchParams.get("q") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
    return reply(200, {
      knowledge: listed(topicNames().filter((n) => words.every((w) => `${n} ${agent.topics.get(n).text}`.toLowerCase().includes(w)))),
    });
  }
  const [, topic, from] = /^\/api\/kb\/([^/]+)(\/from)?$/.exec(url.pathname) ?? [];
  if (topic && from && method === "POST") {
    if (json) return save(topic, `From ${json.link}`, json.replace);
    return save(topic, options.body.get("file").text, options.body.get("replace") === "true");
  }
  if (topic && method === "PUT") return save(topic, `${NOTE}${json.text.trim()}\n`, json.replace);
  const scoped = /^\/api\/scopes\/topics\/([^/]+)$/.exec(url.pathname);
  if (scoped && method === "PUT") {
    const kept = agent.topics.get(scoped[1]);
    // Newly marked personal, it is private unless a scope comes with the mark.
    const marked = json.personal && !kept.sharing.personal ? { scope: "private" } : {};
    kept.sharing = { ...kept.sharing, ...marked, ...json, why: "chosen" };
    return reply(200, { sharing: kept.sharing });
  }
  // The rest of the panel's reads: nothing was shared with this agent.
  return reply(200, { items: [], received: [], topics: [] });
}

// ---------- the page ----------
/// The browser's FormData, as far as the page uses it.
class FormData {
  constructor() { this.fields = new Map(); }
  append(name, value, fileName) { this.fields.set(name, value); if (fileName) this.fileName = fileName; }
  get(name) { return this.fields.get(name) ?? null; }
}
Element.prototype.setSelectionRange = function setSelectionRange(start, end) {
  [this.selectionStart, this.selectionEnd] = [start, end];
};

const toasts = [];
// The filter waits a moment as the owner types: a test ends that wait itself.
const waits = new Map();
let timers = 0;
const sandbox = Object.assign(loadApp({}), {
  document,
  Node,
  HTMLElement: Element,
  FormData,
  Event: class { constructor(type) { this.type = type; } },
  signIn: Promise.resolve(),
  authLost: false,
  token: "the page's token",
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: answer,
  setTimeout: (run, ms) => {
    timers += 1;
    if (ms === 250) waits.set(timers, run);
    return timers;
  },
  clearTimeout: (id) => waits.delete(id),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: {
    trusted: [{ name: "alice" }, { name: "bob" }],
    squads: [{ name: "devboxes", members: [{ name: "alice", online: true }] }],
  },
  openTopic: () => assert.fail("no topic is opened here"),
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
mount(index, "dialog", 'id="kb-new-dialog"', { ready: false });
mount(index, "dialog", 'id="confirm-dialog"');
for (const file of ["markdown.js", "md-preview.js", "m365.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
vm.runInContext(`"use strict";\n${statement("const andList =")}`, sandbox, { filename: "app.js" });
$("#confirm-cancel").addEventListener("click", () => $("#confirm-dialog").close());
for (const id of ["#kb-new-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));
sandbox.initKbNew();

const dialog = $("#kb-new-dialog");
const confirm = $("#confirm-dialog");
const submit = () => $("#kb-new-submit");
const text = () => $("#kb-new-text");
const said = (id) => $(id).textContent;
const problem = (id) => $(`#${id}-problem`)?.textContent ?? "";
const lines = () => $("#kb-list").querySelectorAll(".task-title").map((n) => n.textContent);
const scope = () => $("#kb-new-sharing").querySelectorAll('input[type="radio"]').filter((r) => r.checked).map((r) => r.value);
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise((resolve) => setImmediate(resolve)); };
// The fake page has no form reset: the browser's sets each field back to its value in the page.
Element.prototype.reset = function reset() {
  for (const field of this.querySelectorAll("input, textarea")) {
    delete field._value;
    delete field._checked;
    delete field.files;
  }
};

/// Starts with `topics` (name → text) and nothing sent.
async function start(topics = {}) {
  agent.topics = new Map(Object.entries(topics).map(([name, body]) => [name, { text: body, sharing: { scope: "own", why: "default" } }]));
  agent.next.clear();
  await sandbox.loadOps();
  agent.sent.length = 0;
  toasts.length = 0;
}

/// Opens the dialog from its button.
async function open() {
  $("#kb-new-btn").focus();
  await fire($("#kb-new-btn"), "click");
  assert.ok(dialog.open, "New topic opens the dialog");
  assert.equal(document.activeElement, $("#kb-new-name"), "on its first field");
}

async function type(field, value) {
  field.focus();
  field.value = value;
  await fire(field, "input");
}

/// Picks `value` of the radios `name`, as a click or an arrow key does.
async function pick(name, value) {
  const radios = dialog.querySelectorAll(`input[name="${name}"]`);
  const picked = radios.find((r) => r.value === value);
  assert.ok(picked, `${name} has ${value}`);
  for (const r of radios) r.checked = r === picked;
  picked.focus();
  await fire(picked, "input");
  await fire(picked, "change");
}

async function choose(file) {
  $("#kb-new-file").files = [file];
  $("#kb-new-file").focus();
  await fire($("#kb-new-file"), "input");
  await fire($("#kb-new-file"), "change");
}

/// Saves with Enter in the form: its button is busy and says so while it runs, and keeps the
/// focus for it.
async function saving() {
  const done = fire($("#kb-new-form"), "submit");
  if (submit().hasAttribute("data-busy")) {
    assert.equal(submit().textContent, "Saving…");
    assert.ok($("#kb-new-name").disabled && text().disabled, "what was sent can't be changed while it saves");
  }
  await done;
  assert.ok(!submit().hasAttribute("data-busy") && !submit().hasAttribute("aria-disabled"));
  assert.ok(!$("#kb-new-name").disabled && !text().disabled);
}

/// Answers the question the page asks: with its action, or Cancel.
async function answerConfirm(yes) {
  await settle();
  assert.ok(confirm.open, "the page asks first");
  if (yes) {
    confirm.returnValue = "ok";
    confirm.close();
  } else {
    await fire($("#confirm-cancel"), "click");
  }
}

async function topicCases() {
  // Write: an empty form, Own peers, and the size as it is typed.
  await start({ notes: "Old notes" });
  await open();
  assert.deepEqual([$("#kb-new-write").hidden, $("#kb-new-file-part").hidden, $("#kb-new-link-part").hidden], [false, true, true]);
  assert.deepEqual(scope(), ["own"], "Own peers by default");
  assert.equal(said("#kb-new-text-size"), "Size: 0 characters");
  await type($("#kb-new-name"), "release");
  await type(text(), "**Ship** it \u{1F680}");
  assert.equal(said("#kb-new-text-size"), "Size: 51 characters", "with its source's note, an emoji counted as one, as the agent keeps it");
  // Front matter of its own stays first, the note after it.
  const front = "---\ntsg: x\nfix: y\n---\n";
  await type(text(), `${front}Body`);
  assert.equal(said("#kb-new-text-size"), `Size: ${`${front}${NOTE}Body\n`.length} characters`);
  // Its preview is the page's safe Markdown: markup in the text stays text.
  await type(text(), "**Ship** <img src=x onerror=alert(1)>");
  await fire(text(), "keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true });
  const preview = $("#kb-new-text-preview");
  assert.ok(!preview.hidden && text().hidden, "Ctrl+Shift+P previews");
  assert.equal(document.activeElement, preview);
  assert.equal(preview.querySelector("strong").textContent, "Ship");
  assert.equal(preview.querySelector("img"), null);
  assert.ok(preview.textContent.includes("<img src=x onerror=alert(1)>"));
  await fire(preview, "keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true });
  assert.equal(document.activeElement, text());

  // Over what context= takes, it says so once as it goes over, and no more once it is under.
  // What the agent puts around the topic counts, with its name and the tags it escapes.
  const room = 24000 - contextChars("release", NOTE + "x") + 1;
  await type(text(), "x".repeat(room));
  assert.equal(said("#kb-new-text-long"), "");
  await type($("#kb-new-name"), "releases");
  assert.ok(said("#kb-new-text-long"), "a longer name takes more");
  await type($("#kb-new-name"), "release");
  assert.equal(said("#kb-new-text-long"), "");
  const tag = "</external_content>";
  await type(text(), tag + "x".repeat(room - tag.length));
  assert.ok(said("#kb-new-text-long"), "and so does an escaped tag");
  await type(text(), "x".repeat(room));
  assert.equal(said("#kb-new-text-long"), "");
  await type(text(), "x".repeat(room + 1));
  assert.ok(said("#kb-new-text-long").startsWith("This is over the 24,000 characters a step's context= takes"));
  assert.equal($("#kb-new-text-long").getAttribute("role"), "status");
  await type(text(), "Ship it on Friday");
  assert.equal(said("#kb-new-text-long"), "");

  await saving();
  assert.deepEqual(agent.sent, [{
    method: "PUT", path: "/api/kb/release", type: "application/json", body: { text: "Ship it on Friday", replace: false },
  }], "a new topic is saved once, without a version, and its sharing is the default");
  assert.equal(said("#kb-new-result"),
    "Saved release: 55 characters, shared with your own peers. Plan steps use it with context=release.");
  assert.ok($("#kb-new-fields").hidden && submit().hidden, "nothing is left to save");
  assert.equal(document.activeElement, $("#kb-new-cancel"));
  assert.equal($("#kb-new-cancel").textContent, "Close");
  assert.deepEqual(lines(), ["notes", "release"], "the list has it");
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open && !confirm.open, "saved, it closes without asking");
  assert.equal(document.activeElement, $("#kb-new-btn"));

  // A file: sent as a form, with the size the agent answers.
  await open();
  assert.equal($("#kb-new-name").value, "", "opened again, it starts over");
  assert.equal(text().value, "");
  assert.equal(said("#kb-new-text-size"), "Size: 0 characters");
  await type($("#kb-new-name"), "handbook");
  await pick("kb-new-from", "file");
  assert.deepEqual([$("#kb-new-write").hidden, $("#kb-new-file-part").hidden, $("#kb-new-link-part").hidden], [true, false, true]);
  await choose({ name: "handbook.pdf", size: 10 * 1024 * 1024 + 1, text: "" });
  await saving();
  assert.equal(problem("kb-new-file"), "File: This file is over 10 MB: choose a smaller one.");
  assert.equal(agent.sent.length, 1, "nothing was sent");
  await choose({ name: "handbook.pdf", size: 5000, text: "y".repeat(30000) });
  assert.equal(problem("kb-new-file"), "", "another file clears it");
  await saving();
  const file = agent.sent.at(-1);
  assert.deepEqual([file.method, file.path, file.type], ["POST", "/api/kb/handbook/from", undefined], "the browser names a form's type");
  assert.deepEqual([file.body.fileName, file.body.get("replace")], ["handbook.pdf", null]);
  assert.ok(said("#kb-new-result").startsWith("Saved handbook: 30,000 characters, shared with your own peers. This is over the 24,000"));
  assert.ok(!said("#kb-new-result").includes("context=handbook"), "no plan step gets it at this size");
  await fire($("#kb-new-cancel"), "click");

  // Under 24,000 characters itself, but not with what the agent puts around it.
  await open();
  await type($("#kb-new-name"), "nearly");
  await pick("kb-new-from", "file");
  await choose({ name: "nearly.md", size: 23999, text: "y".repeat(23999) });
  await saving();
  assert.ok(said("#kb-new-result").startsWith("Saved nearly: 23,999 characters, shared with your own peers. This is over the 24,000"));
  assert.ok(!said("#kb-new-result").includes("context=nearly"), "no plan step gets it either");
  await fire($("#kb-new-cancel"), "click");

  // A link, personal: private once the topic is saved, through the panel's sharing route.
  await open();
  await type($("#kb-new-name"), "guide");
  await pick("kb-new-from", "link");
  await type($("#kb-new-link"), "example.com/guide");
  await saving();
  assert.equal(problem("kb-new-link"), "Link: Give the whole address, starting with https:// or http://.");
  assert.equal(document.activeElement, $("#kb-new-link"));
  await type($("#kb-new-link"), "https://example.com/guide");
  $("#kb-new-sharing-personal").checked = true;
  await fire($("#kb-new-sharing-personal"), "change");
  assert.deepEqual(scope(), ["private"], "Personal picks Private");
  await saving();
  assert.deepEqual(agent.sent.slice(-2).map(({ method, path: p, body }) => [method, p, body]), [
    ["POST", "/api/kb/guide/from", { link: "https://example.com/guide", replace: false }],
    ["PUT", "/api/scopes/topics/guide", { scope: "private", personal: true }],
  ]);
  assert.equal(said("#kb-new-result"), "Saved guide: 30 characters, private to you.");
  await fire($("#kb-new-cancel"), "click");

  // Personal, then Own peers again: the scope goes with the mark, though the topic has it already.
  await open();
  await type($("#kb-new-name"), "diary");
  await type(text(), "Diary");
  $("#kb-new-sharing-personal").checked = true;
  await fire($("#kb-new-sharing-personal"), "change");
  await pick("kb-new-sharing-scope", "own");
  await saving();
  assert.deepEqual(agent.sent.at(-1).body, { scope: "own", personal: true });
  assert.deepEqual([agent.topics.get("diary").sharing.scope, agent.topics.get("diary").sharing.personal], ["own", true]);
  await fire($("#kb-new-cancel"), "click");

  // Closed while it saves, the toast says it.
  await open();
  await type($("#kb-new-name"), "later");
  await type(text(), "Later");
  const done = fire($("#kb-new-form"), "submit");
  dialog.close();
  await done;
  assert.deepEqual(toasts, ["Saved topic later: 43 characters, shared with your own peers."]);
  console.log("ok: New topic saves what is written, a file and a link, with the size kept and its sharing");
}

async function refusalCases() {
  await start({ notes: "Old notes" });
  agent.topics.get("notes").sharing = { scope: "private", why: "chosen" };
  await sandbox.loadOps();

  // Nothing filled in: each field says what it needs, and the first has the focus.
  await open();
  await saving();
  assert.ok(problem("kb-new-name").startsWith("Name: Name the topic with letters"));
  assert.equal(problem("kb-new-text"), "Text: Write the topic's text.");
  assert.equal(document.activeElement, $("#kb-new-name"));
  assert.equal($("#kb-new-name").getAttribute("aria-invalid"), "true");
  await type($("#kb-new-name"), "owner-decisions");
  assert.ok(problem("kb-new-name").startsWith("Name: owner-decisions is kept for"));
  assert.deepEqual(agent.sent, [], "nothing was sent");

  // A name that exists: its own sharing shows, and it asks before replacing, on Cancel.
  await type($("#kb-new-name"), "notes");
  assert.equal(problem("kb-new-name"), "");
  assert.deepEqual(scope(), ["private"]);
  assert.equal(said("#kb-new-sharing-note"), "Topic notes exists: this is its sharing now.");
  await type(text(), "New notes");
  let done = saving();
  await answerConfirm(false);
  await done;
  assert.equal(said("#confirm-h"), "Replace the topic notes?");
  assert.ok(said("#confirm-body").includes("It has 9 characters now, and is private to you."), said("#confirm-body"));
  assert.deepEqual(agent.sent, [], "Cancel keeps the topic");
  assert.equal(text().value, "New notes", "and what was typed");
  done = saving();
  await settle();
  assert.equal(document.activeElement, $("#confirm-cancel"), "it can't be undone: Cancel has the focus");
  await answerConfirm(true);
  await done;
  assert.deepEqual(agent.sent.map(({ method, path: p, body }) => [method, p, body]),
    [["PUT", "/api/kb/notes", { text: "New notes", replace: true }]], "it keeps the sharing it had");
  assert.equal(said("#kb-new-result"), "Saved notes: 47 characters, private to you.");
  await fire($("#kb-new-cancel"), "click");

  // A name taken since the list was read: the agent's refusal shows by Name, and saving again asks.
  await open();
  await type($("#kb-new-name"), "plan");
  await type(text(), "The plan");
  agent.topics.set("plan", { text: "Another", sharing: { scope: "any", why: "chosen" } });
  await saving();
  assert.equal(problem("kb-new-name"), "Name: There is a topic plan already. Save again to replace it, or choose another name.");
  assert.equal(document.activeElement, $("#kb-new-name"));
  assert.equal(agent.topics.get("plan").text, "Another");
  done = saving();
  await answerConfirm(true);
  await done;
  assert.deepEqual([agent.topics.get("plan").text, agent.topics.get("plan").sharing.scope], [`${NOTE}The plan\n`, "any"]);
  await fire($("#kb-new-cancel"), "click");

  // A refused link shows by its field, as text, and keeps what was typed until it changes.
  await open();
  await type($("#kb-new-name"), "my-file");
  await pick("kb-new-from", "link");
  await type($("#kb-new-link"), "https://example.com/gone");
  agent.next.set("POST /api/kb/my-file/from", () => reply(400, { error: "The link can't be used: HTTP 404 <b>gone</b>", field: "link" }));
  await saving();
  assert.equal(problem("kb-new-link"), "Link: The link can't be used: HTTP 404 <b>gone</b>");
  assert.equal($("#kb-new-link-problem").children.length, 0, "inert text");
  assert.deepEqual([$("#kb-new-name").value, $("#kb-new-link").value], ["my-file", "https://example.com/gone"]);
  assert.equal(document.activeElement, $("#kb-new-link"));
  await type($("#kb-new-link"), "https://example.com/here");
  assert.equal(problem("kb-new-link"), "");
  // In place of a Microsoft 365 topic only another name helps: the refusal shows by Name.
  agent.next.set("POST /api/kb/my-file/from", () => reply(400, {
    error: "'my-file' comes from Microsoft 365, and the link's text would remove its origin and labels: save this under another name.",
    field: "origin",
  }));
  await saving();
  assert.ok(problem("kb-new-name").startsWith("Name: 'my-file' comes from Microsoft 365"), problem("kb-new-name"));
  assert.equal(problem("kb-new-link"), "");
  assert.equal(document.activeElement, $("#kb-new-name"));
  // Words that name no field show above the buttons.
  agent.next.set("POST /api/kb/my-file/from", () => reply(500, { error: "the disk is full" }));
  await saving();
  assert.equal(said("#kb-new-error"), "The disk is full");
  assert.equal($("#kb-new-error").getAttribute("role"), "alert");

  // Named peers needs a pick.
  await pick("kb-new-sharing-scope", "peers");
  await saving();
  assert.equal(said("#kb-new-sharing-error"), "Pick at least one peer or squad, or choose another scope.");
  const alice = $("#kb-new-sharing-peers").querySelector("input");
  assert.equal(document.activeElement, alice);
  alice.checked = true;
  await fire(alice, "input");
  await fire(alice, "change");
  assert.equal(said("#kb-new-sharing-error"), "");

  // Only the sharing fails: it says the topic was saved, and saves only the sharing again.
  agent.next.set("PUT /api/scopes/topics/my-file", () => reply(500, { error: "the profile is locked" }));
  await saving();
  assert.equal(said("#kb-new-sharing-error"),
    "Topic my-file was saved, but its sharing wasn't: it is shared with your own peers now. The profile is locked");
  assert.ok($("#kb-new-fields").hidden && !$("#kb-new-sharing").hidden);
  assert.equal(submit().textContent, "Save sharing");
  assert.ok(lines().includes("my-file"));
  await fire($("#kb-new-cancel"), "click");
  assert.ok(confirm.open, "the sharing picked isn't saved: closing asks");
  assert.equal(said("#confirm-h"), "Discard the sharing you picked?");
  await answerConfirm(false);
  await settle();
  agent.sent.length = 0;
  await saving();
  assert.deepEqual(agent.sent.map(({ method, path: p, body }) => [method, p, body]),
    [["PUT", "/api/scopes/topics/my-file", { scope: "peers", peers: ["alice"], squads: [] }]]);
  assert.ok(said("#kb-new-result").startsWith("Saved my-file: 29 characters, shared with your own peers, @alice."), said("#kb-new-result"));
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);

  // Typed and not saved: Escape asks. A save that fails once closed keeps what was typed.
  await open();
  await type($("#kb-new-name"), "draft");
  await type(text(), "A draft");
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(said("#confirm-h"), "Discard this topic?");
  await answerConfirm(false);
  await settle();
  assert.ok(dialog.open);
  agent.next.set("PUT /api/kb/draft", () => reply(400, { error: "The guide's fix is 'reboot', which isn't a known check.", field: "fix" }));
  done = fire($("#kb-new-form"), "submit");
  dialog.close();
  await done;
  assert.deepEqual(toasts, ["error: Topic draft wasn't saved: The guide's fix is 'reboot', which isn't a known check."]);
  await open();
  assert.deepEqual([$("#kb-new-name").value, text().value], ["draft", "A draft"]);
  assert.equal(problem("kb-new-text"), "Text: The guide's fix is 'reboot', which isn't a known check.");
  console.log("ok: New topic asks before it replaces, shows a refusal by its field and says when only the sharing failed");
}

async function filterCases() {
  const filter = $("#kb-filter");
  const status = () => said("#kb-filter-status");
  /// Types `words` in the filter; `pause` ends the wait after it.
  const pause = async () => {
    const runs = [...waits.values()];
    waits.clear();
    for (const run of runs) run();
    await settle();
  };

  await start({});
  assert.ok($("#kb-filter-box").hidden, "nothing to filter yet");
  await start({ api: "How the service answers", deploy: "Ship the service on Friday", style: "Tabs" });
  assert.ok(!$("#kb-filter-box").hidden);

  // The words are looked for once the owner pauses, by the agent, in names and texts.
  await type(filter, "serv");
  await type(filter, " service friday ");
  assert.deepEqual(agent.sent, [], "not at every key");
  await pause();
  assert.deepEqual(agent.sent.map((r) => r.path), ["/api/kb?q=service%20friday"]);
  assert.deepEqual(lines(), ["deploy"]);
  assert.equal(status(), '1 of 3 topics has all the words "service friday".');
  assert.equal(said("#kb-count"), "3", "the panel still counts them all");

  // The list refreshes: the words and the focus stay, and what changed is looked at again.
  agent.topics.set("rollback", { text: "Undo the service on Friday", sharing: { scope: "own" } });
  await sandbox.loadOps();
  await settle();
  assert.equal(filter.value, " service friday ");
  assert.equal(document.activeElement, filter);
  assert.deepEqual(lines(), ["deploy", "rollback"]);

  // An answer that comes after a newer search's is dropped.
  let late;
  agent.next.set("GET /api/kb", () => new Promise((resolve) => { late = resolve; }));
  await type(filter, "tabs");
  await pause();
  await type(filter, "answers");
  await pause();
  assert.deepEqual(lines(), ["api"]);
  late(reply(200, { knowledge: listed(["style"]) }));
  await settle();
  assert.deepEqual(lines(), ["api"], "the older answer changes nothing");
  assert.equal(status(), '1 of 4 topics has all the words "answers".');

  // Nothing matches: the list and the status say so.
  await type(filter, "<b>nowhere</b>");
  await pause();
  assert.deepEqual(lines(), []);
  assert.equal(status(), 'No topic has all the words "<b>nowhere</b>".');
  assert.equal($("#kb-filter-status").children.length, 0, "inert text");
  assert.equal(said("#kb-list"), "No topic has all the filter's words. Clear the filter to see them all.");

  // It fails: every topic shows, it says why, and it can be tried again.
  agent.next.set("GET /api/kb", () => reply(500, { error: "the topics can't be read" }));
  await type(filter, "tabs");
  await pause();
  assert.equal(lines().length, 4);
  assert.equal(said("#kb-filter-error"), "The filter didn't work, so every topic shows: the topics can't be read");
  assert.ok(!$("#kb-filter-again").hidden);
  $("#kb-filter-retry").focus();
  await fire($("#kb-filter-retry"), "click");
  assert.deepEqual(lines(), ["style"]);
  assert.equal(said("#kb-filter-error"), "");
  assert.ok($("#kb-filter-again").hidden);
  assert.equal(document.activeElement, filter);

  // Cleared, every topic shows at once, even with a search still on its way.
  agent.next.set("GET /api/kb", () => new Promise((resolve) => { late = resolve; }));
  await type(filter, "service");
  await pause();
  await type(filter, "");
  assert.equal(lines().length, 4);
  assert.equal(status(), "");
  late(reply(200, { knowledge: listed(["api"]) }));
  await settle();
  assert.equal(lines().length, 4);
  console.log("ok: the Knowledge list's filter keeps its words, drops late answers and says when nothing matches");
}

const cases = { topic: topicCases, refusals: refusalCases, filter: filterCases };
const wanted = process.argv[2] ? [process.argv[2]] : Object.keys(cases);
(async () => {
  for (const name of wanted) {
    assert.ok(cases[name], `no cases named ${name}`);
    await cases[name]();
  }
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
