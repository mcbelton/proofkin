// Cases for an ignored request that comes back (#2669) in the web UI's Inbox panel (ui/inbox.js),
// run by tests/ui.rs: a request back on a new direct ask says who asked again, how and when, and
// the Ignored fold's Stop ignoring brings one back, with Undo in its place. The panel loads from
// ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's own functions
// (tests/app-loader.cjs) and an API that records each request and answers as the agent's GET
// /api/inbox and POST /api/inbox/requests/{id}/{ignore,unignore} would.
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

mount(index, "section", 'class="inbox-page" id="inbox-page"');
mount(index, "section", 'class="card" aria-labelledby="github-h"');
mount(index, "dialog", 'id="inbox-repo-dialog"');

const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`);
  if (status >= 400) throw Object.assign(new Error(answered.error), { status, body: answered });
  return JSON.parse(JSON.stringify(answered));
}

const sandbox = Object.assign(loadApp({}, statement("let github =")), {
  document, Node, HTMLElement: Element, console, api,
  toast: () => {},
  stamp: (ms) => `at ${ms}`,
  repoSkillLabel: () => "Learn this repository",
});
vm.runInContext(read("layout.js"), sandbox, { filename: "layout.js" });
vm.runInContext(read("inbox.js"), sandbox, { filename: "inbox.js" });
vm.runInContext('initInbox(); guardDialog($("#inbox-repo-dialog"));', sandbox);
const S = vm.runInContext("({ loadInbox })", sandbox);

const tick = () => new Promise((resolve) => setImmediate(resolve));
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const panel = $("#inbox-panel");
const ids = (list) => $(list).querySelectorAll("li.inbox-request").map((li) => li.dataset.request);
const rowOf = (id) => panel.querySelector(`[data-request="${id}"]`);
// Request `id`'s row, selected so its reading pane shows (#2893).
const readRow = (id) => {
  const open = rowOf(id).querySelector(".inbox-row-open");
  if (open.getAttribute("aria-expanded") !== "true") open.click();
  return rowOf(id);
};
const backLine = (li) => li.querySelectorAll("p").map(words).find((line) => line.startsWith("Back:")) ?? null;
const actions = (li) => li.querySelector(".task-actions").children.map(words);
const control = (li, key) => li.querySelector(`[data-inbox-focus="${key}"]`);
const deferred = () => {
  let release;
  const answered = new Promise((resolve) => { release = resolve; });
  answer = () => answered;
  return (value) => release(value);
};

const request = (id, more) => ({
  id, state: "waiting", revision: 1, asked_ms: 9000, headline: `Request ${id}`, from: "Bob Example", item_count: 1,
  places: [{ source: "github", source_name: "GitHub", where: "github.com/acme/app", link: null, at_ms: 9000 }],
  link: null, refs: [], account: null, triage: null, graded: null, grades: [], ...more,
});
const back = (kind, by = "Bob Example") => ({ by, kind, at_ms: 1700000000000 });
const reviewed = request("r1", { back: back("review_request", "<b>Bob</b> @team") });
const mentioned = request("r2", { asked_ms: 8000, back: back("mention") });
const messaged = request("r3", { asked_ms: 7000, back: back("direct_message", "Ana Example") });
const assigned = request("r4", { asked_ms: 6000, back: back("assignment", "Cy Example") });
const plain = request("r5", { asked_ms: 5000 });
const digest = request("r6", { state: "ignored", asked_ms: 4000, headline: "Weekly digest", back: back("mention") });
const all = [reviewed, mentioned, messaged, assigned, plain, digest];
const inbox = () => ({ on: true, requests: all, counts: {}, tallies: {} });
const changed = (r, more) => ({ request: { ...r, items: [], ...more }, tallies: {} });

(async () => {
  answer = (call) => (call === "GET /api/inbox?limit=50" ? { body: inbox() } : { body: { runs: [], follows: [] } });
  await S.loadInbox();
  requests.length = 0;
  // The five fold into one group (#2893), which draws its rows only once opened (#3184).
  assert.deepEqual(ids("#inbox-list"), []);
  await fire(panel.querySelector("li.inbox-group .inbox-group-toggle"), "click");

  // ---------- back on a new direct ask ----------
  // A request back from the ignored ones says who asked again, how, and when; who asked is text,
  // never markup.
  assert.deepEqual(ids("#inbox-list"), ["r1", "r2", "r3", "r4", "r5"]);
  assert.equal(backLine(readRow("r1")), "Back: <b>Bob</b> @team asked you again with a new review request, at 1700000000000");
  assert.deepEqual(panel.querySelectorAll("b"), [], "no markup from who asked");
  assert.equal(backLine(readRow("r2")), "Back: Bob Example asked you again in a new @mention, at 1700000000000");
  assert.equal(backLine(readRow("r3")), "Back: Ana Example asked you again in a new 1:1 message, at 1700000000000");
  assert.equal(backLine(readRow("r4")), "Back: Cy Example asked you again with a new assignment, at 1700000000000");
  // It sits under who asked, before its triage; where and when show on its row.
  const lines = readRow("r1").querySelectorAll("p").filter((p) => p.textContent).map(words);
  assert.match(lines[0], /^From Bob Example/);
  assert.match(lines[1], /^Back: /);
  assert.match(lines[2], /^Not triaged yet/);
  assert.equal(words(rowOf("r1").querySelector(".inbox-row-meta")), "GitHub in github.com/acme/app · at 9000 · 1 message");
  // One never ignored, or ignored again, says nothing of it. The Ignored fold, closed, draws none
  // of its rows (#3184); opened, it does.
  assert.equal(backLine(readRow("r5")), null);
  assert.deepEqual(ids("#inbox-ignored-list"), []);
  $("#inbox-ignored").open = true;
  await fire($("#inbox-ignored"), "toggle");
  assert.equal(backLine(readRow("r6")), null);
  // One back offers Ignore as any other.
  assert.deepEqual(actions(readRow("r1")), ["Snooze…", "Ignore", "Triage again", "Mark done", "Archive", "Delete"]);

  // ---------- Stop ignoring, and Undo ----------
  // In the Ignored fold, a request offers Stop ignoring, not Ignore.
  assert.deepEqual(ids("#inbox-ignored-list"), ["r6"]);
  assert.deepEqual(actions(readRow("r6")), ["Stop ignoring", "Triage again", "Mark done", "Archive", "Delete"]);

  // A refusal shows on its row, in the agent's words, and it stays ignored.
  answer = () => ({ status: 404, body: { error: "there is no request \"r6\" in the Inbox" } });
  await fire(control(readRow("r6"), "unignore"), "click");
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/requests/r6/unignore"]);
  assert.equal(words($("#inbox-r6-error")), "there is no request \"r6\" in the Inbox");
  assert.deepEqual(ids("#inbox-ignored-list"), ["r6"]);
  assert.equal(words(control(readRow("r6"), "unignore")), "Stop ignoring");

  // Stop ignoring says so while it waits, busy (#2670): aria-disabled, keeping its focus; then the
  // request is with the others, and Undo, in Ignore's place, has focus.
  control(readRow("r6"), "unignore").focus();
  let release = deferred();
  let clicked = fire(control(readRow("r6"), "unignore"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/requests/r6/unignore"]);
  assert.equal(words(control(readRow("r6"), "unignore")), "Stopping…");
  assert.equal(control(readRow("r6"), "unignore").getAttribute("aria-disabled"), "true");
  assert.equal(control(readRow("r6"), "unignore").disabled, false, "it keeps its focus");
  release({ body: changed(digest, { state: "waiting", back: null }) });
  await clicked;
  assert.equal(words($("#inbox-r6-error")), "");
  assert.deepEqual(ids("#inbox-list"), ["r1", "r2", "r3", "r4", "r5", "r6"]);
  assert.equal($("#inbox-ignored").hidden, true);
  assert.deepEqual(actions(readRow("r6")), ["Snooze…", "Undo", "Triage again", "Mark done", "Archive", "Delete"]);
  assert.equal(control(readRow("r6"), "ignore"), null);
  assert.equal(document.activeElement, control(readRow("r6"), "undo"));
  // The other requests still offer Ignore.
  assert.deepEqual(actions(readRow("r5")), ["Snooze…", "Ignore", "Triage again", "Mark done", "Archive", "Delete"]);

  // Undo ignores it again through the ignore route, saying so while it waits.
  release = deferred();
  clicked = fire(control(readRow("r6"), "undo"), "click");
  await tick();
  assert.deepEqual(requests.splice(0), ["POST /api/inbox/requests/r6/ignore"]);
  assert.equal(words(control(readRow("r6"), "undo")), "Undoing…");
  assert.equal(control(readRow("r6"), "undo").getAttribute("aria-disabled"), "true");
  assert.equal(control(readRow("r6"), "undo").disabled, false, "it keeps its focus");
  release({ body: changed(digest, { state: "ignored" }) });
  await clicked;
  assert.deepEqual(ids("#inbox-ignored-list"), ["r6"]);
  assert.deepEqual(actions(readRow("r6")), ["Stop ignoring", "Triage again", "Mark done", "Archive", "Delete"]);

  // Undo only follows the owner's own Stop ignoring: brought back and ignored again, then back
  // on a new direct ask, it offers Ignore.
  answer = () => ({ body: changed(digest, { state: "waiting", back: null }) });
  await fire(control(readRow("r6"), "unignore"), "click");
  answer = () => ({ body: changed(digest, { state: "ignored" }) });
  await fire(control(readRow("r6"), "undo"), "click");
  requests.length = 0;
  answer = (call) => (call === "GET /api/inbox?limit=50"
    ? { body: { ...inbox(), requests: all.map((r) => (r.id === "r6" ? { ...r, state: "waiting", back: back("mention") } : r)) } }
    : { body: { runs: [], follows: [] } });
  await S.loadInbox();
  assert.deepEqual(actions(readRow("r6")), ["Snooze…", "Ignore", "Triage again", "Mark done", "Archive", "Delete"], "back on its own, it offers Ignore");
  assert.equal(backLine(readRow("r6")), "Back: Bob Example asked you again in a new @mention, at 1700000000000");

  console.log("ok: a request back from the ignored ones says who asked again, how and when, as text; the Ignored fold offers Stop ignoring, and the row it brings back offers Undo in Ignore's place, through the ignore route");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
