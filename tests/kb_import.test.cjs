// Cases for the Import from Microsoft 365 dialog's sizes and the knowledge list's "cut", run
// by tests/ui.rs against a web UI whose Work IQ finds two General files: a long one first
// (3,000 characters) and a short one. The Knowledge section, the import dialog and the run
// dialog of ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code
// from ui/app.js (openKbImport, submitKbImport, loadOps, openTopic, the Sharing box, api...) and
// the wiring it does when the page starts, calling the real endpoints. An import takes no
// sharing: an imported topic's is changed in its Sharing box, with the picker New topic has.
//
//   node tests/kb_import.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: kb_import.test.cjs BASE_URL TOKEN");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const code = [statement("let kbImported"), statement("const KB_IMPORT_FIELDS ="), statement("const andList ="), statement("let shownTopic")];
code.push(slice('$("#kb-import-btn").addEventListener', 'onDialogReady("#pr-dialog"'));

const toasts = [];
/// What the page sent to change anything, in order: [method, path, body].
const sent = [];
const sandbox = Object.assign(loadApp({}), {
  document,
  Node,
  HTMLElement: Element,
  signIn: Promise.resolve(),
  authLost: false,
  token,
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: (p, options) => {
    if (options?.body) sent.push([options.method, p, JSON.parse(options.body)]);
    return fetch(base + p, options);
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { trusted: [{ name: "alice" }, { name: "bob" }], squads: [{ name: "devboxes", members: [] }] },
  // How the page shows a topic's text is Edit / Preview's concern (md_preview.test.cjs).
  markdownShown: { topic: (text) => sandbox.el("div", { class: "md", text }) },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
mount(index, "dialog", 'id="kb-import-dialog"');
mount(index, "dialog", 'id="run-dialog"');
// The fake page has no form reset: the browser's sets each field back to its value in the page.
$("#kb-import-form").reset = function reset() {
  for (const field of this.querySelectorAll("input, textarea")) {
    delete field._value;
    delete field._checked;
  }
};
for (const file of ["plan-text.js", "m365.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
vm.runInContext(`"use strict";\n${code.join("\n")}`, sandbox, { filename: "app.js" });
const page = vm.runInContext("({ loadOps })", sandbox);
sandbox.guardDialog($("#kb-import-dialog"));

const dialog = $("#kb-import-dialog");
const error = $("#kb-import-error");
const result = $("#kb-import-result");
const chars = $("#kb-import-chars");
const results = $("#kb-import-results");
const submit = $("#kb-import-submit");
const lines = () => $("#kb-list").querySelectorAll("button");
const line = (name) => lines().find((b) => b.querySelector(".task-title")?.textContent === name);
/// What a line's button says beyond what it shows, which names it: its description.
const about = (button) => $(`#${button.getAttribute("aria-describedby")}`).textContent;

async function raw(method, p) {
  const res = await fetch(base + p, { method, headers: { Authorization: `Bearer ${token}` } });
  return { status: res.status, body: await res.json() };
}

/// Opens the dialog from the Knowledge section's button and fills it in: the topic, what to
/// look for, and the sizes (`null`: as the dialog has them).
async function fill(topic, keep, most) {
  await fire($("#kb-import-btn"), "click");
  assert.ok(dialog.open, "Import opens the dialog");
  assert.equal(document.activeElement, $("#kb-import-topic"));
  for (const [input, value] of [[$("#kb-import-topic"), topic], [$("#kb-import-query"), "the launch"],
    [chars, keep], [results, most]]) {
    if (value === null) continue;
    input.value = value;
    await fire(input, "input");
  }
}

/// Submits the dialog; the request's button is busy (aria-disabled, #2670) and says so while it runs.
async function importing() {
  const done = fire($("#kb-import-form"), "submit");
  assert.ok(!submit.disabled, "never disabled: it keeps its focus");
  if (submit.getAttribute("aria-disabled") === "true") assert.equal(submit.textContent, "Importing…");
  await done;
  assert.ok(!submit.disabled && !submit.hasAttribute("aria-disabled"));
  assert.equal(submit.textContent, "Import topic");
}

/// Submits a size the dialog refuses: it says so inline, marks the field and focuses it,
/// and imports nothing; typing again clears the mark.
async function refused(input, says) {
  await importing();
  assert.equal(error.textContent, says);
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, input);
  assert.equal((await raw("GET", "/api/kb/cut-one")).status, 404, "nothing was imported");
  await fire(input, "input");
  assert.equal(input.getAttribute("aria-invalid"), null);
}

/// Gives the imported topic `name` a Named peers scope in its Sharing box: the compact row, the
/// filter, and what is sent.
async function shareImported(name) {
  await fire(line(name), "click");
  const box = $("#run-sharing");
  assert.ok($("#run-dialog").open && !box.hidden, `${name} opens with its sharing`);
  const row = box.querySelector(".sharing-row");
  const radios = row.querySelectorAll('input[name="run-sharing-scope"]');
  assert.deepEqual(radios.map((r) => r.value), ["private", "own", "peers", "any"]);
  assert.ok(row.contains($("#run-sharing-personal")), "Personal sits with the scopes");
  assert.deepEqual(radios.filter((r) => r.checked).map((r) => r.value), [(await raw("GET", `/api/scopes/topics/${name}`)).body.sharing.scope]);
  const change = async (input) => {
    input.checked = true;
    await fire(input, "change");
  };
  for (const r of radios) r.checked = false;
  await change(radios.find((r) => r.value === "peers"));
  const picks = () => box.querySelectorAll(".sharing-picks label").filter((l) => !l.hidden);
  await change(picks().find((l) => l.textContent === "@bob").querySelector("input"));
  $("#run-sharing-filter").value = "ali";
  await fire($("#run-sharing-filter"), "input");
  assert.deepEqual(picks().map((l) => l.textContent), ["@alice", "@bob"], "the match, and what is picked");
  sent.length = 0;
  await fire(box.querySelector("form"), "submit");
  assert.equal($("#run-sharing-error").textContent, "");
  assert.deepEqual(sent, [["PUT", `/api/scopes/topics/${name}`, { scope: "peers", peers: ["bob"], squads: [] }]]);
  assert.equal(line(name).querySelector(".sharing-badge").textContent, "Named peers");
  $("#run-dialog").close();
}

async function run() {
  await page.loadOps({ refresh: true });
  assert.equal(lines().length, 0);

  // The sizes sit under Where to look, labelled above, with their hints below.
  assert.equal(chars.value, "16000");
  assert.equal(chars.getAttribute("type"), "number");
  assert.equal(chars.getAttribute("aria-describedby"), "kb-import-chars-hint");
  assert.ok($("#kb-import-chars-hint").textContent.startsWith("From 1,000 to 64,000 (16,000 by default)."));
  assert.equal(results.value, "");
  assert.equal(results.getAttribute("placeholder"), "All");

  // Out-of-range sizes are refused before anything is asked of Microsoft 365.
  await fill("cut-one", "500", null);
  await refused(chars, "Keep from 1,000 to 64,000 characters (16,000 by default).");
  chars.value = "64001";
  await refused(chars, "Keep from 1,000 to 64,000 characters (16,000 by default).");
  chars.value = "1000";
  results.value = "0";
  await refused(results, "Ask for at least 1 result, or leave it empty to keep all that fit.");
  results.value = "";

  // Keeping 1,000 characters cuts the long result and leaves the short one out: the dialog
  // says where and about how much wasn't kept, and the list shows "cut" next to the size.
  await importing();
  assert.equal(error.textContent, "");
  assert.deepEqual(sent, [["POST", "/api/kb/import/workiq",
    { topic: "cut-one", query: "the launch", from: "all", replace: false, max_chars: 1000, max_results: null }]],
  "only the import is sent: it chooses no sharing");
  const said = result.textContent;
  assert.ok(said.startsWith("Imported cut-one: 1 result kept"), said);
  const cut = "Cut at 1,000 characters: the first result stops at \"[… cut here]\", and 1 more result was left out. "
    + "About 2,000 more characters were not kept. Import again keeping more characters (up to 64,000), or asking for fewer results.";
  assert.ok(said.endsWith(`Plan steps use it with context=cut-one. ${cut}`), said);
  assert.equal($("#kb-import-cancel").textContent, "Close");
  const topic = (await raw("GET", "/api/kb/cut-one")).body;
  assert.ok(topic.text.trimEnd().endsWith(`[${cut.slice(0, cut.indexOf(" Import again"))}]`), topic.text);
  const shown = line("cut-one");
  assert.ok(shown, "the list redraws with the topic");
  const badge = shown.querySelector(".badge.cut");
  assert.ok(badge, "the list says it was cut");
  assert.equal(badge.textContent, "cut");
  assert.ok(badge.getAttribute("title").startsWith("Cut at import to stay within the size kept"));
  assert.equal(badge.previousElementSibling.textContent, `${topic.chars} chars`, "next to the size");
  // Its button is named by what it shows, "cut" with it; its description says what that means.
  assert.equal(shown.getAttribute("aria-label"), null);
  const described = about(shown);
  assert.ok(described.startsWith("Open knowledge topic (") && described.endsWith(", cut to fit the size kept"), described);
  await fire(dialog, "keydown", { key: "Escape" });
  assert.ok(!dialog.open, "Escape closes it");
  assert.equal(document.activeElement, $("#kb-import-btn"));

  // Opened again, it starts over with the default size. Keeping 64,000 characters keeps
  // both results whole, and the topic isn't cut.
  await fill("whole", null, null);
  assert.equal(chars.value, "16000", "the sizes start over");
  assert.equal(chars.getAttribute("aria-invalid"), null);
  assert.equal($("#kb-import-topic").value, "whole");
  chars.value = "64000";
  await importing();
  assert.ok(result.textContent.endsWith("Plan steps use it with context=whole."), result.textContent);
  assert.ok(!result.textContent.includes("Cut at"));
  assert.ok(!line("whole").querySelector(".badge.cut"), "a whole topic isn't marked");
  assert.ok(!about(line("whole")).includes("cut"));
  assert.ok(line("cut-one").querySelector(".badge.cut"), "the cut one still is");
  await fire($("#kb-import-cancel"), "click");
  await shareImported("whole");

  // Asking for 1 result keeps the most relevant one, and says the rest were left out.
  await fill("first", null, "1");
  await importing();
  const fewer = result.textContent;
  assert.ok(fewer.startsWith("Imported first: 1 result kept"), fewer);
  assert.ok(fewer.endsWith("context=first. 1 less relevant result was left out, as you asked."), fewer);
  assert.ok(!line("first").querySelector(".badge.cut"));

  // Closed while it runs, the toast says it all.
  await fill("toasted", "1000", "");
  const done = fire($("#kb-import-form"), "submit");
  dialog.close();
  await done;
  assert.ok(toasts.at(-1).startsWith("Imported toasted from Microsoft 365: 1 result kept"), toasts.at(-1));
  assert.ok(toasts.at(-1).endsWith(`none withheld. ${cut}`), toasts.at(-1));
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: the import dialog keeps more or fewer results, says where it cut, and the list shows cut");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
