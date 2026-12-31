// Cases for editing skills in Plugins & tools › Skills (#2021), run by tests/ui.rs against the
// owner's own web UI: the Plugins & tools dialog, the run dialog (Skill: name) and the
// confirmation dialog of ui/index.html on a small fake page (tests/fake-page.cjs), with the
// page's own scripts (ui/app.js, ui/markdown.js, ui/md-preview.js and ui/tools.js) calling the
// real endpoints. tests/ui.rs gives the owner the skill house-style ("Use tabs.") of its own.
// Its part `descriptions` has the cases of how the list shows skills' descriptions, and how the
// forms show a refused save (#2033), on the skills tests/ui.rs gives the owner for them.
// Its part `order` holds the answer of the load opening the dialog starts until a newer load has
// drawn the lists, and checks the older one draws nothing over them (#3442).
//
//   node tests/skill_edit.test.cjs http://127.0.0.1:PORT TOKEN [edit|descriptions|order]
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token, part = "edit"] = process.argv.slice(2);
assert.ok(base && token, "usage: skill_edit.test.cjs BASE_URL TOKEN [edit|descriptions|order]");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

const toasts = [];
/** Answers held until the test lets them through: the next request for a path in it is sent and
 * answered, then waits for its gate. */
const held = new Map();
/** Holds the answer to the next request for `p`: `got` settles once the agent has answered it,
 * and `release` lets the answer through to the page. */
function hold(p) {
  let release, answered;
  const gate = new Promise((resolve) => { release = resolve; });
  const got = new Promise((resolve) => { answered = resolve; });
  held.set(p, { gate, answered });
  return { got, release };
}
const sandbox = Object.assign(loadApp({ crypto: require("node:crypto").webcrypto }), {
  document,
  Node,
  HTMLElement: Element,
  signIn: Promise.resolve(),
  authLost: false,
  token,
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options) => {
    const waiting = held.get(p);
    held.delete(p);
    const res = await fetch(base + p, options);
    if (waiting) {
      waiting.answered();
      await waiting.gate;
    }
    return res;
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { trusted: [], squads: [], skills: [] },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
for (const id of ["tools-dialog", "run-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
// The summary under Manage, which loadTools updates.
const summary = new Element("p");
summary.setAttribute("id", "tools-summary");
document.body.append(summary);
vm.runInContext(`"use strict";\n${[statement("const ICONS ="), statement("const andList ="), statement("let shownTopic")].join("\n")}`, sandbox, { filename: "app.js" });
for (const file of ["markdown.js", "md-preview.js", "tools.js"]) vm.runInContext(read(file), sandbox, { filename: file });
for (const id of ["#tools-dialog", "#run-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));
const page = vm.runInContext("({ openTools, loadTools, tools })", sandbox);

/** What the endpoint answers for `method path` with the page's token, as JSON, with its status. */
async function raw(method, p, body) {
  const res = await fetch(base + p, {
    method,
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: res.status, body: await res.json() };
}

const form = () => page.tools.skillForm;
const skillText = async (name) => (await raw("GET", `/api/skills/${name}`)).body.text;
/** Skill `name`'s button `words` (Edit, Customize, Remove) in its line of the list. */
const lineButton = (name, words) => {
  const line = $("#skill-groups").querySelectorAll("li").find((li) => li.querySelector(".mono")?.textContent === name);
  assert.ok(line, `${name} is listed`);
  return line.querySelectorAll("button").find((b) => b.textContent === words) ?? null;
};
const groupOf = (name) => {
  for (const group of $("#skill-groups").querySelectorAll(".skill-group")) {
    if (group.querySelectorAll(".mono").some((n) => n.textContent === name)) return group.querySelector("h4").textContent;
  }
  return null;
};

/** The form as it is when it adds a skill: empty, its name to type, Save skill alone. */
function assertAdding(why) {
  const f = form();
  assert.equal(f.name.value, "", why);
  assert.equal(f.text.value, "", why);
  assert.ok(!f.name.readOnly, `${why}: the name can be typed`);
  assert.ok(f.editing.hidden, `${why}: no Editing line`);
  assert.ok(f.cancel.hidden, `${why}: no Cancel`);
  assert.equal(f.save.textContent, "Save skill", why);
  assert.equal($("#skill-form-h").textContent, "Add a skill", why);
}

/** The form as Edit or Customize leaves it for skill `name`, with `text`, in Write mode with
 * the focus in the instructions. */
function assertLoaded(name, text, { editing, save, heading }) {
  const f = form();
  assert.equal(f.name.value, name);
  assert.ok(f.name.readOnly, "the name stays as it is");
  assert.equal(f.text.value, text, "the form holds the skill's text");
  assert.ok(!f.editing.hidden);
  assert.equal(f.editing.textContent, editing);
  assert.equal(f.editing.getAttribute("role"), "status");
  assert.equal(f.save.textContent, save);
  assert.equal($("#skill-form-h").textContent, heading);
  assert.ok(!f.cancel.hidden, "Cancel shows");
  assert.equal(f.cancel.textContent, "Cancel");
  assert.equal(f.cancel.nextElementSibling, f.save, "Cancel is left of the save button");
  assert.ok(!f.preview.previewing(), "in Write mode");
  assert.ok(f.preview.preview.hidden && !f.text.hidden);
  assert.equal(f.preview.writeOption.getAttribute("aria-checked"), "true");
  assert.equal(document.activeElement, f.text, "the focus is in the instructions");
  assert.ok($("#tools-dialog").open, "Plugins & tools is open");
  assert.ok(!$("#panel-skills").hidden, "on Skills");
  assert.equal($("#tab-skills").getAttribute("aria-selected"), "true");
}

/** Saves the form from its button: while it saves, the button is busy (aria-disabled, so it keeps
 * its focus) and says so. */
async function saving(label) {
  const f = form();
  assert.equal(f.save.textContent, label);
  f.save.focus();
  const done = fire(f.save.closest("form"), "submit");
  assert.deepEqual([f.save.getAttribute("aria-disabled"), f.save.disabled], ["true", false], "the save button is busy while it saves");
  assert.equal(f.save.textContent, "Saving…");
  assert.equal(document.activeElement, f.save, "it keeps its focus");
  assert.deepEqual([f.cancel.getAttribute("aria-disabled"), f.cancel.disabled], ["true", false], "Cancel waits for the save");
  const edit = page.tools.skillEdit;
  assert.equal(f.cancel.click(), false, "a click on Cancel does nothing while it saves");
  assert.equal(page.tools.skillEdit, edit, "the edit goes on");
  await done;
  assert.ok(!f.cancel.hasAttribute("aria-disabled"), "Cancel comes back once saved");
  assert.ok(!f.save.hasAttribute("aria-disabled") && !f.save.disabled);
}

async function run() {
  assert.equal((await raw("PUT", "/api/scopes/skills/house-style", { scope: "own" })).status, 200);
  const builtIn = await skillText("code-review");
  assert.ok(builtIn.length > 100, "code-review is built in");

  page.openTools("skills");
  await page.loadTools();
  assertAdding("at first");
  // The textarea's selection, as a browser keeps it (Edit / Preview gives it back).
  form().text.setSelectionRange = () => {};

  // Your own skills have Edit beside Remove; built-in ones have Customize, and no Remove.
  assert.equal(groupOf("house-style"), "Yours (1)");
  const edit = lineButton("house-style", "Edit");
  assert.equal(edit.getAttribute("aria-label"), "Edit skill house-style");
  assert.equal(edit.nextElementSibling, lineButton("house-style", "Remove"), "Edit is beside Remove");
  assert.equal(groupOf("code-review"), `Built in (${page.tools.skills.filter((s) => s.source === "built-in").length})`);
  assert.equal(lineButton("code-review", "Customize").getAttribute("aria-label"), "Customize skill code-review");
  assert.equal(lineButton("code-review", "Remove"), null);
  assert.equal(lineButton("code-review", "Edit"), null);

  // Edit fills the form with the skill's text, back in Write mode from the preview.
  await fire(form().preview.previewOption, "click");
  assert.ok(form().preview.previewing());
  await fire(edit, "click");
  assertLoaded("house-style", "Use tabs.", {
    editing: "Editing house-style. Save changes replaces its text; it keeps its sharing.",
    save: "Save changes",
    heading: "Edit a skill",
  });

  // Cancel empties the form and leaves the skill as it was; the focus goes back to its Edit.
  form().text.value = "Use spaces.";
  await fire(form().cancel, "click");
  assertAdding("after Cancel");
  assert.equal(await skillText("house-style"), "Use tabs.", "Cancel leaves the skill unchanged");
  assert.equal(document.activeElement, lineButton("house-style", "Edit"));
  assert.equal(toasts.length, 0, `${toasts}`);

  // What Cancel dropped isn't asked about again as the dialog closes; what is typed after it is.
  const closeTools = () => fire($("#tools-close"), "click");
  const keepEditing = async () => {
    $("#confirm-dialog").returnValue = "";
    $("#confirm-dialog").close();
    await new Promise((resolve) => setImmediate(resolve));
  };
  await fire(lineButton("house-style", "Edit"), "click");
  form().text.value = "Use spaces.";
  await fire(form().text, "input");
  await closeTools();
  assert.ok($("#tools-dialog").open && $("#confirm-dialog").open, "an edit under way asks first");
  await keepEditing();
  assert.equal(document.activeElement, form().text);
  await fire(form().cancel, "click");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!$("#tools-dialog").open && !$("#confirm-dialog").open, "a cancelled edit leaves nothing to discard");
  await page.openTools("skills");
  form().text.value = "A new skill.";
  await fire(form().text, "input");
  await closeTools();
  assert.ok($("#tools-dialog").open && $("#confirm-dialog").open, "typing after Cancel is guarded");
  await keepEditing();
  form().text.value = "";

  // The skill's dialog has Edit too: it closes the dialog and fills the form.
  await fire(lineButton("house-style", "house-style"), "click");
  assert.ok($("#run-dialog").open);
  assert.equal($("#run-h").textContent, "Skill: house-style");
  const dialogEdit = $("#run-edit-skill");
  assert.ok(!dialogEdit.hidden);
  assert.equal(dialogEdit.textContent, "Edit");
  assert.equal(dialogEdit.getAttribute("aria-label"), "Edit skill house-style");
  // The page sets its onclick, as Delete topic's (the fake page fires listeners only).
  await dialogEdit.onclick();
  assert.ok(!$("#run-dialog").open, "the skill's dialog closes");
  assertLoaded("house-style", "Use tabs.", {
    editing: "Editing house-style. Save changes replaces its text; it keeps its sharing.",
    save: "Save changes",
    heading: "Edit a skill",
  });

  // Save changes replaces the text and keeps the sharing scope.
  form().text.value = "Use spaces.";
  await saving("Save changes");
  assert.equal(form().error.textContent, "");
  assert.equal(await skillText("house-style"), "Use spaces.");
  assert.deepEqual((await raw("GET", "/api/scopes/skills/house-style")).body.sharing, { scope: "own", why: "chosen" });
  assert.equal(toasts.at(-1), "Saved changes to skill house-style: it keeps its sharing");
  assertAdding("after Save changes");
  assert.equal(lineButton("house-style", "Edit").parentNode.querySelector(".sharing-badge").textContent, "Own peers");
  assert.equal(document.activeElement, lineButton("house-style", "Edit"));

  // Customize fills a built-in skill's text under its name, saying before saving that it makes
  // your own copy which replaces it; Cancel leaves it built in.
  await fire(lineButton("code-review", "Customize"), "click");
  const customizing = "Customizing code-review. Saving makes your own copy, which replaces the built-in one for this profile.";
  assertLoaded("code-review", builtIn, { editing: customizing, save: "Save your copy", heading: "Customize a skill" });
  await fire(form().cancel, "click");
  assertAdding("after cancelling Customize");
  assert.ok(groupOf("code-review").startsWith("Built in"), "Cancel leaves it built in");

  // A built-in skill's dialog has Customize; saving makes it yours, with Edit and Remove.
  await fire(lineButton("code-review", "code-review"), "click");
  assert.equal($("#run-edit-skill").textContent, "Customize");
  assert.equal($("#run-edit-skill").getAttribute("aria-label"), "Customize skill code-review");
  await $("#run-edit-skill").onclick();
  assertLoaded("code-review", builtIn, { editing: customizing, save: "Save your copy", heading: "Customize a skill" });
  form().text.value = `${builtIn}\nAlso check the changelog.\n`;
  await saving("Save your copy");
  assert.equal(toasts.at(-1), "Saved skill code-review (it replaces the built-in one). Use it with skill=code-review");
  assert.equal(groupOf("code-review"), "Yours (2)");
  assert.ok(lineButton("code-review", "Remove"));
  assert.equal(await skillText("code-review"), `${builtIn}\nAlso check the changelog.\n`);

  // Removing the skill being edited empties the form, so Save changes can't make it again.
  await raw("POST", "/api/skills", { name: "scratch", text: "Delete me." });
  await page.loadTools();
  await fire(lineButton("scratch", "Edit"), "click");
  assertLoaded("scratch", "Delete me.", {
    editing: "Editing scratch. Save changes replaces its text; it keeps its sharing.",
    save: "Save changes",
    heading: "Edit a skill",
  });
  const removing = fire(lineButton("scratch", "Remove"), "click");
  assert.ok($("#confirm-dialog").open, "Remove asks first");
  $("#confirm-dialog").returnValue = "ok";
  $("#confirm-dialog").close();
  await removing;
  assertAdding("after removing the skill being edited");
  assert.equal((await raw("GET", "/api/skills/scratch")).status, 404);

  // Opening another kind of content hides the dialog's Edit.
  sandbox.runDialogFor("Knowledge: notes");
  assert.ok($("#run-edit-skill").hidden);

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: Edit and Customize load a skill into the form; saving replaces it and keeps its sharing, Cancel changes nothing");
}

/** Skill `name`'s line in the list. */
function skillLine(name) {
  const line = $("#skill-groups").querySelectorAll("li").find((li) => li.querySelector(".mono")?.textContent === name);
  assert.ok(line, `${name} is listed`);
  return line;
}

/** Front matter YAML can't read: a description continued at column 0, as the owner's
 * troubleshooting guide had it (#2033), and what the agent says of it. */
const UNREADABLE = "---\nname: plex\ndescription: Use it when runtime calls fail to get or\nset values\n---\nTroubleshoot.\n";
const WHERE = "description, line 4: indent a continuation line, or put the description on one line";

/** How the list shows skills' descriptions, and how the forms show a refused save (#2033).
 * tests/ui.rs gives the owner long-one, whose description (a folded block) is 400 characters,
 * and plex, saved with the front matter of UNREADABLE before saving refused it. */
async function descriptions() {
  page.openTools("skills");
  await page.loadTools();

  // A 400-character description: all of it in its row, which wraps it (keeping a literal
  // block's line breaks) and stops at 3 lines, and all of it in its tooltip.
  const listed = page.tools.skills.find((s) => s.name === "long-one");
  assert.equal(listed.description.length, 400, listed.description);
  const long = skillLine("long-one").querySelector(".task-meta");
  assert.equal(long.textContent, listed.description, "all of it in the row");
  assert.equal(long.getAttribute("title"), listed.description, "and in its tooltip");
  assert.ok(long.className.split(" ").includes("skill-desc"), long.className);
  const rule = /\n\.skill-desc \{([^}]*)\}/.exec(read("app.css"))?.[1] ?? "";
  for (const style of ["white-space: pre-line", "overflow-wrap: anywhere", "-webkit-line-clamp: 3", " line-clamp: 3", "overflow: hidden"]) {
    assert.ok(rule.includes(style), `.skill-desc has ${style}: ${rule}`);
  }
  // One that fits in 3 lines has no tooltip.
  const short = skillLine("design-doc").querySelector(".task-meta");
  assert.equal(short.textContent, "Write a short, reviewable design for a change before implementing it");
  assert.equal(short.getAttribute("title"), null);

  // Front matter YAML can't read: its row says so instead of showing what can be read, its
  // tooltip says where and what to do, and its Edit stays.
  assert.equal(page.tools.skills.find((s) => s.name === "plex").front_matter_error, WHERE);
  const plex = skillLine("plex");
  const note = plex.querySelector(".note");
  assert.equal(note.textContent, "Its description can't be read in full: YAML can't read its front matter.");
  assert.equal(note.getAttribute("title"), WHERE);
  assert.equal(note.getAttribute("aria-description"), WHERE);
  assert.equal(plex.querySelector(".task-meta"), null, "no description cut short");
  assert.ok(!plex.textContent.includes("Use it when"), plex.textContent);
  assert.equal(lineButton("plex", "Edit").getAttribute("aria-label"), "Edit skill plex");

  // The skill form shows a save's refusal (its key, its line and what to do) and keeps what was
  // typed; nothing is saved.
  const f = form();
  f.name.value = "refused";
  f.text.value = UNREADABLE;
  await saving("Save skill");
  assert.equal(f.error.textContent, WHERE);
  assert.equal(f.error.getAttribute("role"), "alert");
  assert.deepEqual([f.name.value, f.text.value], ["refused", UNREADABLE], "what was typed stays");
  assert.equal((await raw("GET", "/api/skills/refused")).status, 404, "nothing saved");

  // So does the agent form.
  const agentForm = $("#panel-agents").querySelector("form");
  const [agentName, agentText] = [agentForm.querySelector("input[type=text]"), agentForm.querySelector("textarea")];
  const agentSave = agentForm.querySelector("button[type=submit]");
  agentName.value = "refused";
  agentText.value = UNREADABLE;
  const saved = fire(agentForm, "submit");
  assert.deepEqual([agentSave.getAttribute("aria-disabled"), agentSave.disabled], ["true", false], "the save button is busy while it saves");
  assert.equal(agentSave.textContent, "Saving…");
  await saved;
  assert.ok(!agentSave.hasAttribute("aria-disabled") && !agentSave.disabled);
  assert.equal(agentForm.querySelector(".form-error").textContent, WHERE);
  assert.deepEqual([agentName.value, agentText.value], ["refused", UNREADABLE], "what was typed stays");
  assert.equal((await raw("GET", "/api/agents/refused")).status, 404, "nothing saved");

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: a long description shows whole, front matter YAML can't read is noted on its row, and the forms show a refused save");
}

/** Opening Plugins & tools loads its lists; a load started after it whose answer comes first
 * draws the newer lists, and the opening load, answering last, draws nothing over them (#3442):
 * the focused Edit stays in the list, focused, and the list keeps the skill added in between. */
async function order() {
  const first = hold("/api/skills");
  const opening = page.openTools("skills");
  assert.equal(typeof opening?.then, "function", "openTools returns its load, to wait for its drawing");
  await first.got;
  assert.equal((await raw("POST", "/api/skills", { name: "later", text: "Added later." })).status, 200);
  await page.loadTools();
  skillLine("later");

  // Cancel focuses the skill's Edit, as in the case that failed now and then.
  await fire(lineButton("house-style", "Edit"), "click");
  await fire(form().cancel, "click");
  const edit = lineButton("house-style", "Edit");
  assert.equal(document.activeElement, edit, "Cancel focuses its Edit");

  first.release();
  await opening;
  assert.equal(lineButton("house-style", "Edit"), edit, "the older load drew no new list");
  assert.equal(document.activeElement, edit, "the focus stays on Edit");
  assert.ok(page.tools.skills.some((s) => s.name === "later"), "the lists stay the newer ones");
  skillLine("later");

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: a load of Plugins & tools that answers after a newer one draws nothing over it");
}

const parts = { edit: run, descriptions, order };
assert.ok(parts[part], `no part ${part}: edit, descriptions or order`);
parts[part]().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
