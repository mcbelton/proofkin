// Cases for the Knowledge page's sharing scopes (#1551), run by tests/ui.rs against the owner's
// own web UI: the Health and Knowledge sections, the run dialog and the confirmation dialog of
// ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app.js (loadOps, openTopic, loadSkills, openSkill, the Sharing box, api...), calling the
// real endpoints. tests/ui.rs gives the owner the topics architecture (written before sharing
// scopes) and notes (made since), and the skill house-style of its own. The page's allowlist and
// squads are what GET /api/state would give: alice and bob, and #devboxes.
//
//   node tests/kb_scope.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: kb_scope.test.cjs BASE_URL TOKEN");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const found = (re) => {
  const match = re.exec(app);
  assert.ok(match, `app.js has ${re}`);
  return match[0];
};
const code = [statement("const andList ="), statement("let shownTopic")];
// The buttons app.js wires up when the page starts: Close in the run dialog, Cancel in the
// confirmation.
for (const button of ["#run-close", "#confirm-cancel"]) {
  code.push(found(new RegExp(`^ *\\$\\("${button}"\\)\\.addEventListener\\("click".*$`, "m")));
}

const toasts = [];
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
  fetch: (p, options) => fetch(base + p, options),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: {
    trusted: [{ name: "alice" }, { name: "bob" }],
    squads: [{ name: "any", built_in: true, members: [] }, { name: "devboxes", members: [{ name: "alice", online: true }] }],
  },
  // How the page shows a topic's or skill's text is Write / Preview's concern (md_preview.test.cjs).
  markdownShown: {
    topic: (text) => sandbox.el("div", { class: "md", text }),
    skill: (text) => sandbox.el("div", { class: "md", text }),
  },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
for (const id of ["run-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
vm.runInContext(`"use strict";\n${code.join("\n")}`, sandbox, { filename: "app.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "m365.js"), "utf8"), sandbox, { filename: "m365.js" });
const page = vm.runInContext("({ loadOps, loadSkills })", sandbox);
for (const id of ["#run-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));

const runDialog = $("#run-dialog");
const box = $("#run-sharing");
const form = () => $("#run-sharing-body").querySelector("form");
const save = () => $("#run-sharing-save");
const cancel = () => $("#run-sharing-cancel");
const error = () => $("#run-sharing-error");
const radios = () => $("#run-sharing-body").querySelectorAll('input[type="radio"]');
const checkedScope = () => radios().filter((r) => r.checked).map((r) => r.value);
const chips = (id) => $(id).querySelectorAll("label").map((l) => l.textContent);
const lineOf = (list, name) => $(list).querySelectorAll("button").find((b) => b.querySelector(".task-title")?.textContent === name);
const badgeOf = (list, name) => lineOf(list, name).querySelector(".sharing-badge");
/// What the line of `name` in `list` says beyond what it shows: its button is named by what it
/// shows, the badge with it (WCAG 2.5.3), and the rest is its description.
const aboutOf = (list, name) => {
  const line = lineOf(list, name);
  assert.equal(line.getAttribute("aria-label"), null, `${name}'s button is named by what it shows`);
  return $(`#${line.getAttribute("aria-describedby")}`).textContent;
};

/// What the endpoint answers for `method path` with the page's token, as JSON, with its status.
async function raw(method, p) {
  const res = await fetch(base + p, { method, headers: { Authorization: `Bearer ${token}` } });
  return { status: res.status, body: await res.json() };
}

/// A change of `path`'s scope as anyone other than the page would send it: with `auth` (no
/// token, or another one) as its Authorization.
async function asSomeoneElse(p, auth, body) {
  const headers = { "Content-Type": "application/json", ...(auth ? { Authorization: auth } : {}) };
  const res = await fetch(base + p, { method: "PUT", headers, body: JSON.stringify(body) });
  return res.status;
}

/// Picks scope `scope` in the Sharing box, as a click on its choice does.
async function choose(scope) {
  for (const r of radios()) r.checked = r.value === scope;
  const picked = radios().find((r) => r.value === scope);
  picked.focus();
  await fire(picked, "change");
}

/// Checks the pick `name` (@peer or #squad) under Named peers.
async function pick(name) {
  const label = $("#run-sharing-body").querySelectorAll(".sharing-picks label").find((l) => l.textContent === name);
  assert.ok(label, `${name} can be picked`);
  const input = label.querySelector("input");
  input.checked = true;
  await fire(input, "change");
}

/// Saves the Sharing box from its button: while it saves, the button is disabled and says so.
async function saving() {
  save().focus();
  assert.ok(!save().disabled, "there is something to save");
  const done = fire(form(), "submit");
  assert.ok(save().disabled, "Save sharing is disabled while it saves");
  assert.equal(save().textContent, "Saving…");
  await done;
  assert.equal(save().textContent, "Save sharing");
}

/// Opens topic or skill `name` from its line in `list`.
async function open(list, name) {
  await fire(lineOf(list, name), "click");
  assert.ok(runDialog.open, `${name} opens`);
  assert.ok(!box.hidden, `${name}'s dialog shows its sharing`);
}

async function run() {
  await page.loadOps({ refresh: true });

  // The page says once that topics and skills from before scopes keep any, and that Microsoft
  // 365 labels still apply on top.
  const section = $('section[aria-labelledby="kb-h"]').textContent;
  for (const words of ["Topics and skills from before sharing scopes keep Any peer", "Microsoft 365 labels still apply on top of every scope"]) {
    assert.equal(section.split(words).length, 2, `the Knowledge section says once: ${words}`);
  }

  // Each topic's line shows its scope, its tooltip why, and its button says it.
  assert.equal(badgeOf("#kb-list", "architecture").textContent, "Any peer");
  assert.equal(badgeOf("#kb-list", "architecture").getAttribute("title"), "Shared with any peer. Topics from before sharing scopes keep Any peer.");
  assert.equal(aboutOf("#kb-list", "architecture"), "Open knowledge topic, shared with any peer");
  assert.equal(badgeOf("#kb-list", "notes").textContent, "Own peers");
  assert.equal(aboutOf("#kb-list", "notes"), "Open knowledge topic, shared with your own peers");

  // Opened, a topic says who it goes to and why, with the four scopes to choose from, each
  // saying what it does; nothing to save yet.
  await open("#kb-list", "notes");
  assert.equal($("#run-h").textContent, "Knowledge: notes");
  assert.equal($("#run-sharing-now").textContent, "Shared with your own peers. A new topic starts as Own peers.");
  assert.equal($("#run-sharing-now").getAttribute("role"), "status");
  assert.deepEqual(radios().map((r) => r.value), ["private", "own", "peers", "any"]);
  assert.deepEqual(radios().map((r) => r.parentNode.querySelector(".sharing-choice-name").textContent), ["Private", "Own peers", "Named peers", "Any peer"]);
  for (const r of radios()) assert.ok($(`#${r.getAttribute("aria-describedby")}`).textContent.length > 10, `${r.value} says what it does`);
  assert.deepEqual(checkedScope(), ["own"]);
  assert.ok(save().disabled && cancel().disabled, "nothing to save or cancel yet");
  assert.equal($("#run-sharing-personal").checked, false);
  assert.ok($("#run-sharing-body").querySelector(".sharing-named").hidden, "Named peers' picks show only for that scope");

  // Named peers: the peers on the allowlist and the squads (not #any) to pick. None picked is
  // refused inline, sending nothing.
  await choose("peers");
  assert.ok(!$("#run-sharing-body").querySelector(".sharing-named").hidden);
  assert.deepEqual(chips("#run-sharing-peers"), ["@alice", "@bob"]);
  assert.deepEqual(chips("#run-sharing-squads"), ["#devboxes"]);
  save().focus();
  await fire(form(), "submit");
  assert.equal(error().textContent, "Pick at least one peer or squad, or choose another scope.");
  assert.equal(error().getAttribute("role"), "alert");
  assert.equal(sandbox.document.activeElement, $("#run-sharing-peers").querySelector("input"), "focus goes to the first pick");
  assert.equal((await raw("GET", "/api/scopes/topics/notes")).body.sharing.scope, "own", "nothing was sent");

  // Picked, Save sharing gives it the scope: the box, the toast and the list say so.
  await pick("@alice");
  await pick("#devboxes");
  await saving();
  assert.equal(error().textContent, "");
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing,
    { scope: "peers", peers: ["alice"], squads: ["devboxes"], why: "chosen" });
  assert.equal($("#run-sharing-now").textContent, "Shared with your own peers, @alice and #devboxes. You chose it.");
  assert.equal(toasts.at(-1), "Topic notes: shared with your own peers, @alice and #devboxes");
  assert.ok(save().disabled && cancel().disabled, "saved: nothing left to save");
  assert.equal(sandbox.document.activeElement, radios().find((r) => r.value === "peers"), "focus on the scope it saved");
  assert.equal(badgeOf("#kb-list", "notes").textContent, "Named peers");
  assert.equal(aboutOf("#kb-list", "notes"), "Open knowledge topic, shared with your own peers, @alice and #devboxes");

  // Marking it personal picks Private, and saving makes it private until it gets another scope.
  const personal = $("#run-sharing-personal");
  assert.equal(personal.getAttribute("aria-describedby"), "run-sharing-personal-hint");
  personal.checked = true;
  await fire(personal, "change");
  assert.deepEqual(checkedScope(), ["private"], "marked personal, it is private");
  await saving();
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing, { scope: "private", why: "personal", personal: true });
  assert.equal($("#run-sharing-now").textContent, "Private to you: no plan step gets it. You marked it personal: it stays private until you give it another scope.");
  assert.equal(toasts.at(-1), "Topic notes: private to you, marked personal");
  assert.equal(badgeOf("#kb-list", "notes").textContent, "Private");
  assert.equal(aboutOf("#kb-list", "notes"), "Open knowledge topic, private to you");

  // Only the owner changes it: without the page's token, or with another, the agent refuses
  // and the topic keeps its scope and its mark.
  for (const auth of [null, "Bearer not-the-page-token"]) {
    for (const body of [{ scope: "any" }, { personal: false }]) {
      assert.equal(await asSomeoneElse("/api/scopes/topics/notes", auth, body), 401, `${auth} ${JSON.stringify(body)}`);
    }
  }
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing, { scope: "private", why: "personal", personal: true });

  // Cancel puts back what is saved, sending nothing.
  await choose("any");
  assert.ok(!save().disabled && !cancel().disabled);
  cancel().focus();
  await fire(cancel(), "click");
  assert.deepEqual(checkedScope(), ["private"]);
  assert.ok(save().disabled && cancel().disabled);
  assert.equal(sandbox.document.activeElement, radios().find((r) => r.value === "private"));
  assert.equal((await raw("GET", "/api/scopes/topics/notes")).body.sharing.scope, "private");

  // Another scope holds over the personal mark.
  await choose("any");
  await saving();
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing, { scope: "any", why: "chosen", personal: true });
  assert.equal($("#run-sharing-now").textContent, "Shared with any peer. You chose it. You marked it personal.");
  assert.equal(personal.checked, true);

  // Marked personal again with the scope it has picked again, it keeps that scope.
  personal.checked = false;
  await fire(personal, "change");
  await saving();
  personal.checked = true;
  await fire(personal, "change");
  await choose("any");
  await saving();
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing, { scope: "any", why: "chosen", personal: true });

  // A refusal shows inline, in the agent's words, keeping the choice: the topic is gone.
  assert.equal((await raw("DELETE", "/api/kb/notes")).status, 200);
  await choose("own");
  await saving();
  const missing = await raw("GET", "/api/scopes/topics/notes");
  assert.equal(missing.status, 404);
  assert.equal(error().textContent, missing.body.error);
  assert.deepEqual(checkedScope(), ["own"], "the choice is kept");
  assert.ok(!save().disabled, "it can be sent again");
  await fire($("#run-close"), "click");
  assert.ok(!runDialog.open);

  // Your own skill shows its scope where the skills are, and its dialog changes it (no
  // personal mark); a built-in skill has no scope.
  await page.loadSkills();
  assert.equal(badgeOf("#skill-list", "house-style").textContent, "Any peer");
  assert.equal(aboutOf("#skill-list", "house-style"), "Open skill, shared with any peer");
  assert.equal(lineOf("#skill-list", "code-review").querySelector(".sharing-badge"), null, "a built-in skill has no scope");
  assert.equal(aboutOf("#skill-list", "code-review"), "Open skill");
  await open("#skill-list", "house-style");
  assert.equal($("#run-sharing-now").textContent, "Shared with any peer. Every skill of yours starts as Any peer.");
  assert.equal($("#run-sharing-personal"), null, "only topics are marked personal");
  await choose("own");
  await saving();
  assert.deepEqual((await raw("GET", "/api/scopes/skills/house-style")).body.sharing, { scope: "own", why: "chosen" });
  assert.equal(toasts.at(-1), "Skill house-style: shared with your own peers");
  assert.equal(badgeOf("#skill-list", "house-style").textContent, "Own peers");
  assert.equal(await asSomeoneElse("/api/scopes/skills/house-style", null, { scope: "any" }), 401);
  assert.equal((await raw("GET", "/api/scopes/skills/house-style")).body.sharing.scope, "own");
  await fire($("#run-close"), "click");
  await open("#skill-list", "code-review");
  assert.equal($("#run-sharing-body").querySelector("form"), null);
  assert.equal($("#run-sharing-body").textContent, "Built-in and plugin skills go with every plan step that names them: only your own skills have a sharing scope.");
  await fire($("#run-close"), "click");

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: the Knowledge page shows each topic's and skill's scope and changes it, and only the owner can");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
