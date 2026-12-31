// Cases for the project form in Settings (#4183), run by tests/ui.rs: ui/index.html's own
// #project-dialog with openProjectDialog and submitProject (ui/app/30-squads.js), on the small
// fake page of tests/fake-page.cjs. It takes one repository or more, each as owner/repo,
// host/owner/repo or an Azure Repos URL, and a tracker as owner/repo, host/owner/repo or
// ado:organization/project, and sends them as typed. What is missing or refused shows by its
// field. Two checkboxes keep the project's merges and its sign-offs with its owner (#4620), and
// only what they change is sent. Lead on a project then picks the folder linked to its repository on the host it names
// (developPickProject, ui/develop.js).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const AZURE = "https://dev.azure.com/acme/Shop%20App/_git/api";

/** A form's reset, as the browser's: each field empty again, and each checkbox not ticked. */
Element.prototype.reset = function reset() {
  for (const field of this.querySelectorAll("input, textarea")) {
    if (field.getAttribute("type") === "checkbox") field.checked = false;
    else field.value = "";
  }
};

const sent = [];
let answer = async () => ({});
const sandbox = { document, Node, HTMLElement: Element, console, state: { projects: [] } };
loadApp(sandbox, statement("let projectEditing"), statement("let projectOpener"), statement("let projectRefused"));
Object.assign(sandbox, {
  prepareDialog() {},
  toast() {},
  api: async (url, options) => {
    assert.equal(`${options.method} ${url}`, "POST /api/projects");
    sent.push(JSON.parse(options.body));
    return answer();
  },
});
mount(index, "dialog", 'id="project-dialog"');
sandbox.guardDialog($("#project-dialog"));
$("#project-form").addEventListener("submit", sandbox.submitProject);
$("#project-cancel").addEventListener("click", () => $("#project-dialog").close());
const [name, repos, tracker] = ["name", "repos", "tracker"].map((field) => $(`#project-${field}`));
const opener = new Element("button");
body.append(opener);

const problem = (field) => $(`#project-${field}-problem`)?.textContent ?? null;
const open = () => $("#project-dialog").hasAttribute("open");
const save = async () => {
  sent.length = 0;
  await fire($("#project-form"), "submit");
  return sent;
};
const refuse = (field, error) => async () => {
  throw Object.assign(new Error(error), { status: 400, body: { error, ...(field ? { field } : {}) } });
};

async function forms() {
  sandbox.openProjectDialog(null, opener);
  name.value = "solo";
  repos.value = "acme/web";
  assert.deepEqual(await save(), [{ name: "solo", repos: ["acme/web"] }], "one repository is enough");
  assert.equal(open(), false, "saved, it closes");

  for (const given of ["acme/tasks", "acme.ghe.com/acme/tasks", "ado:acme/Shop App"]) {
    sandbox.openProjectDialog(null, opener);
    name.value = "shop";
    repos.value = `acme/infra\n acme.ghe.com/acme/web \n${AZURE}\n`;
    tracker.value = ` ${given} `;
    assert.deepEqual(await save(),
      [{ name: "shop", repos: ["acme/infra", "acme.ghe.com/acme/web", AZURE], tracker: given }]);
  }

  // Each field's hint, read as its description, says the forms it takes.
  const hint = (field) => $(`#${field.getAttribute("aria-describedby")}`).textContent;
  for (const form of ["One or more", "owner/repo", "host/owner/repo", "Azure Repos URL"]) assert.ok(hint(repos).includes(form), form);
  for (const form of ["owner/repo", "host/owner/repo", "ado:organization/project"]) assert.ok(hint(tracker).includes(form), form);
}

async function errors() {
  // Nothing typed: each field says what it needs, the first has the focus, and nothing is sent.
  sandbox.openProjectDialog(null, opener);
  assert.deepEqual(await save(), []);
  assert.equal(problem("name"), "Project name: enter a name");
  assert.equal(problem("repos"), "Repositories: enter at least one repository");
  assert.equal(document.activeElement, name);

  // The agent refuses an Azure Repos URL as the tracker: its words show by that field alone.
  const words = `the tracker "${AZURE}" is an Azure Repos repository, which has no issues: write `
    + "ado:<organization>/<project> for its project's Azure Boards: ado:acme/Shop App";
  answer = refuse("tracker", words);
  name.value = "shop";
  repos.value = AZURE;
  tracker.value = AZURE;
  assert.equal((await save()).length, 1);
  assert.equal(problem("tracker"), `Tracker (optional): ${words}`);
  assert.equal(problem("name"), null);
  assert.equal(problem("repos"), null);
  assert.equal($("#project-error").textContent, "");
  assert.equal(tracker.getAttribute("aria-invalid"), "true");
  assert.equal(tracker.getAttribute("aria-describedby"), "project-tracker-hint project-tracker-problem");
  assert.equal(document.activeElement, tracker);
  assert.ok(open(), "it stays open");
  assert.equal(tracker.value, AZURE, "with what was typed");
  // Another field's change leaves it; the tracker's own clears it, and then it is saved.
  await fire(name, "input");
  assert.notEqual(problem("tracker"), null);
  tracker.value = "ado:acme/Shop App";
  await fire(tracker, "input");
  assert.equal(problem("tracker"), null);
  assert.equal(tracker.hasAttribute("aria-invalid"), false);
  answer = async () => ({});
  assert.equal((await save())[0].tracker, "ado:acme/Shop App");
  assert.equal(open(), false);

  // Corrected while the wrong one is being refused: the correction isn't marked as refused.
  sandbox.openProjectDialog(null, opener);
  name.value = "shop";
  repos.value = AZURE;
  tracker.value = AZURE;
  answer = async () => {
    tracker.value = "ado:acme/Shop App";
    return refuse("tracker", words)();
  };
  assert.equal((await save())[0].tracker, AZURE);
  assert.equal(problem("tracker"), null);
  assert.equal(tracker.hasAttribute("aria-invalid"), false);
  assert.match($("#project-error").textContent, /^Not saved: /);
  assert.ok(open(), "it stays open to save the correction");
  answer = async () => ({});
  assert.equal((await save())[0].tracker, "ado:acme/Shop App");
  assert.equal($("#project-error").textContent, "");
  assert.equal(open(), false);

  // A refused repository or name shows by its own field, and is sent again when asked again.
  sandbox.openProjectDialog(null, opener);
  name.value = "my shop";
  repos.value = "web";
  answer = refuse("repos", '"web" isn\'t a repository');
  await save();
  assert.equal(problem("repos"), 'Repositories: "web" isn\'t a repository');
  answer = refuse("name", "project names use letters");
  assert.equal((await save()).length, 1);
  assert.equal(problem("name"), "Project name: project names use letters");
  assert.equal(problem("repos"), null);
  // One about no field shows in the form's own error; opened again, the form has none.
  answer = refuse(null, "the disk is full");
  await save();
  assert.equal($("#project-error").textContent, "the disk is full");
  assert.equal(problem("name"), null);
  answer = refuse("name", "project names use letters");
  await save();
  sandbox.openProjectDialog(null, opener);
  assert.equal(problem("name"), null);
  assert.equal(name.hasAttribute("aria-invalid"), false);
  assert.equal($("#project-error").textContent, "");

  // A new project can't take the name of one there is.
  sandbox.state.projects = [{ name: "shop", tracker: "acme/web", repos: [] }];
  name.value = "shop";
  repos.value = "acme/web";
  assert.deepEqual(await save(), []);
  assert.match(problem("name"), /there is already a project shop: use Change… on it instead/);
  sandbox.state.projects = [];
  answer = async () => ({});
}

/** Change… shows each repository as the project names it, and its tracker only if it has one: the
 * first repository given, used for want of one, stays unnamed and is sent as `first`, so that the
 * project stays tracked as it whatever lands before it. */
async function changes() {
  const listed = (repo) => ({ repo, slug: repo === AZURE ? "acme/Shop App/api" : repo, host: null, folders: [] });
  const project = (list, more) => ({ name: "shop", repos: list.map(listed), first: null, ...more });
  const later = (list, first) => project(list, { tracker: first, names_tracker: false, first });
  const cases = [
    [project([AZURE, "acme/web"], { tracker: "ado:acme/Shop App", names_tracker: false }), ""],
    [project(["acme/web"], { tracker: "acme/web", names_tracker: false }), ""],
    [project(["acme/web"], { tracker: "acme/web", names_tracker: true }), "acme/web"],
    [project(["acme/web"], { tracker: "ado:acme/Shop App", names_tracker: true }), "ado:acme/Shop App"],
  ];
  const hint = $("#project-tracker-hint");
  for (const [changed, shown] of cases) {
    sandbox.openProjectDialog(changed, opener);
    assert.equal(tracker.value, shown);
    const names = changed.repos.map((r) => r.repo);
    assert.equal(repos.value, names.join("\n"));
    const empty = shown ? "the first repository, or" : `${names[0]}, the first this project was given`;
    assert.ok(hint.textContent.includes(`Empty: ${empty}`), hint.textContent);
    assert.deepEqual(await save(), [{ name: "shop", repos: names, ...(shown ? { tracker: shown } : { first: names[0] }) }]);
  }

  const [infra, api, web] = ["acme/infra", "acme/api", "acme/web"];
  // Each: the project, what is typed over its repositories (null: nothing), and the first sent,
  // which the agent finds among them in any form.
  for (const [changed, typed, first] of [
    [later([infra, api, web], web), null, web],
    [later([web, AZURE], AZURE), [web, "git@ssh.dev.azure.com:v3/acme/Shop%20App/api"], AZURE],
    // The first landed first too: another order keeps it.
    [project([api, web], { tracker: api, names_tracker: false }), [web, api], api],
  ]) {
    sandbox.openProjectDialog(changed, opener);
    assert.equal(tracker.value, "");
    assert.ok(hint.textContent.includes(`Empty: ${first}, the first this project was given`), hint.textContent);
    if (typed) repos.value = typed.join("\n");
    assert.deepEqual(await save(), [{ name: "shop", repos: typed ?? changed.repos.map((r) => r.repo), first }]);
  }
  // A tracker taken out: the first repository listed is the first.
  sandbox.openProjectDialog(project([api, web], { tracker: "acme/tasks", names_tracker: true }), opener);
  tracker.value = "";
  repos.value = `${web}\n${api}`;
  assert.deepEqual(await save(), [{ name: "shop", repos: [web, api] }]);
  sandbox.openProjectDialog(later([api, web], web), opener);
  tracker.value = "acme/tasks";
  assert.deepEqual(await save(), [{ name: "shop", repos: [api, web], tracker: "acme/tasks" }]);
}

/** What stays with the owner (#4620): a labelled checkbox for merges and one for sign-offs, in the
 * form of a new project and of one being changed. */
async function keeps() {
  const [merges, signoffs] = ["merges", "signoffs"].map((id) => $(`#project-keep-${id}`));
  // Each is the browser's own checkbox, which Tab reaches and Space ticks, named by its label,
  // in a named group after the tracker, and its hint says how far it goes, what holds while it
  // isn't ticked, and how to keep the rest of a repository.
  const group = merges.closest("fieldset");
  assert.equal(signoffs.closest("fieldset"), group);
  assert.equal(group.querySelector("legend").textContent.trim(), "What stays with you (optional)");
  for (const [box, label, what, option] of [
    [merges, "You merge its pull requests", "merge", "--merge owner"],
    [signoffs, "You answer its sign-offs", "sign-off", "--delegate off"],
  ]) {
    assert.equal(box.getAttribute("type"), "checkbox");
    assert.equal(box.hasAttribute("tabindex") || box.disabled, false);
    assert.equal(box.closest("label").textContent.trim(), label);
    assert.equal($(`#${box.getAttribute("aria-describedby")}`).textContent,
      `Ticked, the boss leaves every ${what} of this project's plans to you. Not ticked, the boss's setting applies. `
        + `For everything in a repository, use proofkin inbox repo set owner/repo ${option}.`);
  }
  assert.deepEqual($("#project-form").querySelectorAll("input, textarea, button").map((n) => n.id),
    ["project-name", "project-repos", "project-tracker", "project-keep-merges", "project-keep-signoffs",
      "project-cancel", "project-submit"]);

  /** Space on `box`, as the browser does it. */
  const space = (box) => {
    box.focus();
    box.checked = !box.checked;
    return fire(box, "input");
  };
  const shown = () => [merges.checked, signoffs.checked];
  for (const [boxes, change] of [
    [[], undefined],
    [[merges], { merge: "owner" }],
    [[signoffs], { delegate: "off" }],
    [[merges, signoffs], { merge: "owner", delegate: "off" }],
    [[merges, merges], undefined],
  ]) {
    sandbox.openProjectDialog(null, opener);
    assert.deepEqual(shown(), [false, false], "a new project follows the boss's setting");
    name.value = "shop";
    repos.value = "acme/web";
    for (const box of boxes) await space(box);
    assert.deepEqual(await save(), [{ name: "shop", repos: ["acme/web"], ...(change ? { keeps: change } : {}) }]);
    assert.equal(open(), false);
  }

  // Changed, the form shows what the project keeps, and sends only what the owner changed: the
  // rest stays as it is saved, whatever the command line made of it since.
  const kept = (merge, delegate) => ({
    name: "shop", tracker: "acme/web", names_tracker: false, first: null,
    repos: [{ repo: "acme/web", slug: "acme/web", host: null, folders: [] }], keeps: { merge, delegate },
  });
  for (const [was, ticked, boxes, change] of [
    [kept("owner", "off"), [true, true], [], undefined],
    [kept("owner", "default"), [true, false], [signoffs], { delegate: "off" }],
    [kept("default", "off"), [false, true], [signoffs], { delegate: "default" }],
    [kept("owner", "off"), [true, true], [merges, signoffs], { merge: "default", delegate: "default" }],
  ]) {
    sandbox.openProjectDialog(was, opener);
    assert.deepEqual(shown(), ticked);
    for (const box of boxes) await space(box);
    assert.deepEqual((await save())[0].keeps, change);
  }

  // A failed save keeps what was ticked, and sends it again.
  sandbox.openProjectDialog(kept("default", "default"), opener);
  await space(merges);
  answer = refuse(null, "the disk is full");
  await save();
  assert.equal($("#project-error").textContent, "the disk is full");
  assert.deepEqual(shown(), [true, false]);
  answer = async () => ({});
  assert.deepEqual((await save())[0].keeps, { merge: "owner" });

  // Escape and Cancel ask before they drop a ticked box; kept, the focus is back on it.
  const asked = [];
  let discard = false;
  sandbox.confirmDialog = async ({ title }) => {
    asked.push(title);
    return discard;
  };
  sent.length = 0;
  sandbox.openProjectDialog(kept("default", "default"), opener);
  await space(signoffs);
  await fire(signoffs, "keydown", { key: "Escape" });
  await new Promise(setImmediate);
  assert.deepEqual(asked, ["Discard your changes?"]);
  assert.ok(open());
  assert.equal(document.activeElement, signoffs);
  discard = true;
  await fire($("#project-cancel"), "click");
  await new Promise(setImmediate);
  assert.equal(asked.length, 2);
  assert.equal(open(), false);
  assert.deepEqual(sent, []);
  sandbox.openProjectDialog(null, opener);
  assert.deepEqual(shown(), [false, false], "the next project starts afresh");
  await fire(name, "keydown", { key: "Escape" });
  assert.equal(open(), false, "with nothing changed, Escape closes it at once");
}

/** Lead on a project: the folder linked to its repository, on the host it names. */
function lead() {
  const select = (id, values) => {
    const node = new Element("select");
    node.id = id;
    node.append(...values.map((value) => sandbox.el("option", { value }, value)));
    body.append(node);
    return node;
  };
  vm.runInContext(fs.readFileSync(path.join(ui, "develop.js"), "utf8"), sandbox, { filename: "develop.js" });
  const D = vm.runInContext("({ developState, developFolders, developLead, developPickProject, developUnwant })", sandbox);
  D.developState.lead = D.developFolders([
    { name: "notes", slug: "acme/notes", host: "github.com" },
    { name: "public", slug: "acme/web", host: "github.com" },
    { name: "work", slug: "Acme/Web", host: "acme.ghe.com" },
    { name: "boards", slug: "acme/Shop App/api", host: "acme.visualstudio.com" },
  ], null);
  const folder = select("develop-folder", ["notes", "public", "work", "boards"]);
  const chosen = select("develop-project", ["solo"]);
  chosen.value = "solo";
  for (const [tag, id] of [["p", "develop-project-note"], ["button", "develop-project-use"]]) {
    body.append(sandbox.el(tag, { id }));
  }
  sandbox.github = { repos: [] };
  const picked = (repo) => {
    sandbox.state.projects = [{ name: "solo", repos: [repo] }];
    folder.value = "notes";
    D.developPickProject();
    return folder.value;
  };
  assert.equal(picked({ repo: "acme.ghe.com/acme/web", slug: "acme/web", host: "acme.ghe.com" }), "work");
  assert.equal(picked({ repo: "acme/web", slug: "acme/web", host: null }), "public");
  assert.equal(picked({ repo: AZURE, slug: "acme/Shop App/api", host: "dev.azure.com" }), "boards");
  assert.equal(picked({ repo: "other.ghe.com/acme/web", slug: "acme/web", host: "other.ghe.com" }), "notes");

  // On a peer, whose folders the agent lists with their repository's slug and host.
  const onPeer = (folders) => {
    const peers = [{ name: "worker", providers: ["copilot"], folders, state: "ready" }];
    D.developState.lead = D.developLead({ provider: "copilot", where: "worker", local: [], peers, known: [], repos: [] });
    assert.equal(D.developState.lead.peer, "worker");
  };
  const [notes, open, work] = [
    { name: "notes", repo: "acme/notes", slug: "acme/notes", host: "github.com" },
    { name: "public", repo: "acme/web", slug: "acme/web", host: "github.com" },
    { name: "work", repo: "acme.ghe.com/acme/web", slug: "acme/web", host: "acme.ghe.com" },
  ];
  const enterprise = { repo: "acme.ghe.com/acme/web", slug: "acme/web", host: "acme.ghe.com" };
  onPeer([notes, open, work]);
  assert.equal(picked(enterprise), "work");
  assert.equal(picked({ repo: "acme/web", slug: "acme/web", host: null }), "public");
  onPeer([notes, open]);
  assert.equal(picked(enterprise), "notes", "the one on github.com is another repository");
  onPeer([notes, { name: "public", repo: "acme/web" }]);
  assert.equal(picked(enterprise), "notes", "nor is one whose host isn't known");
}

(async () => {
  await forms();
  await errors();
  await changes();
  await keeps();
  lead();
  console.log("ok: the project form's repositories, trackers, errors and what stays with the owner, and Lead's folder");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
