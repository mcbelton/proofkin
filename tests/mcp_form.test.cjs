// Cases for the MCP server form of Plugins & tools › MCP servers offering the built-in Microsoft
// Dev Box server (#886), and its access choices (#4487), run by tests/ui.rs against an agent of
// its own: it shares its folders app (full access), desk (workspace-write) and notes (read-only),
// and its npm is the fake one (tests/fixtures/fake_npm.cjs), which installs the fake Dev Box
// server and has no version 0.0.5. The Plugins & tools dialog of ui/index.html is on a small fake
// page (tests/fake-page.cjs), with the page's own scripts (ui/app.js, ui/markdown.js,
// ui/md-preview.js and ui/tools.js) calling the agent's real endpoints.
//
//   node tests/mcp_form.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: mcp_form.test.cjs BASE_URL TOKEN");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

const toasts = [];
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
  fetch: (p, options) => fetch(base + p, options),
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
// Nothing is laid out: a server just offered scrolls into view where it is.
Element.prototype.scrollIntoView = () => {};
const statements = ["const ICONS =", "const ACCESS_SHORT =", "const andList =", "let shownTopic"].map(statement);
vm.runInContext(`"use strict";\n${statements.join("\n")}`, sandbox, { filename: "app.js" });
for (const file of ["markdown.js", "md-preview.js", "tools.js"]) vm.runInContext(read(file), sandbox, { filename: file });
for (const id of ["#tools-dialog", "#run-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));
const page = vm.runInContext("({ openTools, loadTools, tools })", sandbox);

/** The names of the MCP servers folder app offers, as the agent lists them. */
async function offered() {
  const res = await fetch(`${base}/api/mcp`, { headers: { Authorization: `Bearer ${token}` } });
  assert.equal(res.status, 200);
  return (await res.json()).shares.find((s) => s.name === "app").mcp.map((s) => s.name);
}

/** Offers the server from the form's button: while the agent checks, installs and offers it,
 * the button is busy (aria-disabled, so it keeps its focus) and says so. */
async function offer() {
  const f = page.tools.f;
  const done = fire(f.submit.closest("form"), "submit");
  assert.deepEqual([f.submit.getAttribute("aria-disabled"), f.submit.disabled], ["true", false], "the button is busy while the agent answers");
  assert.equal(f.submit.textContent, "Installing…");
  await done;
  assert.ok(!f.submit.hasAttribute("aria-disabled") && !f.submit.disabled);
  assert.equal(f.submit.textContent, "Offer server");
}

/** Offers the Dev Box server with the form's tools, argument rules and version as typed: the
 * agent refuses it, and the form shows its refusal (`refusal`, or what it matches) and keeps
 * what was typed. Nothing is offered. */
async function refused({ tools = "", rules = "", version = "" }, refusal) {
  const f = page.tools.f;
  f.tools.value = tools;
  f.rules.value = rules;
  f.devboxVersion.value = version;
  await offer();
  assert.equal(f.error.getAttribute("role"), "alert");
  if (refusal instanceof RegExp) assert.match(f.error.textContent, refusal);
  else assert.equal(f.error.textContent, refusal);
  assert.deepEqual([f.name.value, f.tools.value, f.rules.value, f.devboxVersion.value], ["devbox", tools, rules, version],
    "what was typed stays");
  assert.deepEqual(await offered(), [], "nothing is offered");
}

/** The offered server `name` in the page's list, and the lines under its name. */
function listed(name) {
  const item = $("#mcp-offered").querySelectorAll(".tool-item")
    .find((li) => li.querySelector(".task-title")?.textContent === name);
  assert.ok(item, `${name} is listed as offered`);
  return item.querySelectorAll(".task-meta").map((line) => line.textContent);
}

/** The access choices (#4487): their order and default for each folder and source, the warning
 * about one no task in the folder could use, and the same warning in the list once offered. */
async function accessCases() {
  const f = page.tools.f;
  const pick = (select, value) => {
    select.value = value;
    return fire(select, "change");
  };
  const from = (source) => fire(f.from.querySelectorAll("[role=radio]").find((b) => b.dataset.from === source), "click");
  const order = () => f.access.querySelectorAll("option").map((o) => o.value);
  const inDesk = "Warning: No task in desk can use it: the folder allows at most edit files access. Choose Edit files or less.";
  const inNotes = "Warning: No task in notes can use it: the folder allows at most read only access. Choose Read only.";

  // The folder's most access comes first, and is picked for a server without its own default.
  for (const [folder, choices] of [
    ["app", ["full", "workspace-write", "read-only"]],
    ["desk", ["workspace-write", "read-only", "full"]],
    ["notes", ["read-only", "full", "workspace-write"]],
  ]) {
    await pick(f.share, folder);
    for (const [source, access] of [["hand", choices[0]], ["devbox", "read-only"], ["adx", "read-only"], ["workiq", "read-only"], ["config", choices[0]]]) {
      await from(source);
      assert.deepEqual(order(), choices, `${folder}, ${source}`);
      assert.equal(f.access.value, access, `${folder}, ${source}`);
      assert.equal(f.accessWarning.textContent, "", `${folder}, ${source}: tasks can use it`);
    }
  }

  // The warning is said politely when it comes, and with the choice when that has the focus.
  assert.equal(f.accessWarning.getAttribute("role"), "status");
  assert.ok(f.access.getAttribute("aria-describedby").split(" ").includes(f.accessWarning.id));
  assert.equal(f.access.getAttribute("aria-describedby").split(" ").length, 2, "its hint still describes it too");
  assert.equal(f.accessWarning.parentNode, f.access.parentNode, "it is beside the choice");

  // Picked by hand, an access stays when the folder or the server changes, and the warning
  // follows. Work IQ keeps a choice of its own.
  await from("hand");
  await pick(f.share, "desk");
  await pick(f.access, "full");
  assert.equal(f.accessWarning.textContent, inDesk);
  const said = f.accessWarning.childNodes[0];
  await page.loadTools();
  assert.equal(f.accessWarning.childNodes[0], said, "the same warning isn't said again when the lists load");
  for (const [folder, warning] of [["notes", inNotes], ["app", ""], ["desk", inDesk]]) {
    await pick(f.share, folder);
    assert.deepEqual([f.access.value, f.accessWarning.textContent], ["full", warning], folder);
  }
  for (const [source, access, warning] of [["devbox", "full", inDesk], ["workiq", "read-only", ""], ["hand", "full", inDesk]]) {
    await from(source);
    assert.deepEqual([f.access.value, f.accessWarning.textContent], [access, warning], source);
  }
  await pick(f.access, "workspace-write");
  assert.equal(f.accessWarning.textContent, "", "a lower choice takes the warning away");

  // Offered all the same, it is marked in the list with that reason, and the next server starts
  // from the folder's access again.
  await pick(f.access, "full");
  f.name.value = "web";
  f.command.value = "node server.js";
  await fire(f.submit.closest("form"), "submit");
  assert.equal(f.error.textContent, "");
  assert.ok(listed("web").includes(inDesk), listed("web").join("\n"));
  assert.ok(!listed("devbox").some((line) => line.includes("can use it")), "a server tasks can use isn't marked");
  assert.deepEqual([f.share.value, f.access.value, f.accessWarning.textContent], ["desk", "workspace-write", ""]);
}

async function run() {
  page.openTools("mcp");
  await page.loadTools();
  const f = page.tools.f;

  // Microsoft Dev Box is a place a server comes from, after Azure Data Explorer.
  const sources = f.from.querySelectorAll("[role=radio]");
  assert.deepEqual(sources.map((b) => b.textContent),
    ["From a plugin", "From an MCP configuration", "By hand", "Work IQ", "Azure Data Explorer", "Microsoft Dev Box"]);
  const devbox = sources.find((b) => b.dataset.from === "devbox");
  await fire(devbox, "click");
  assert.equal(devbox.getAttribute("aria-checked"), "true");
  for (const box of [f.pluginBox, f.configBox, f.handBox, f.adxBox]) assert.ok(box.hidden);
  assert.ok(!f.devboxBox.hidden);

  // Its box says what runs and how it is installed, its version (the tested one unless another
  // is given), what tasks may do with it and what they never may.
  assert.match(f.devboxBox.querySelector("p").textContent,
    /^Runs Microsoft's Dev Box MCP server \(@microsoft\/devbox-mcp\) here with node \(Node\.js 18 or later\)\. Offering it installs that version in Proofkin's own folder with npm and checks it/);
  assert.deepEqual(f.devboxBox.querySelectorAll("li").map((li) => li.textContent), [
    "Version: 0.0.3-alpha.4, the one Proofkin is tested with, unless you give another below.",
    "Tasks may read dev boxes, projects, pools and schedules, and start, stop or restart a dev box.",
    "Tasks may never create, delete or repair a dev box, whatever tools or argument rules you add.",
  ]);
  assert.equal(f.devboxVersion.placeholder, "default: 0.0.3-alpha.4…");
  assert.equal(f.devboxBox.querySelector("label").textContent, "@microsoft/devbox-mcp version");
  assert.equal(f.name.value, "devbox", "it is named devbox unless you name it");
  assert.ok(!f.toolField.hidden && !f.rulesField.hidden, "its tools and argument rules can be typed");
  assert.equal(f.rulesField.querySelector("label").textContent, "Argument rules");

  // Its tool and argument rule fields can't add creating, deleting or repairing a dev box, nor
  // the tool it leaves out: the form shows the agent's refusal.
  await refused({ tools: "devbox_resource, task_resource" },
    /, not 'task_resource' \(task_resource is left out: its runTasks runs commands on a dev box\)$/);
  await refused({ tools: "devbox_create" }, /, not 'devbox_create'$/);
  const never = "creating, deleting and repairing dev boxes are never allowed";
  await refused({ rules: "--allow-arg devbox_resource:operation=read,create" },
    "MCP server 'devbox' is the built-in Microsoft Dev Box server: the rule --allow-arg "
      + `devbox_resource:operation=read,create can't allow operation=create: ${never}`);
  await refused({ tools: "devbox_resource", rules: "--allow-arg devbox_resource: Operation = Delete" },
    new RegExp(`can't allow operation=Delete: ${never}$`));
  await refused({ rules: "--allow-arg devbox_action:action=start\n--allow-arg=devbox_action:action=repair" },
    new RegExp(`the rule --allow-arg devbox_action:action=repair can't allow action=repair: ${never}$`));
  // A rule it can't read and a version it can't pin are refused in its words too, and so is a
  // version npm can't install.
  await refused({ rules: "allow devbox_action:action=start" },
    "\"allow devbox_action:action=start\" isn't an argument rule: start it with --allow-arg, --deny-arg-prefix or --deny-arg");
  await refused({ version: "latest" },
    "--version \"latest\" isn't an exact version of @microsoft/devbox-mcp (like 0.0.3-alpha.4): a tag such as latest, "
      + "or a range, can't be pinned");
  await refused({ version: "0.0.5" },
    /^MCP server 'devbox' wasn't added: couldn't install @microsoft\/devbox-mcp 0\.0\.5 in .+, so nothing there changed: npm install @microsoft\/devbox-mcp@0\.0\.5 failed .+No matching version found for @microsoft\/devbox-mcp@0\.0\.5/);

  // A rule that narrows what it allows is kept, on top of its own. Offered, it is installed and
  // checked, then listed with its preset and all its rules, and the form is empty again.
  f.tools.value = "";
  f.rules.value = "--allow-arg devbox_action:action=start";
  f.devboxVersion.value = "";
  await offer();
  assert.equal(f.error.textContent, "");
  assert.equal(toasts.at(-1), "app offers devbox to peers' tasks with read only access or more");
  assert.deepEqual(await offered(), ["devbox"]);
  const lines = listed("devbox");
  for (const line of [
    "Built in: Microsoft Dev Box (--devbox), @microsoft/devbox-mcp 0.0.3-alpha.4, reads and start, stop or restart; never "
      + "create, delete or repair",
    "Argument rules: --allow-arg devbox_resource:operation=read · --allow-arg project_resource:operation=read · --allow-arg "
      + "pool_resource:operation=read · --allow-arg schedule_resource:action=listAll · --allow-arg "
      + "devbox_action:action=start,stop,restart · --allow-arg devbox_action:action=start",
  ]) assert.ok(lines.includes(line), `${line}\nnot in\n${lines.join("\n")}`);
  assert.deepEqual([f.tools.value, f.rules.value, f.devboxVersion.value], ["", "", ""]);

  await accessCases();

  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: the MCP server form offers the Dev Box preset with its version and what it allows, shows the agent's refusals, installs it once offered, and warns about an access its folder doesn't allow");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
