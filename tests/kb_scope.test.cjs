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
/// What the page sent to change a scope, in order.
const puts = [];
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
    if (options?.method === "PUT") puts.push([p, JSON.parse(options.body)]);
    return fetch(base + p, options);
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: {
    trusted: [{ name: "alice" }, { name: "bob" }],
    squads: [{ name: "any", built_in: true, members: [] }, { name: "devboxes", members: [{ name: "alice", online: true }] }],
  },
  // How the page shows a topic's or skill's text is Edit / Preview's concern (md_preview.test.cjs).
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
/// What shows under the row: the chosen scope's hint, or the problem in its place.
const said = () => box.querySelector(".sharing-said").children.filter((p) => !p.hidden && p.textContent).map((p) => p.textContent);
const notice = () => $("#run-sharing-personal-notice");
/// The picks that show under Named peers, through the filter.
const shownPicks = () => box.querySelectorAll(".sharing-picks label").filter((l) => !l.hidden).map((l) => l.textContent);
const HINTS = {
  private: "No plan step's prompt gets it: only you have it.",
  own: "Your own peers: your machines and your digital workers.",
  peers: "Your own peers, and the peers and squads you pick.",
  any: "Any peer a plan step goes to.",
};
const PICK_ONE = "Pick at least one peer or squad, or choose another scope.";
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

/// Types `words` in the filter of Named peers, and leaves it, as the browser fires both.
async function filterBy(words) {
  const filter = $("#run-sharing-filter");
  filter.value = words;
  await fire(filter, "input");
  await fire(filter, "change");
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

  // The scopes and Personal share one row, and only the chosen scope's line shows under it.
  const row = box.querySelector(".sharing-row");
  assert.ok(radios().every((r) => row.contains(r)) && row.contains($("#run-sharing-personal")), "one row has them all");
  assert.deepEqual(said(), [HINTS.own]);
  for (const scope of ["private", "any", "peers"]) {
    await choose(scope);
    assert.deepEqual(said(), [HINTS[scope]]);
    assert.equal($(`#${radios().find((r) => r.value === scope).getAttribute("aria-describedby")}`).textContent, HINTS[scope]);
  }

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
  assert.deepEqual(puts, []);

  // The problem takes the hint's place, and the picks are marked with it, until another scope
  // is chosen or one is picked.
  const alice = $("#run-sharing-peers").querySelector("input");
  assert.deepEqual(said(), [PICK_ONE]);
  assert.equal(alice.getAttribute("aria-invalid"), "true");
  assert.equal(alice.getAttribute("aria-describedby"), "run-sharing-error");
  // It describes the chosen scope too, which gets the focus when there is none to pick; the
  // others keep saying what they do.
  const describes = () => Object.fromEntries(radios().map((r) => [r.value, $(`#${r.getAttribute("aria-describedby")}`).textContent]));
  assert.deepEqual(describes(), { ...HINTS, peers: PICK_ONE });
  await choose("own");
  assert.deepEqual(said(), [HINTS.own]);
  assert.deepEqual(describes(), HINTS);
  assert.equal(alice.getAttribute("aria-invalid"), null);
  await choose("peers");
  assert.deepEqual(said(), [HINTS.peers], "not said again before it is checked again");
  await fire(form(), "submit");
  assert.deepEqual(said(), [PICK_ONE]);

  // The filter narrows the list to the names its words are in, says when there are none, and
  // is no edit: nothing hears of it, and Enter in it doesn't send the form.
  const filter = $("#run-sharing-filter");
  assert.equal(form().querySelector(`label[for="${filter.id}"]`).textContent, "Filter peers and squads");
  let heard = 0;
  for (const type of ["input", "change"]) runDialog.addEventListener(type, () => { heard += 1; });
  await filterBy(" DEV ");
  assert.deepEqual(shownPicks(), ["#devboxes"]);
  assert.ok($("#run-sharing-peers").closest("fieldset").hidden, "a group with nothing to show goes too");
  assert.deepEqual(said(), [PICK_ONE], "filtering doesn't answer the problem");
  await fire(form(), "submit");
  assert.equal(sandbox.document.activeElement, $("#run-sharing-squads").querySelector("input"), "focus goes to the first pick that shows");
  await filterBy("nobody");
  assert.deepEqual(shownPicks(), []);
  assert.equal($("#run-sharing-filter-status").textContent, "No peer or squad matches.");
  assert.equal($("#run-sharing-filter-status").getAttribute("role"), "status");
  await fire(form(), "submit");
  assert.equal(sandbox.document.activeElement, filter, "with none to pick, the filter gets the focus");
  assert.equal(filter.getAttribute("aria-describedby"), "run-sharing-error", "and says what is missing");
  assert.ok((await fire(filter, "keydown", { key: "Enter" })).defaultPrevented);
  assert.equal(heard, 0);
  await filterBy("");
  assert.deepEqual(shownPicks(), ["@alice", "@bob", "#devboxes"]);
  assert.equal($("#run-sharing-filter-status").textContent, "");

  // Picked, a peer stays in the list whatever the filter says, and the picks are named.
  await pick("@alice");
  assert.deepEqual(said(), [HINTS.peers], "picked, the hint is back");
  assert.equal(filter.getAttribute("aria-describedby"), null);
  assert.equal(heard, 1, "a pick is an edit");
  await filterBy("devb");
  assert.deepEqual(shownPicks(), ["@alice", "#devboxes"]);
  // Unpicked, it goes at once if the filter leaves it out, and the filter gets its focus; a
  // row that matches stays, with its focus.
  alice.focus();
  alice.checked = false;
  await fire(alice, "change");
  assert.deepEqual(shownPicks(), ["#devboxes"]);
  assert.equal(sandbox.document.activeElement, filter);
  await filterBy("ali");
  await pick("@alice");
  alice.focus();
  alice.checked = false;
  await fire(alice, "change");
  assert.deepEqual(shownPicks(), ["@alice"]);
  assert.equal(sandbox.document.activeElement, alice);
  await pick("@alice");
  await filterBy("devb");

  // Picked, Save sharing gives it the scope: the box, the toast and the list say so.
  await pick("#devboxes");
  assert.equal($("#run-sharing-picked").textContent, "Picked: @alice, #devboxes");
  await filterBy("nobody");
  assert.deepEqual(shownPicks(), ["@alice", "#devboxes"]);
  await saving();
  assert.deepEqual(puts, [["/api/scopes/topics/notes", { scope: "peers", peers: ["alice"], squads: ["devboxes"] }]]);
  assert.equal(filter.value, "", "saved, the list is whole again");
  assert.deepEqual(shownPicks(), ["@alice", "@bob", "#devboxes"]);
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
  assert.equal(notice().getAttribute("role"), "status");
  assert.equal(notice().textContent, "");
  personal.checked = true;
  await fire(personal, "change");
  assert.deepEqual(checkedScope(), ["private"], "marked personal, it is private");
  assert.equal(notice().textContent, "Scope changed from Named peers to Private.");
  assert.deepEqual(said(), [HINTS.private]);
  assert.ok(box.querySelector(".sharing-named").hidden);
  // Unmarked, it stays Private, with nothing to announce; so does marking it while Private.
  personal.checked = false;
  await fire(personal, "change");
  assert.deepEqual(checkedScope(), ["private"]);
  assert.equal(notice().textContent, "");
  personal.checked = true;
  await fire(personal, "change");
  assert.equal(notice().textContent, "", "the scope didn't change");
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
  assert.equal(notice().textContent, "Scope changed from Any peer to Private.");
  await choose("any");
  assert.equal(notice().textContent, "", "another scope chosen, it no longer holds");
  await saving();
  assert.deepEqual((await raw("GET", "/api/scopes/topics/notes")).body.sharing, { scope: "any", why: "chosen", personal: true });

  // A refusal shows inline, in the agent's words, keeping the choice: the topic is gone.
  assert.equal((await raw("DELETE", "/api/kb/notes")).status, 200);
  await choose("own");
  await saving();
  const missing = await raw("GET", "/api/scopes/topics/notes");
  assert.equal(missing.status, 404);
  assert.equal(error().textContent, missing.body.error);
  assert.deepEqual(said(), [missing.body.error], "in the hint's place");
  assert.deepEqual(describes(), { ...HINTS, own: missing.body.error });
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

  // Every change sent only what changed, in the words PUT /api/scopes/… takes.
  assert.deepEqual(puts.slice(1), [
    ["/api/scopes/topics/notes", { scope: "private", personal: true }],
    ["/api/scopes/topics/notes", { scope: "any" }],
    ["/api/scopes/topics/notes", { personal: false }],
    ["/api/scopes/topics/notes", { scope: "any", personal: true }],
    ["/api/scopes/topics/notes", { scope: "own" }],
    ["/api/scopes/skills/house-style", { scope: "own" }],
  ]);

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: the Knowledge page shows each topic's and skill's scope and changes it, and only the owner can");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
