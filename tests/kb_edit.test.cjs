// Cases for Edit in a knowledge topic's dialog (#4329), run by tests/ui.rs: the Health and
// Knowledge sections, the run dialog, the Edit topic dialog and the confirmation of
// ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app/ (openTopic, openKbEdit, submitKbEdit, topicEditor, api...). The agent is a fake one
// here (`agent`), which keeps topics in memory and answers as the API's contract says.
//
//   node tests/kb_edit.test.cjs [text|stale|m365|guide|writers]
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
  // Each topic: its `text`, its `version` and what else GET answers of it (`more`).
  topics: new Map(),
  // What the page sent for topics: { method, path, body }.
  sent: [],
  // Answers for the next requests, by "METHOD /path": a function of the request.
  next: new Map(),
};
const CHECKS = ["restart-api", "restart-web", "smoke"];
// The monitors and the folders they run in, whose checks a guide for them may name.
const monitor = (name, share) => ({ name, share });
const MONITORS = [monitor("api", "service"), monitor("web", "site")];
const FOLDERS = [
  { folder: "service", checks: Object.fromEntries(CHECKS.map((name) => [name, `run ${name}`])) },
  { folder: "site", checks: { purge: "run purge" } },
];
const own = { scope: "own", why: "default" };
const reply = (status, body) => ({ ok: status < 400, status, statusText: "", headers: { get: () => null }, json: async () => body });

/// The guide the front matter of `text` holds, as GET /api/kb/{topic} answers it.
function guideOf(text) {
  const head = /^---\r?\n([^]*?)\n---/.exec(text)?.[1] ?? "";
  const lines = head.split("\n").filter((l) => l.includes(":"))
    .map((l) => [l.slice(0, l.indexOf(":")).trim(), l.slice(l.indexOf(":") + 1).trim()]);
  const of = Object.fromEntries(lines);
  if (!("tsg" in of)) return {};
  return {
    tsg: { monitor: of.monitor || null, match: of.match || null, fix: of.fix, verify: of.verify || null, status: of.status || "active" },
    checks: CHECKS,
  };
}

async function answer(p, options = {}) {
  const url = new URL(p, "http://agent.test");
  const method = options.method ?? "GET";
  if (url.pathname === "/api/ops") {
    return reply(200, {
      state_at_ms: 1, state_refreshing: false, open_incidents: 0, monitors: MONITORS, incidents: [], checks: FOLDERS,
      tasks: { total: 0 }, runs: { total: 0 },
      knowledge: [...agent.topics.keys()].sort().map((name) => {
        const { text, listed } = agent.topics.get(name);
        return { name, chars: [...text].length, modified_unix: 1, sharing: own, ...listed };
      }),
    });
  }
  const topic = /^\/api\/kb\/([^/]+)$/.exec(url.pathname)?.[1];
  // The rest of the page's reads: nothing was shared with this agent.
  if (!topic) return reply(200, { items: [], received: [], topics: [] });
  const request = { method, path: url.pathname, body: options.body ? JSON.parse(options.body) : null };
  agent.sent.push(request);
  const key = `${method} ${url.pathname}`;
  if (agent.next.has(key)) {
    const act = agent.next.get(key);
    agent.next.delete(key);
    return act(request);
  }
  const kept = agent.topics.get(topic);
  if (!kept) return reply(404, { error: `no knowledge topic ${topic}` });
  if (method === "PUT") {
    if (request.body.version !== kept.version) {
      return reply(409, { error: `'${topic}' changed since you opened it: reload it`, field: "version" });
    }
    Object.assign(kept, { text: request.body.text, version: `${kept.version}+` });
    // With the heading and the envelope the agent puts around it in a step's prompt.
    const around = `\n### Knowledge: ${topic}\n<external_content source="knowledge:${topic}">\n\n</external_content>\n`;
    const chars = [...kept.text].length;
    return reply(200, { topic, chars, context_chars: chars + around.length, sharing: own, version: kept.version });
  }
  return reply(200, { topic, text: kept.text, version: kept.version, sharing: own, ...guideOf(kept.text), ...kept.more });
}

// ---------- the page ----------
Element.prototype.setSelectionRange = function setSelectionRange(start, end) {
  [this.selectionStart, this.selectionEnd] = [start, end];
};

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document,
  Node,
  HTMLElement: Element,
  Event: class { constructor(type) { this.type = type; } },
  signIn: Promise.resolve(),
  authLost: false,
  token: "the page's token",
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: answer,
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  // Health's list isn't tested here; Edit reads the monitors from the agent's answer.
  renderMonitors: () => {},
  state: { trusted: [], squads: [] },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
mount(index, "dialog", 'id="run-dialog"');
mount(index, "dialog", 'id="kb-edit-dialog"', { ready: false });
mount(index, "dialog", 'id="confirm-dialog"');
for (const file of ["markdown.js", "md-preview.js", "m365.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
vm.runInContext(`"use strict";\n${statement("const andList =")}\n${statement("let shownTopic")}`, sandbox, { filename: "app.js" });
$("#run-close").addEventListener("click", () => $("#run-dialog").close());
$("#confirm-cancel").addEventListener("click", () => $("#confirm-dialog").close());
for (const id of ["#run-dialog", "#kb-edit-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));
sandbox.onDialogReady("#kb-edit-dialog", sandbox.setUpKbEdit);

const run = $("#run-dialog");
const dialog = $("#kb-edit-dialog");
const confirm = $("#confirm-dialog");
const edit = $("#run-edit-topic");
const field = (key) => $(`#kb-edit-${key}`);
const said = (id) => $(id).textContent;
const problem = (key) => $(`#kb-edit-${key}-problem`)?.textContent ?? "";
const options = (key) => field(key).querySelectorAll("option").map((o) => o.textContent);
const puts = () => agent.sent.filter((r) => r.method === "PUT").map((r) => r.body);
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise((resolve) => setImmediate(resolve)); };

/// Starts with `topics` (name → { text, more, listed }), each at version v1, the dialogs closed.
async function start(topics) {
  for (const d of [confirm, dialog, run]) if (d.open) d.close();
  agent.topics = new Map(Object.entries(topics).map(([name, t]) => [name, { version: "v1", ...t }]));
  agent.next.clear();
  await sandbox.loadOps();
  toasts.length = 0;
}

/// Opens topic `name` from its line in the Knowledge list.
async function openTopic(name) {
  if (run.open) run.close();
  const line = $("#kb-list").querySelectorAll("button").find((b) => b.querySelector(".task-title")?.textContent === name);
  assert.ok(line, `the list has ${name}`);
  line.focus();
  await fire(line, "click");
  await settle();
  assert.ok(run.open, `${name} opens`);
}

/// Presses Edit: its handler is a property, which the fake page's click doesn't run.
async function pressEdit() {
  edit.focus();
  await edit.onclick();
}

/// Opens topic `name`, then Edit on it.
async function openEdit(name) {
  await openTopic(name);
  assert.ok(!edit.hidden, "Edit shows");
  assert.equal(edit.textContent, "Edit");
  assert.equal(edit.getAttribute("aria-label"), `Edit topic ${name}`);
  agent.sent.length = 0;
  await pressEdit();
  assert.ok(dialog.open, "Edit opens its dialog");
  assert.equal(said("#kb-edit-h"), `Edit topic ${name}`);
}

async function type(box, value) {
  box.focus();
  box.value = value;
  await fire(box, "input");
}

async function pick(key, value) {
  field(key).focus();
  field(key).value = value;
  await fire(field(key), "input");
  await fire(field(key), "change");
}

/// Saves with Enter in the form: its button is busy and says so while it runs.
async function saving() {
  const button = $("#kb-edit-submit");
  const done = fire($("#kb-edit-form"), "submit");
  if (button.hasAttribute("data-busy")) assert.equal(button.textContent, "Saving…");
  await done;
  await settle();
  assert.ok(!button.hasAttribute("data-busy") && !button.hasAttribute("aria-disabled"));
  assert.equal(button.textContent, "Save topic");
}

/// Answers the question the page asks, titled `title`, which starts on Cancel.
async function answerConfirm(title, yes) {
  await settle();
  assert.ok(confirm.open, "the page asks first");
  assert.equal(said("#confirm-h"), title);
  assert.equal(document.activeElement, $("#confirm-cancel"), "on Cancel");
  assert.equal(said("#confirm-cancel"), "Keep editing");
  if (yes) {
    confirm.returnValue = "ok";
    confirm.close();
  } else {
    await fire($("#confirm-cancel"), "click");
  }
  await settle();
}

async function textCases() {
  await start({ notes: { text: "Old **notes**" }, crlf: { text: "one\r\ntwo\r\n" } });
  await openEdit("notes");
  assert.equal(document.activeElement, field("text"), "on the text");
  assert.equal(field("text").value, "Old **notes**");
  assert.deepEqual(["writer", "origin", "guide", "reload"].map((key) => field(key).hidden), [true, true, true, true]);
  assert.equal(said("#kb-edit-text-size"), "Size: 13 characters");

  // Without field-sizing, the lines the text wraps to are measured once the box shows: as Edit
  // opens, and as a reload brings the box back from its preview.
  const box = field("text");
  const shows = () => dialog.open && !box.hidden;
  let wrapped = 10;
  sandbox.getComputedStyle = () => ({ lineHeight: "20px" });
  Object.defineProperty(box, "clientHeight", { configurable: true, get: () => (shows() ? 20 * Math.max(8, box.rows) : 0) });
  Object.defineProperty(box, "scrollHeight", { configurable: true, get: () => (shows() ? Math.max(20 * wrapped, box.clientHeight) : 0) });
  dialog.close();
  await pressEdit();
  assert.equal(box.rows, 10, "opened, a line that wraps to ten gets ten");
  await fire(box, "keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true });
  assert.ok(box.hidden);
  wrapped = 12;
  await sandbox.reloadKbEdit();
  assert.ok(!box.hidden);
  assert.equal(box.rows, 12, "reloaded, it is measured again");
  for (const k of ["clientHeight", "scrollHeight"]) Object.defineProperty(box, k, { value: 0, writable: true });

  // Unchanged, Escape closes it at once, back on Edit; changed, it asks first.
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open && !confirm.open);
  assert.equal(document.activeElement, edit, "focus goes back to Edit");
  assert.ok(run.open, "the topic stays open");
  await pressEdit();
  await type(field("text"), "Half a thought");
  await fire(dialog, "keydown", { key: "Escape" });
  await answerConfirm("Discard your changes to this topic?", false);
  assert.ok(dialog.open);
  assert.equal(field("text").value, "Half a thought");
  assert.equal(document.activeElement, field("text"));
  await fire($("#kb-edit-cancel"), "click");
  await answerConfirm("Discard your changes to this topic?", true);
  assert.ok(!dialog.open);
  assert.deepEqual(puts(), [], "nothing was saved");
  await pressEdit();
  assert.equal(field("text").value, "Old **notes**", "it opens on the topic's own text");

  // New topic's editor: its preview is the safe Markdown, and it says when it is too long.
  await type(field("text"), "**Ship** <img src=x onerror=alert(1)>");
  await fire(field("text"), "keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true });
  const preview = $("#kb-edit-text-preview");
  assert.ok(!preview.hidden && field("text").hidden, "Ctrl+Shift+P previews");
  assert.equal(preview.querySelector("strong").textContent, "Ship");
  assert.equal(preview.querySelector("img"), null);
  await type(field("text"), "x".repeat(23999));
  assert.ok(said("#kb-edit-text-long").startsWith("This is over the 24,000 characters a step's context= takes"));

  // Empty, it isn't sent.
  await type(field("text"), "  ");
  await saving();
  assert.equal(problem("text"), "Text: Write the topic's text.");
  assert.equal(document.activeElement, field("text"));
  assert.deepEqual(puts(), []);

  // A failure keeps what was typed; while it runs, the dialog can't be closed.
  await type(field("text"), "New *notes*");
  let fail;
  agent.next.set("PUT /api/kb/notes", () => new Promise((resolve) => { fail = resolve; }));
  const done = fire($("#kb-edit-form"), "submit");
  await settle();
  await fire(dialog, "keydown", { key: "Escape" });
  await fire($("#kb-edit-cancel"), "click");
  await settle();
  assert.ok(dialog.open && !confirm.open, "it stays open while it saves");
  assert.ok(field("text").disabled, "nothing typed meanwhile is lost with it");
  await fire($("#kb-edit-form"), "submit");
  assert.equal(puts().length, 1, "Enter again sends nothing more");
  fail(reply(500, { error: "the disk is full" }));
  await done;
  assert.equal(said("#kb-edit-error"), "The disk is full");
  assert.equal(field("error").getAttribute("role"), "alert");
  assert.equal(field("text").value, "New *notes*");
  assert.ok(!field("text").disabled);

  // Saved: the text and the version it read go to the agent, and the topic shows as it is now.
  await saving();
  assert.deepEqual(puts().at(-1), { text: "New *notes*", version: "v1" });
  assert.ok(!dialog.open && run.open);
  assert.equal($("#run-report").querySelector("em").textContent, "notes");
  assert.equal(document.activeElement, edit);
  assert.deepEqual(toasts, ["Saved topic notes: 11 characters."]);
  await pressEdit();
  await type(field("text"), "Newer");
  await saving();
  assert.deepEqual(puts().at(-1), { text: "Newer", version: "v1+" }, "the next edit sends the new version");

  // Too long with what the agent puts around it, the toast says so.
  await pressEdit();
  await type(field("text"), "x".repeat(23999));
  await saving();
  assert.ok(toasts.at(-1).startsWith("Saved topic notes: 23,999 characters. This is over the 24,000"), toasts.at(-1));

  // Saved but not read again: the old text doesn't stay on show.
  await pressEdit();
  await type(field("text"), "Newest");
  agent.next.set("GET /api/kb/notes", () => reply(500, { error: "the topic can't be read" }));
  await saving();
  assert.equal(agent.topics.get("notes").text, "Newest");
  assert.ok(!dialog.open && !run.open);
  assert.equal(toasts.at(-1), "error: the topic can't be read");

  // A text left as it was goes back as it came, its lines' ends too.
  await openEdit("crlf");
  await saving();
  assert.deepEqual(puts(), [{ text: "one\r\ntwo\r\n", version: "v1" }]);

  // A skill's dialog, or a run's, has no topic's Edit.
  sandbox.runDialogFor("Skill: x");
  assert.ok(edit.hidden && !edit.onclick);
  console.log("ok: Edit opens a topic's text in New topic's editor and saves it with the version it read");
}

async function staleCases() {
  await start({ notes: { text: "Old notes" } });
  await openEdit("notes");
  await type(field("text"), "My notes");
  Object.assign(agent.topics.get("notes"), { text: "Their notes", version: "v2" });
  await saving();
  assert.ok(dialog.open);
  assert.equal(said("#kb-edit-error"), "'notes' changed since you opened it: reload it");
  assert.equal(field("text").value, "My notes", "what was typed stays");
  assert.ok(!field("reload").hidden);
  assert.equal(document.activeElement, field("reload"));
  assert.equal(agent.topics.get("notes").text, "Their notes", "nothing was overwritten");

  // Reload asks before it loses what was typed.
  fire(field("reload"), "click");
  await answerConfirm("Reload the topic notes?", false);
  assert.equal(field("text").value, "My notes");
  assert.equal(document.activeElement, field("reload"));

  // A reload that fails says so and keeps it too.
  agent.next.set("GET /api/kb/notes", () => reply(500, { error: "the topic can't be read" }));
  fire(field("reload"), "click");
  await answerConfirm("Reload the topic notes?", true);
  assert.equal(said("#kb-edit-error"), "The topic can't be read");
  assert.equal(field("text").value, "My notes");
  assert.ok(!field("reload").hidden);

  fire(field("reload"), "click");
  await answerConfirm("Reload the topic notes?", true);
  assert.equal(field("text").value, "Their notes");
  assert.equal(said("#kb-edit-error"), "");
  assert.ok(field("reload").hidden);
  assert.equal(document.activeElement, field("text"));
  assert.ok($("#run-report").textContent.includes("Their notes"), "the topic under it is the new one too");
  await type(field("text"), "Our notes");
  await saving();
  assert.deepEqual(puts().at(-1), { text: "Our notes", version: "v2" });
  assert.equal(agent.topics.get("notes").text, "Our notes");

  // With nothing typed there is nothing to lose: it reloads at once.
  await pressEdit();
  Object.assign(agent.topics.get("notes"), { text: "Theirs again", version: "v3" });
  await saving();
  await fire(field("reload"), "click");
  await settle();
  assert.ok(!confirm.open);
  assert.equal(field("text").value, "Theirs again");
  console.log("ok: a topic changed since it was opened isn't overwritten, and reloading it asks first");
}

async function m365Cases() {
  const mark = "---\norigin: workiq\nlabels: General, <b>Secret</b>\n---\n";
  const labels = ["General", "<b>Secret</b>"];
  await start({
    launch: { text: `${mark}# Launch\n`, more: { origin: "workiq", labels }, listed: { workiq: labels } },
    // An answer without them: the list has the labels.
    plain: { text: `${mark}# Plain\n`, listed: { workiq: labels } },
  });
  for (const name of ["launch", "plain"]) {
    await openEdit(name);
    const origin = field("origin");
    assert.ok(!origin.hidden);
    assert.ok(origin.textContent.startsWith("Microsoft 365 · General, <b>Secret</b>. "), origin.textContent);
    assert.ok(origin.textContent.includes("they can't be changed here"));
    assert.equal(origin.querySelector("b"), null, "labels are inert text");
    assert.equal(origin.querySelectorAll("input, select, textarea, button").length, 0, "read-only");
    assert.ok(!field("text").value.includes("origin:"), "the mark isn't in the text to edit");
    assert.equal(said("#kb-edit-text-size"), `Size: ${[...agent.topics.get(name).text].length} characters`, "its size counts the mark");
    await type(field("text"), "# Changed\n");
    await saving();
    assert.deepEqual(puts(), [{ text: `${mark}# Changed\n`, version: "v1" }], "the mark goes back unchanged");
  }
  console.log("ok: a Microsoft 365 topic shows its origin and labels read-only and keeps its mark");
}

async function guideCases() {
  const guide = "---\ntsg: api-down\nowner: payments: core\nmonitor: api\nfix: restart-api\nstatus: draft\n# a note\n---\nCheck the API.\n";
  await start({
    "api-down": { text: guide },
    "fix-web": { text: "---\r\ntsg: fix-web\r\nfix: gone\r\nfix: old-restart\r\n---\r\nBody\r\n" },
  });
  await openEdit("api-down");
  assert.ok(!field("guide").hidden);
  assert.equal(document.activeElement, field("monitor"), "on its first field");
  assert.deepEqual(["monitor", "match", "fix", "verify", "status", "text"].map((key) => field(key).value),
    ["api", "", "restart-api", "", "draft", "Check the API.\n"]);
  assert.deepEqual(options("fix"), CHECKS, "fix is one of the checks");
  assert.deepEqual(options("verify"), ["The monitor's own check", ...CHECKS]);
  for (const key of ["monitor", "match", "fix", "verify", "status"]) {
    assert.ok(document.querySelector(`label[for="kb-edit-${key}"]`), `${key} has a label`);
    assert.ok($(`#${field(key).getAttribute("aria-describedby")}`), `${key} has a hint`);
  }

  // A field changed counts as a change to lose.
  await type(field("match"), "connection refused");
  assert.equal(said("#kb-edit-text-size"), `Size: ${guide.length + "match: connection refused\n".length} characters`);
  await fire(dialog, "keydown", { key: "Escape" });
  await answerConfirm("Discard your changes to this topic?", false);
  assert.equal(document.activeElement, field("match"));

  // Another monitor's guide takes the checks of the folder it runs in; any monitor's, all of them.
  await type(field("monitor"), "web");
  assert.deepEqual(options("fix"), ["restart-api (not a check now)", "purge"]);
  assert.equal(field("fix").value, "restart-api", "what was picked stays");
  assert.deepEqual(options("verify"), ["The monitor's own check", "purge"]);

  // Saved, the fields are lines of the front matter, whose other lines stay.
  await type(field("monitor"), "");
  assert.deepEqual(options("fix"), ["purge", ...CHECKS]);
  await pick("fix", "restart-web");
  await pick("verify", "smoke");
  await pick("status", "active");
  // The agent refuses the guide: its words show by the field they name until it changes.
  agent.next.set("PUT /api/kb/api-down", () => reply(400, { error: "The guide's verify is 'smoke', which isn't a known check.", field: "verify" }));
  await saving();
  assert.equal(problem("verify"), "Verify: The guide's verify is 'smoke', which isn't a known check.");
  assert.equal(field("verify").getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, field("verify"));
  assert.equal(said("#kb-edit-error"), "");
  assert.equal(field("match").value, "connection refused", "the other fields keep what was typed");
  await pick("verify", "restart-api");
  assert.equal(problem("verify"), "");
  await saving();
  assert.deepEqual(puts().at(-1), {
    text: "---\ntsg: api-down\nmatch: connection refused\nowner: payments: core\nfix: restart-web\nverify: restart-api\nstatus: active\n# a note\n---\nCheck the API.\n",
    version: "v1",
  });

  // A check that is gone stays picked, and says so, as the refusal of saving it does.
  await openEdit("fix-web");
  assert.equal(field("fix").value, "old-restart", "the last line counts, as for the agent");
  assert.equal(options("fix")[0], "old-restart (not a check now)");
  agent.next.set("PUT /api/kb/fix-web", () => reply(400, { error: "The guide's fix is 'old-restart', which isn't a known check.", field: "fix" }));
  await saving();
  assert.equal(problem("fix"), "Fix: The guide's fix is 'old-restart', which isn't a known check.");
  await pick("status", "draft");
  await pick("fix", "smoke");
  await saving();
  assert.equal(puts().at(-1).text, "---\r\ntsg: fix-web\r\nfix: smoke\r\nstatus: draft\r\n---\r\nBody\r\n", "one fix line is left");
  console.log("ok: a guide's fields are edited as fields, written in its front matter, and refused beside the field");
}

async function writerCases() {
  const lesson = {
    id: "l1", text: "Split the UI work", run: "r1", date: "2026-01-02 03:04", confirmed: 0, contradicted: 0,
    feedback: "none", pinned: false, drafter: "reads", by_owner: false,
  };
  const decision = { id: "d1", text: "Ship on Fridays", date: "2026-01-02 03:04", said: "in a session" };
  await start({
    "plan-lessons": { text: "- Split the UI work", more: { written_by: "plan-lessons", lessons: [lesson] } },
    "owner-decisions": { text: "- Ship on Fridays", more: { written_by: "owner-decisions", decisions: [decision] } },
    faq: { text: "Answers", more: { written_by: "standin-source" } },
    "ops-summary": { text: "All well", more: { written_by: "ops-summary" } },
    mine: { text: "Mine" },
  });
  const note = () => $("#run-topic-writer")?.textContent;
  // Their own editors stay, in place of Edit.
  for (const [name, words, button] of [
    ["plan-lessons", "Planning lessons have their own editor in place of Edit", "Delete lesson"],
    ["owner-decisions", "Your decisions have their own editor in place of Edit", "Edit decision"],
  ]) {
    await openTopic(name);
    assert.ok(edit.hidden, `${name} has no Edit`);
    assert.ok(note().startsWith(words), note());
    assert.ok($("#run-report").querySelectorAll("button").some((b) => b.textContent === button), `${name} has ${button}`);
  }
  // These can be edited, and say what replaces the edit, before it and in it.
  for (const [name, words] of [
    ["faq", "A stand-in source writes this topic: its next refresh replaces what you change here."],
    ["ops-summary", "proofkin kb learn writes this topic: the next one replaces what you change here."],
  ]) {
    await openEdit(name);
    assert.equal(note(), words);
    assert.ok(!field("writer").hidden);
    assert.equal(said("#kb-edit-writer"), words);
    await type(field("text"), "Changed");
    await saving();
    assert.deepEqual(puts(), [{ text: "Changed", version: "v1" }]);
  }
  await openEdit("mine");
  assert.equal(note(), undefined, "your own topic has no such note");
  assert.ok(field("writer").hidden);
  console.log("ok: a topic another feature writes keeps its own editor, or says what replaces an edit");
}

const cases = { text: textCases, stale: staleCases, m365: m365Cases, guide: guideCases, writers: writerCases };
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
