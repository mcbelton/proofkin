// What the New digital worker and Edit… dialogs give a worker (issue #4326): Work IQ, its folders'
// MCP servers, skills and the way to a factory agent's Deploy, and the row that says what it has.
// Run by tests/ui.rs: ui/workers.js on ui/index.html's own Settings page and worker dialog, with
// app.js's and ui/factory.js's own helpers, on the small fake page of tests/fake-page.cjs. The
// agent's answers are played here.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, mountSettings } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// The browser's form.reset(): its fields go back to what the page's HTML gives them.
Element.prototype.reset = function reset() {
  for (const field of this.querySelectorAll("input, textarea")) {
    delete field._value;
    delete field._checked;
  }
};

const toasts = [];
const requests = [];
const opened = [];
let answers = {};
const state = { me: null, peers: [], squads: [], knowledge: [] };
const page = loadApp({ document, Node, HTMLElement: Element, console, state, ICONS: {} },
  statement("const availabilityPending"), statement("const availabilityErrors"), statement("const ACCESS_SHORT"));
Object.assign(page, {
  toast: (text, kind = "") => toasts.push([text, kind]),
  avatar: () => null, icon: () => null, renderMeAvatar() {}, stamp: (ms) => `T${ms}`,
  deferWhileHidden: () => false,
  api: async (route, options = {}) => {
    const method = options.method ?? "GET";
    const body = options.body ? JSON.parse(options.body) : undefined;
    if (method !== "GET") requests.push([method, route, body]);
    const answer = answers[`${method} ${route.replace("?accounts=true", "")}`];
    assert.ok(answer, `${method} ${route} is expected`);
    return structuredClone(typeof answer === "function" ? await answer(body) : answer);
  },
});
mountSettings(index);
mount(index, "dialog", 'id="worker-dialog"');
mount(index, "dialog", 'id="worker-view-dialog"');
for (const file of ["models.js", "menu.js", "workers.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), page, { filename: file });
}
// The factory's own words for where an agent stands.
const factory = fs.readFileSync(path.join(ui, "factory.js"), "utf8").replace(/\r\n/g, "\n");
for (const name of ["factoryStatus", "factoryPlural"]) {
  const [source] = factory.match(new RegExp(`^function ${name}\\([\\s\\S]*?^}`, "m"));
  vm.runInContext(source, page, { filename: "factory.js" });
}
page.openFactoryAgent = (...args) => opened.push(args);
page.guardDialog($("#worker-dialog"));

const SIGN_IN = "Uses your Work IQ sign-in";
const FOLDERS = [
  { name: "app", path: "/src/app", max_access: "full", mcp: [
    { server: "playwright", tools: ["browser_click", "browser_snapshot"], workiq: false, changes: false },
    { server: "tickets", tools: [], workiq: false, changes: false },
    { server: "workiq", tools: ["ask", "fetch", "create_entity", "do_action"], workiq: true, changes: true },
  ] },
  { name: "docs", path: "/src/docs", max_access: "read-only", mcp: [
    { server: "workiq", tools: ["ask", "fetch"], workiq: true, changes: false },
  ] },
  { name: "plain", path: "/src/plain", max_access: "full", mcp: [] },
];
const SKILLS = [
  { name: "code-review", description: "Reviews a change", source: "profile" },
  { name: "release", description: "Cuts a release", source: "built-in" },
];
const AGENTS = [
  { name: "triage", state: "active", active_version: "1.2.0" },
  { name: "scribe", state: "draft" },
  { name: "judge", state: "draft", evaluations: [{ state: "failed", error: "2 of 5 cases failed" }] },
  { name: "old", state: "retired", active_version: "0.9.0" },
  { name: "taken", state: "active", active_version: "2.0.0" },
];
const bare = {
  name: "bare", id: "w2", role: "", providers: ["copilot"], models: {}, folders: [], mcp: [], workiq: false, skills: [],
  skills_gone: [], memory: { context: [], lessons: null, retention_days: 90 }, squads: [], start_with_owner: false,
  paused: false, release: null, process: null, online: false, data_folder: "/data/bare",
};
const full = {
  ...bare, name: "full", id: "w1", folders: ["app", "docs"], workiq: true, skills: ["code-review"],
  mcp: [
    { folder: "app", server: "playwright", tools: ["browser_snapshot"], changes: false },
    { folder: "app", server: "tickets", changes: false },
    { folder: "docs", server: "workiq", changes: false },
  ],
};
const PLAYWRIGHT = { folder: "app", server: "playwright", tools: ["browser_click", "browser_snapshot"], changes: false };
const TICKETS = { folder: "app", server: "tickets", changes: false };

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const mark = (input) => `${input.disabled ? "-" : ""}${input.checked ? "*" : ""}`;
const all = (selector) => $("#worker-dialog").querySelectorAll(selector);
const press = async (input, on) => {
  input.checked = on;
  await fire(input, "input");
  await fire(input, "change");
};
const pick = (selector, value, on = true) => press(all(`${selector} input`).find((i) => i.value === value), on);
const folder = (name, on = true) => press($(`#worker-folders input[data-worker-folder][value="${name}"]`), on);
const section = (name) => $(`#worker-folders [data-worker-mcp="${name}"]`);
const server = (where, name) => section(where).querySelector(`[data-worker-server="${name}"]`);
const serverBox = (where, name) => server(where, name).querySelector("input[data-mcp-server]");
const toolBox = (where, name, tool) => server(where, name).querySelectorAll("input[data-mcp-tool]").find((i) => i.value === tool);
const changesBox = (where, name) => server(where, name).querySelector("input[data-mcp-changes]");
/// The servers shown under a folder, each with the tools shown for it: * marks what is ticked and
/// - what can't be. Null while the folder shows none, as it isn't ticked.
const servers = (name) => (section(name).hidden ? null
  : section(name).querySelectorAll("[data-worker-server]").map((s) => [
    `${mark(s.querySelector("input[data-mcp-server]"))}${s.getAttribute("data-worker-server")}`,
    ...s.querySelectorAll("input[data-mcp-tool]").filter((i) => !i.closest("[data-worker-changes]")?.hidden).map((i) => `${mark(i)}${i.value}`),
  ]));
const skills = () => all("#worker-skills input").map((i) => `${mark(i)}${i.value}`);
const button = (within, text) => $(within).querySelectorAll("button").find((b) => words(b) === text);
const send = async () => {
  requests.length = 0;
  await fire($("#worker-form"), "submit");
  return structuredClone(requests);
};
const problems = () => all(".field-problem").map((p) => p.getAttribute("data-problem-for"));

function play({ workers = [], workiq = true, folders = FOLDERS, ...rest } = {}) {
  answers = {
    "GET /api/workers": {
      profile: "boss", owner: null, can_own: true, workers, gh_accounts: [], folders, workiq,
      signed_in: [{ provider: "copilot", account: "ada" }],
    },
    "GET /api/skills": { skills: SKILLS },
    "GET /api/factory/agents": { agents: AGENTS },
    "POST /api/workers": { started: true },
    ...rest,
  };
}
async function open(opener) {
  if ($("#worker-dialog").open) $("#worker-dialog").close();
  toasts.length = opened.length = 0;
  await fire(opener(), "click");
  assert.ok($("#worker-dialog").open);
}
async function openNew(given) {
  play(given);
  await page.loadWorkers();
  await open(() => $("#add-worker-btn"));
  $("#worker-name").value = "helper";
}
async function openEdit(worker, given = {}) {
  play({ workers: [worker], ...given });
  await page.loadWorkers();
  await open(() => $(`#worker-edit-${worker.name}`));
}
const PATCH = "PATCH /api/workers/full";
const saved = (worker) => (body) => ({ ...worker, ...body });

/// A new worker is given nothing its owner didn't tick, and just what they did.
async function newWorker() {
  await openNew();
  assert.ok(!$("#worker-workiq-field").hidden);
  assert.equal(words($("#worker-workiq").closest("label")), `${SIGN_IN} (reads Microsoft 365)`);
  assert.equal(all("input:checked").map((i) => i.value).join(), "copilot,on", "only the one provider and Start it now are ticked");
  assert.deepEqual(FOLDERS.map((f) => servers(f.name)), [null, null, null], "a folder that isn't ticked shows no servers");
  assert.deepEqual(skills(), ["code-review", "release"]);
  assert.equal(words(all("#worker-skills label")[0]), "code-review Reviews a change", "what a skill does is there to read");
  assert.doesNotMatch(words($("#worker-intro")), /doesn't set/);
  // As it is, it asks for none of them.
  assert.deepEqual(await send(), [["POST", "/api/workers",
    { name: "helper", role: "", providers: ["copilot"], folders: [], start_with_owner: true }]]);

  await openNew();
  await folder("app");
  assert.deepEqual(servers("app"), [
    ["playwright", "browser_click", "browser_snapshot"], ["tickets"], ["workiq", "ask", "fetch"],
  ], "each server with its tools, none ticked, Work IQ's without those that change");
  assert.match(words(server("app", "tickets")), /every tool it has/);
  await folder("plain");
  assert.match(words(section("plain")), /offers no MCP servers/);
  // A server brings its tools, which can be taken off one by one; a tool brings its server, and
  // the last one takes it off.
  await press(serverBox("app", "playwright"), true);
  assert.deepEqual(servers("app")[0], ["*playwright", "*browser_click", "*browser_snapshot"]);
  await press(toolBox("app", "playwright", "browser_click"), false);
  assert.deepEqual(servers("app")[0], ["*playwright", "browser_click", "*browser_snapshot"]);
  await press(toolBox("app", "playwright", "browser_snapshot"), false);
  assert.deepEqual(servers("app")[0], ["playwright", "browser_click", "browser_snapshot"]);
  await press(toolBox("app", "playwright", "browser_snapshot"), true);
  assert.deepEqual(servers("app")[0], ["*playwright", "browser_click", "*browser_snapshot"]);
  await press(serverBox("app", "tickets"), true);
  await pick("#worker-skills", "release");
  await press($("#worker-workiq"), true);
  assert.deepEqual(await send(), [["POST", "/api/workers", {
    name: "helper", role: "", providers: ["copilot"], folders: ["app", "plain"], start_with_owner: true, workiq: true,
    mcp: [{ ...PLAYWRIGHT, tools: ["browser_snapshot"] }, TICKETS], skills: ["release"],
  }]]);

  // A folder taken off takes its servers with it, also once it is ticked again.
  await openNew();
  await folder("app");
  await press(serverBox("app", "playwright"), true);
  await folder("app", false);
  assert.equal(servers("app"), null);
  await folder("app");
  assert.deepEqual(servers("app")[0], ["playwright", "browser_click", "browser_snapshot"]);
  const [[, , body]] = await send();
  assert.deepEqual([body.folders, body.mcp], [["app"], undefined]);
}

/// Work IQ's server is for reading and needs the sign-in; making changes is a choice of its own.
async function workiqServer() {
  await openNew();
  await folder("app");
  await folder("docs");
  assert.ok(!$("#worker-workiq").checked);
  assert.equal(changesBox("docs", "workiq"), null, "docs offers it only for reading");
  assert.equal(changesBox("app", "playwright"), null);
  await press(serverBox("app", "workiq"), true);
  assert.ok($("#worker-workiq").checked);
  const said = server("app", "workiq").querySelector("[role=status]");
  assert.match(words(said), new RegExp(`${SIGN_IN}.* is ticked too`));
  assert.ok(!changesBox("app", "workiq").checked, "reading only, unless its owner asks");
  assert.match(words(server("app", "workiq")), /each change still needs your sign-off/i);
  assert.deepEqual(servers("app")[2], ["*workiq", "*ask", "*fetch"]);
  // Already ticked, there is nothing to say.
  await press(serverBox("docs", "workiq"), true);
  assert.equal(words(server("docs", "workiq").querySelector("[role=status]")), "");
  await press(serverBox("docs", "workiq"), false);
  assert.ok($("#worker-workiq").checked);
  // Without the sign-in the server can't be given: that is said beside it, and nothing is sent.
  await press($("#worker-workiq"), false);
  assert.deepEqual(await send(), []);
  assert.deepEqual(problems(), ["worker-workiq"]);
  assert.match(words($("#worker-workiq-problem")), /'app'/);
  assert.equal(document.activeElement, $("#worker-workiq"));
  await press($("#worker-workiq"), true);
  assert.deepEqual(problems(), []);
  const [[, , reading]] = await send();
  assert.deepEqual([reading.workiq, reading.mcp], [true, [{ folder: "app", server: "workiq", tools: ["ask", "fetch"], changes: false }]]);

  // Changes brings the server and the tools that change, and goes with them.
  await openNew();
  await folder("app");
  await press(changesBox("app", "workiq"), true);
  assert.ok($("#worker-workiq").checked);
  assert.deepEqual(servers("app")[2], ["*workiq", "*ask", "*fetch", "*create_entity", "*do_action"]);
  await press(toolBox("app", "workiq", "do_action"), false);
  const [[, , changing]] = await send();
  assert.deepEqual(changing.mcp, [{ folder: "app", server: "workiq", tools: ["ask", "fetch", "create_entity"], changes: true }]);
  await openNew();
  await folder("app");
  await press(changesBox("app", "workiq"), true);
  await press(changesBox("app", "workiq"), false);
  assert.deepEqual(servers("app")[2], ["*workiq", "*ask", "*fetch"]);
  await press(serverBox("app", "workiq"), false);
  assert.deepEqual(servers("app")[2], ["workiq", "ask", "fetch"]);
}

/// Signed out of Work IQ, the dialog says how to sign in, and offers nothing that needs it.
async function signedOut() {
  await openNew({ workiq: false });
  assert.ok(!$("#worker-workiq-field").hidden);
  assert.ok($("#worker-workiq").closest("label").hidden);
  assert.match(words($("#worker-workiq-signin")), /proofkin auth login workiq --profile boss/);
  await folder("app");
  assert.deepEqual(servers("app")[2], ["-workiq", "-ask", "-fetch"]);
  assert.ok(changesBox("app", "workiq").disabled);
  assert.match(words(server("app", "workiq")), /needs your Work IQ sign-in/);
  assert.deepEqual(servers("app")[0], ["playwright", "browser_click", "browser_snapshot"]);
  const [[, , body]] = await send();
  assert.ok(!("workiq" in body) && !("mcp" in body));

  // A worker that has it keeps the choice, so that it can be taken off.
  await openEdit(full, { workiq: false });
  assert.ok(!$("#worker-workiq").closest("label").hidden);
  assert.ok(!$("#worker-workiq-signin").hidden);
  assert.deepEqual(servers("docs"), [["*workiq", "*ask", "*fetch"]]);
  await press(serverBox("docs", "workiq"), false);
  await press($("#worker-workiq"), false);
  answers[PATCH] = saved(full);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full",
    { mcp: [{ ...PLAYWRIGHT, tools: ["browser_snapshot"] }, TICKETS], workiq: false }]]);
}

/// Edit… opens with what the worker has, and sends each of them only when it changed.
async function editing() {
  await openEdit(full);
  assert.ok($("#worker-workiq").checked);
  assert.ok($("#worker-workiq-signin").hidden);
  assert.deepEqual(servers("app"), [["*playwright", "browser_click", "*browser_snapshot"], ["*tickets"], ["workiq", "ask", "fetch"]]);
  assert.deepEqual(servers("docs"), [["*workiq", "*ask", "*fetch"]]);
  assert.deepEqual(servers("plain"), null);
  assert.deepEqual(skills(), ["*code-review", "release"]);
  assert.deepEqual(await send(), [], "nothing changed");
  assert.ok(!$("#worker-dialog").open);

  await openEdit(full);
  await press(toolBox("app", "playwright", "browser_click"), true);
  await pick("#worker-skills", "code-review", false);
  answers[PATCH] = saved(full);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", {
    mcp: [PLAYWRIGHT, TICKETS, { folder: "docs", server: "workiq", tools: ["ask", "fetch"], changes: false }], skills: [],
  }]]);

  // The servers of a folder taken off go with it: they aren't a change of their own.
  await openEdit(full);
  await folder("docs", false);
  answers[PATCH] = saved(full);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { folders: ["app"] }]]);

  // What the folder no longer offers, or its owner deleted, shows, so that it can be taken off.
  const stale = {
    ...full, folders: ["app"], skills: ["code-review"], skills_gone: ["triage-notes"],
    mcp: [{ folder: "app", server: "gone", tools: ["x"], changes: false }, { ...PLAYWRIGHT, tools: ["browser_snapshot", "dropped"] },
      { folder: "data", server: "notes", changes: false }],
  };
  await openEdit(stale);
  assert.deepEqual(servers("app"), [["*playwright", "browser_click", "*browser_snapshot", "*dropped"], ["tickets"],
    ["workiq", "ask", "fetch"], ["*gone", "*x"]]);
  assert.match(words(server("app", "gone")), /gone · not offered now/);
  const chip = (...at) => words(toolBox(...at).closest("label"));
  assert.equal(chip("app", "playwright", "dropped"), "dropped (not offered now)");
  assert.equal(chip("app", "playwright", "browser_snapshot"), "browser_snapshot");
  assert.match(words($("#worker-folders-field")), /data folder has notes too.*takes it off/, "what saving servers does to those isn't a surprise");
  assert.deepEqual(skills(), ["*code-review", "*triage-notes", "release"], "those it has come first");
  assert.match(words($("#worker-skills")), /triage-notes \(deleted\)/);
  await press(serverBox("app", "gone"), false);
  await press(toolBox("app", "playwright", "dropped"), false);
  await pick("#worker-skills", "triage-notes", false);
  answers[PATCH] = saved(stale);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full",
    { mcp: [{ ...PLAYWRIGHT, tools: ["browser_snapshot"] }], skills: ["code-review"] }]]);

  // So are changes a folder now offers Work IQ without, and a tool named of a server that offers
  // every tool it has is offered.
  await openEdit({ ...full, mcp: [{ folder: "docs", server: "workiq", tools: ["ask", "create_entity"], changes: true },
    { ...TICKETS, tools: ["close"] }] });
  assert.ok(changesBox("docs", "workiq").checked);
  assert.match(words(changesBox("docs", "workiq").closest("label")), /changes in Microsoft 365 \(not offered now\)/);
  assert.equal(chip("docs", "workiq", "create_entity"), "create_entity (not offered now)");
  assert.equal(chip("app", "tickets", "close"), "close");
  // They go with that choice, so that what is left is for reading.
  await press(changesBox("docs", "workiq"), false);
  assert.deepEqual(servers("docs"), [["*workiq", "*ask", "fetch"]]);
  answers[PATCH] = saved(full);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { mcp: [{ ...TICKETS, tools: ["close"] },
    { folder: "docs", server: "workiq", tools: ["ask"], changes: false }] }]]);

  // An offer that narrows while the dialog is open isn't a change of the servers.
  await openEdit(full);
  answers["GET /api/workers"].folders = FOLDERS.map((f) => (f.name === "docs"
    ? { ...f, mcp: [{ ...f.mcp[0], tools: ["ask"] }] } : f));
  await page.loadWorkers();
  $("#worker-role").value = "Reviews";
  answers[PATCH] = saved(full);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { role: "Reviews" }]]);

  // One given every tool keeps those its folder has stopped offering, each to be taken off.
  const every = {
    ...full, folders: ["docs"], mcp: [{ folder: "docs", server: "workiq", changes: true }],
    mcp_gone: [{ folder: "docs", server: "workiq", all: false, tools: ["fetch", "create_entity"], changes: true }],
  };
  const asking = FOLDERS.map((f) => (f.name === "docs" ? { ...f, mcp: [{ ...f.mcp[0], tools: ["ask"] }] } : f));
  await openEdit(every, { folders: asking });
  assert.deepEqual(servers("docs"), [["*workiq", "*ask", "*fetch", "*create_entity"]]);
  assert.equal(chip("docs", "workiq", "fetch"), "fetch (not offered now)");
  assert.deepEqual(await send(), [], "as it is, nothing changed");
  await openEdit(every, { folders: asking });
  await press(toolBox("docs", "workiq", "fetch"), false);
  await press(changesBox("docs", "workiq"), false);
  answers[PATCH] = saved(every);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { mcp: [{ folder: "docs", server: "workiq", tools: ["ask"], changes: false }] }]]);

  // A server taken off while the save that gave it is on its way is taken off by the next Save.
  const plain = { ...full, mcp: [] };
  await openEdit(plain);
  await press(serverBox("app", "tickets"), true);
  answers[PATCH] = async (body) => {
    if (body.mcp.length) await press(serverBox("app", "tickets"), false);
    return { ...plain, ...body };
  };
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { mcp: [TICKETS] }]]);
  assert.ok($("#worker-dialog").open);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { mcp: [] }]]);
  assert.ok(!$("#worker-dialog").open);

  // One made private is still its owner's, but isn't followed: it says that, not that it was deleted.
  await openEdit({ ...bare, skills_gone: ["release"] });
  assert.deepEqual(skills(), ["*release", "code-review"]);
  assert.match(words($("#worker-skills")), /release \(private\)/);

  // A release sets them for its worker: they are read-only and never sent.
  const deployed = { ...full, name: "triage", release: { agent: "triage", version: "1.2.0", state: "running" } };
  await openEdit(deployed);
  assert.ok($("#worker-folders-field").hidden && $("#worker-skills-field").hidden);
  assert.match(words($("#worker-release")), /MCP servers ?playwright \(app\), tickets \(app\), workiq \(docs\)/);
  assert.match(words($("#worker-release")), /Skills ?code-review/);
  await press($("#worker-start"), true);
  answers["PATCH /api/workers/triage"] = saved(deployed);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/triage", { start_with_owner: true }]]);
}

/// The filter only hides skills: those ticked there still count and are saved, and a tick moves
/// neither its row nor the focus.
async function filteringSkills() {
  const shown = () => all("#worker-skills label").filter((row) => !row.hidden).map((row) => row.querySelector("input").value);
  const count = () => words($("#worker-skill-count"));
  const filter = async (text) => {
    $("#worker-skills-filter").value = text;
    await fire($("#worker-skills-filter"), "input");
  };
  const worker = { ...full, skills: ["release"] };
  await openEdit(worker);
  assert.deepEqual(shown(), ["release", "code-review"], "ticked first");
  assert.equal(count(), "1 of 2 ticked");
  await filter("a change REVIEW");
  assert.deepEqual(shown(), ["code-review"], "each word, in its name or what it does");
  assert.equal(count(), "1 of 2 ticked · 1 shown");
  const box = all("#worker-skills input").find((i) => i.value === "code-review");
  box.focus();
  await press(box, true);
  assert.equal(document.activeElement, box);
  assert.deepEqual(skills(), ["*release", "*code-review"]);
  assert.equal(count(), "2 of 2 ticked · 1 shown");
  await filter("nothing like it");
  assert.deepEqual(shown(), []);
  assert.equal(count(), "2 of 2 ticked · No skill matches “nothing like it”");
  answers[PATCH] = saved(worker);
  assert.deepEqual(await send(), [["PATCH", "/api/workers/full", { skills: ["release", "code-review"] }]]);

  // Typing in it alone is nothing to save or discard, and it is empty when the dialog opens again.
  await openNew();
  assert.equal($("#worker-skills-filter").value, "");
  assert.deepEqual(shown(), ["code-review", "release"]);
  await filter("cuts");
  await fire($("#worker-cancel"), "click");
  assert.ok(!$("#worker-dialog").open, "Cancel doesn't ask to discard a filter");
}

/// A refusal shows beside the field it names, in both dialogs, and what was chosen stays.
async function refusals() {
  const offered = "your folder 'docs' offers no MCP server 'workiq' now";
  const id = () => section("docs").id;
  for (const [title, begin] of [["new", async () => { await openNew(); await folder("app"); await folder("docs"); }], ["edit", () => openEdit(full)]]) {
    const refuse = (message) => { answers[title === "new" ? "POST /api/workers" : PATCH] = () => { throw new Error(message); }; };
    await begin();
    await press(serverBox("app", "workiq"), true);
    refuse(`mcp: ${offered}`);
    const before = JSON.stringify(FOLDERS.map((f) => servers(f.name)));
    assert.equal((await send()).length, 1, title);
    assert.ok($("#worker-dialog").open);
    assert.deepEqual(problems(), [id()], `${title}: under the folder it names`);
    assert.equal(words($(`#${id()}-problem`)), offered);
    assert.equal(document.activeElement, section("docs"));
    assert.equal(words($("#worker-error")), "");
    assert.equal(JSON.stringify(FOLDERS.map((f) => servers(f.name))), before);
    await press(serverBox("docs", "workiq"), !serverBox("docs", "workiq").checked);
    assert.deepEqual(problems(), [], `${title}: it goes once the servers change`);

    // One about servers that names no folder shown is under the folders.
    refuse("mcp: too many servers");
    await send();
    assert.deepEqual(problems(), ["worker-folders-field"]);

    await begin();
    await pick("#worker-skills", "release");
    refuse("skills: you have no skill 'release'");
    await send();
    assert.deepEqual(problems(), ["worker-skills-field"], title);
    assert.ok(skills().includes("*release"));
    await pick("#worker-skills", "release", false);
    assert.deepEqual(problems(), []);

    await begin();
    await press($("#worker-workiq"), true);
    await press($("#worker-start"), title === "edit");
    refuse("workiq: 'boss' isn't signed in to Work IQ, and its workers use its account");
    await send();
    assert.deepEqual(problems(), ["worker-workiq"], title);
  }
}

/// Run a factory agent: those with an active release go to their Deploy, the others say why not.
async function factoryAgents() {
  const rows = () => all("#worker-agents li").map((li) => [li.getAttribute("data-agent"), words(li.querySelector(".worker-agent-about")), Boolean(li.querySelector("button"))]);
  await openNew({ workers: [{ ...bare, name: "taken" }] });
  assert.match(words($("#worker-agents-field")), /^Run a factory agent/);
  assert.match(words($("#worker-agents-hint")), /makes a new worker named after the agent/);
  assert.deepEqual(rows(), [
    ["triage", "Release 1.2.0", true],
    ["scribe", "Not evaluated yet: open it to evaluate it", false],
    ["judge", "Evaluation failed: 2 of 5 cases failed", false],
    ["taken", "Release 2.0.0 · You have another worker named taken: Deploy is refused until you delete it", true],
  ], "a retired one isn't deployed again");
  $("#worker-role").value = "typed";
  const deploy = all("#worker-agents button")[0];
  assert.equal(deploy.getAttribute("aria-label"), "Deploy… triage");
  await fire(deploy, "click");
  assert.deepEqual([opened[0][0], opened[0][1] === deploy, opened[0][2]], ["triage", true, "deployments"]);
  assert.ok($("#worker-dialog").open);
  assert.equal($("#worker-role").value, "typed", "what was typed waits under it");

  // Edit… has no such part, and doesn't ask for the agents: a Deploy makes a worker of its own.
  let asks = 0;
  await openEdit(bare, { "GET /api/factory/agents": () => { asks += 1; return { agents: AGENTS }; } });
  assert.ok($("#worker-agents-field").hidden);
  assert.equal(asks, 0);
  // One that a worker runs is updated from its Deploy.
  const deployed = { ...bare, name: "triage", release: { agent: "triage", version: "1.1.0", state: "running" } };
  await openNew({ workers: [deployed] });
  assert.ok(!$("#worker-agents-field").hidden);
  assert.match(rows()[0][1], /^Release 1\.2\.0 · Your worker triage runs this agent: Deploy updates it$/);

  // None yet, and unreadable, are said apart. So for skills.
  await openNew({ "GET /api/factory/agents": { agents: [] }, "GET /api/skills": { skills: [] } });
  assert.match(words($("#worker-agents")), /no factory agents yet/);
  assert.match(words($("#worker-skills")), /None here yet/);
  assert.ok($("#worker-skills-find").hidden, "there is nothing to filter or count");
  const down = () => { throw new Error("busy"); };
  await openNew({ "GET /api/factory/agents": down, "GET /api/skills": down });
  assert.match(words($("#worker-agents")), /couldn't be read/);
  assert.match(words($("#worker-skills")), /couldn't be read/);
  // The skills a worker has still show.
  await openEdit(full, { "GET /api/skills": down });
  assert.deepEqual(skills(), ["*code-review"]);
  assert.doesNotMatch(words($("#worker-skills")), /not here/);
}

/// The row says what the worker has, and names a skill that went because its owner deleted it or made
/// it private: the agent's answer doesn't say which.
async function rows() {
  const has = async (worker) => {
    play({ workers: [worker] });
    await page.loadWorkers();
    const line = $("#worker-list").querySelector(".worker-has");
    return line && { text: words(line), titles: line.querySelectorAll("span").map((s) => s.getAttribute("title")) };
  };
  if ($("#worker-dialog").open) $("#worker-dialog").close();
  const everything = await has({ ...full, memory: { context: ["glossary"], lessons: null }, squads: ["qa"] });
  assert.equal(everything.text, "Work IQ · MCP: playwright (app), tickets (app), workiq (docs) · skills: code-review · memory: glossary · squads: #qa");
  // What its folders have stopped offering is said by the server it is of, folder by folder.
  const some = { all: false, tools: [], changes: false };
  const narrowed = await has({ ...bare, mcp: [...full.mcp, { ...TICKETS, folder: "docs" }], mcp_gone: [
    { ...some, folder: "app", server: "playwright", tools: ["browser_click", "browser_snapshot"] },
    { ...some, folder: "app", server: "tickets", all: true },
    { ...some, folder: "docs", server: "workiq", tools: ["create_entity"], changes: true },
  ] });
  assert.equal(narrowed.text, "MCP: playwright (app: browser_click and browser_snapshot not offered now), "
    + "tickets (app: not offered now, docs), workiq (docs: changes not offered now)");
  assert.match(narrowed.titles[0], /Its tasks go without what your folders don't offer now/);
  assert.equal(await has(bare), null);
  const { skills: _, skills_gone: __, ...older } = bare;
  assert.equal(await has(older), null, "nor from an answer without skills");
  // The one that went is named whether the agent still lists it among its skills or not.
  for (const listed of [["code-review", "triage-notes"], ["code-review"]]) {
    const gone = await has({ ...bare, skills: listed, skills_gone: ["triage-notes"] });
    assert.equal(gone.text, "skills: code-review, triage-notes (deleted or private)");
    assert.match(gone.titles[0], /You deleted triage-notes or made it private, so it no longer follows it/);
  }
}

(async () => {
  for (const cases of [newWorker, workiqServer, signedOut, editing, filteringSkills, refusals, factoryAgents, rows]) await cases();
  console.log("ok: a worker gets just the Work IQ, MCP servers and skills its owner ticks, and its row says what it has");
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
