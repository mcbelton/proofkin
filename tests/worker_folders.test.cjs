// A digital worker's folder that its owner doesn't share (issues #4327 and #4549), run by
// tests/ui.rs: ui/workers.js and ui/start.js on ui/index.html's own Settings page, worker dialog
// and Get started, with app.js's own helpers, on the small fake page of tests/fake-page.cjs. The
// agent's answers and the window's address are played here.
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
  for (const field of this.querySelectorAll("input")) {
    delete field._value;
    delete field._checked;
  }
};

const toasts = [];
const requests = [];
let answers = {};
const state = { me: null, peers: [], trusted: [], squads: [], knowledge: [] };
const stored = new Map();
const localStorage = {
  getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, String(v)), removeItem: (k) => stored.delete(k),
};
const page = loadApp({ document, Node, HTMLElement: Element, console, state, ICONS: {}, localStorage },
  statement("const availabilityPending"), statement("const availabilityErrors"), statement("const ACCESS_SHORT"));
Object.assign(page, {
  toast: (text, kind = "") => toasts.push([text, kind]),
  avatar: () => null, icon: () => null, renderMeAvatar() {}, stamp: (ms) => `T${ms}`,
  deferWhileHidden: () => false, readsShown() {}, loadGithub: async () => {},
  api: async (route, options = {}) => {
    const method = options.method ?? "GET";
    if (method !== "GET") requests.push([method, route, ...(options.body ? [JSON.parse(options.body)] : [])]);
    const answer = answers[`${method} ${route.replace("?accounts=true", "")}`] ?? (route === "/api/start" ? STARTED : null);
    assert.ok(answer, `${method} ${route} is expected`);
    return structuredClone(typeof answer === "function" ? await answer() : answer);
  },
});
mountSettings(index);
for (const id of ["worker-dialog", "worker-view-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
mount(index, "a", 'class="btn small" id="start-open"');
mount(index, "section", 'class="start-page" id="start"');
for (const file of ["models.js", "menu.js", "workers.js", "start.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), page, { filename: file });
}
page.guardDialog($("#worker-dialog"));
// Set up more, under the steps, isn't looked at here.
page.startMoreRender = () => {};

/// GET /api/start of an owner whose steps are done, who shares folders already.
const STARTED = {
  show: false, accounts: [], scopes: [],
  facts: {
    profile: "boss", providers: ["copilot"], github: null, folders: [{ name: "site", repo: null, checks: { test: "npm test" } }],
    here: true, limits: "tasks at once: 2", workers: [], invites: 0, sessions: 1,
  },
  steps: ["provider", "github", "repository", "machines", "build"].map((id) => ({
    id, title: `Step ${id}`, why: `Why ${id}.`, done: true, detail: "Done",
  })),
};

// The window: its address, and hashchange after it changes, as the browser does.
const SETTINGS = "#settings/workers";
let hash = SETTINGS;
let onHash = [];
const win = {
  location: {
    get hash() { return hash; },
    set hash(next) {
      if (next === hash) return;
      hash = next;
      setImmediate(() => {
        const calls = onHash;
        onHash = calls.filter(({ once }) => !once);
        for (const { fn } of calls) fn();
      });
    },
  },
  addEventListener: (type, fn, options) => { if (type === "hashchange") onHash.push({ fn, once: options?.once }); },
};
page.initStart(win);

const LIST = "GET /api/workers";
const HTML = "<img src=x onerror=alert(1)>";
const at = (name, where, shared) => ({ name, path: where, shared_by_owner: shared });
/// A worker that works in `shares`.
const worker = (shares, rest = {}) => ({
  name: "reader", id: "w1", role: "reads", providers: ["copilot"], models: {}, mcp: [], workiq: false,
  memory: { context: [], lessons: null, retention_days: 90 }, squads: [], start_with_owner: false, paused: false,
  release: null, process: null, online: false, data_folder: "/data/reader",
  folders: shares.map((f) => f.name), folder_shares: shares, ...rest,
});
const SITE = at("site", "/src/site", true);
const DESK = at("desk", "/moved/desk", false);
const LAB = at("lab", "/moved/lab", false);
const list = (...workers) => ({
  profile: "boss", owner: null, can_own: true, workers, gh_accounts: [],
  signed_in: [{ provider: "copilot", account: "ada" }],
  folders: [{ name: "site", path: "/src/site", max_access: "full" }, { name: "docs", path: "/src/docs", max_access: "read-only" }],
});
const route = (folder) => `/api/workers/reader/folders/${encodeURIComponent(folder)}`;
const DELETE = (folder) => `DELETE ${route(folder)}`;

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const PLACES = { row: "#worker-list", edit: "#worker-dialog" };
const notes = (place) => $(PLACES[place]).querySelectorAll(".worker-unshared");
const warnings = (place) => notes(place).map((n) => words(n.querySelector(".worker-unshared-what")));
const takeOff = (place, i = 0) => notes(place)[i].querySelector("button");
const error = (place, i = 0) => {
  const said = notes(place)[i].querySelector(".form-error");
  if (said) assert.equal(said.getAttribute("role"), "alert");
  return said && words(said);
};
const shareIt = (place, i = 0) => notes(place)[i].querySelectorAll("button")[1];
/// The folders with a checkbox in the dialog, * for those ticked.
const folders = () => $("#worker-folders").querySelectorAll("input[data-worker-folder]").map((i) => `${i.checked ? "*" : ""}${i.value}`);
const warning = (f) => `Only reader shares ${f.name} ${f.path}`;
const settle = async () => {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
/// An answer that waits until it is let go.
function held() {
  let done;
  const promise = new Promise((resolve, reject) => { done = { resolve, reject }; });
  return { answer: () => promise, ...done };
}
async function show(w) {
  if ($("#worker-dialog").open) $("#worker-dialog").close();
  answers = { [LIST]: list(w) };
  await page.loadWorkers();
  toasts.length = 0;
  requests.length = 0;
}
async function edit(w) {
  await show(w);
  $("#worker-edit-reader").focus();
  await fire($("#worker-edit-reader"), "click");
  assert.ok($("#worker-dialog").open);
}
const type = async (selector, text) => {
  $(selector).value = text;
  await fire($(selector), "input");
};
const tick = async (value, on) => {
  const box = $("#worker-folders").querySelectorAll("input").find((i) => i.value === value);
  box.checked = on;
  await fire(box, "change");
};

async function warned() {
  // One of the owner's by name, at another path, isn't the owner's.
  const docs = at("docs", "/elsewhere/docs", false);
  await edit(worker([SITE, DESK, docs]));
  for (const place of ["row", "edit"]) {
    assert.deepEqual(warnings(place), [DESK, docs].map(warning), place);
    assert.equal(words(notes(place)[0].querySelector("strong")), "Only reader shares desk", "said in words, not by color alone");
    const why = notes(place).map((n) => words(n.querySelector(".worker-unshared-why")));
    assert.equal(why[0], "It isn't one of your shared folders: reader can still use the files here, with its own access, and changes to your folders don't reach it.");
    assert.match(why[1], /^Your docs is another folder: reader can still use the files here/);
    const share = shareIt(place);
    assert.equal(share.getAttribute("type"), "button", "it doesn't submit the dialog");
    assert.equal(words(share), "Share it as yours…");
    assert.equal(share.getAttribute("aria-label"), "Share it as yours…: desk, from reader");
    const button = takeOff(place);
    assert.equal(button.localName, "button");
    assert.equal(button.getAttribute("type"), "button", "it doesn't submit the dialog");
    assert.equal(words(button), "Take it off");
    assert.equal(button.getAttribute("aria-label"), "Take it off: desk, from reader");
  }
  assert.deepEqual(folders(), ["*site"], "no checkbox for those only the worker shares");
  assert.doesNotMatch(words($("#worker-folders")), /you no longer share it/, "it is said once");
  const ids = document.querySelectorAll(".worker-unshared button").map((b) => b.id);
  assert.equal(new Set(ids).size, 8);

  // A long path is shortened, with the whole one as its tooltip and for a screen reader.
  const long = at("deep", "/srv/teams/platform/checkouts/2026/reader/desk", false);
  await edit(worker([long]));
  for (const place of ["row", "edit"]) {
    const [short, whole] = notes(place)[0].querySelector(".worker-unshared-what").querySelectorAll("span");
    assert.match(words(short), /^\/.*….*desk$/);
    assert.equal(short.getAttribute("title"), long.path);
    assert.equal(short.getAttribute("aria-hidden"), "true");
    assert.deepEqual([whole.className, words(whole)], ["visually-hidden", long.path]);
  }

  // None for a folder its owner shares, for an answer without the field, or in New worker.
  for (const w of [worker([SITE]), worker([SITE], { folder_shares: undefined })]) {
    await edit(w);
    assert.deepEqual([...warnings("row"), ...warnings("edit")], []);
  }
  await show(worker([DESK]));
  await fire($("#add-worker-btn"), "click");
  assert.deepEqual(warnings("edit"), []);
}

async function asText() {
  const odd = at(HTML, "/srv/<b>bold</b>", false);
  await edit(worker([odd]));
  for (const place of ["row", "edit"]) {
    assert.deepEqual(warnings(place), [warning(odd)]);
    assert.equal(takeOff(place).getAttribute("aria-label"), `Take it off: ${HTML}, from reader`);
    assert.equal($(PLACES[place]).querySelector("img, b"), null);
  }
  answers[DELETE(HTML)] = worker([]);
  await fire(takeOff("edit"), "click");
  assert.deepEqual(requests, [["DELETE", "/api/workers/reader/folders/%3Cimg%20src%3Dx%20onerror%3Dalert(1)%3E"]]);
}

async function fromTheRow() {
  await show(worker([SITE, DESK, LAB]));
  const reply = held();
  answers[DELETE("desk")] = reply.answer;
  takeOff("row").focus();
  const click = fire(takeOff("row"), "click");
  await settle();
  const busy = () => {
    const button = takeOff("row");
    assert.equal(words(button), "Taking it off…");
    assert.equal(button.getAttribute("aria-label"), "Taking it off…: desk, from reader");
    assert.equal(button.getAttribute("aria-disabled"), "true");
    assert.equal(document.activeElement, button, "it keeps the focus");
    assert.equal(words(takeOff("row", 1)), "Take it off", "the other folder's isn't busy");
  };
  busy();
  // The row drawn again meanwhile, by a live event, still says so; another click does nothing.
  await page.loadWorkers();
  busy();
  await fire(takeOff("row"), "click");
  assert.deepEqual(requests, [["DELETE", route("desk")]]);

  // A read that began before it was taken off doesn't bring it back.
  const late = held();
  answers[LIST] = late.answer;
  const reading = page.loadWorkers();
  reply.resolve(worker([SITE, LAB]));
  await click;
  late.resolve(list(worker([SITE, DESK, LAB])));
  await reading;
  assert.deepEqual(warnings("row"), [warning(LAB)]);
  assert.match(words($("#worker-list")), /works in its data folder, site, lab/);
  assert.deepEqual(toasts, [["Took desk off reader. Its files stay where they are", ""]]);
  assert.equal(document.activeElement, takeOff("row"), "the focus goes on to the next one");
  answers[DELETE("lab")] = worker([SITE]);
  await fire(takeOff("row"), "click");
  assert.deepEqual(warnings("row"), []);
  assert.equal(document.activeElement, $("#worker-edit-reader"), "after the last, to the worker's Edit…");
}

async function fromEdit() {
  await edit(worker([SITE, DESK, LAB]));
  await type("#worker-role", "reads mail");
  await tick("docs", true);
  const reply = held();
  answers[DELETE("desk")] = reply.answer;
  takeOff("edit").focus();
  const click = fire(takeOff("edit"), "click");
  await settle();
  assert.equal(words(takeOff("edit")), "Taking it off…");
  assert.equal(document.activeElement, takeOff("edit"));
  // What is changed while it runs stays too.
  await tick("site", false);
  reply.resolve(worker([SITE, LAB]));
  await click;
  assert.ok($("#worker-dialog").open);
  assert.deepEqual(folders(), ["site", "*docs"], "the other choices stay, an unticked folder too");
  assert.equal($("#worker-role").value, "reads mail");
  for (const place of ["row", "edit"]) assert.deepEqual(warnings(place), [warning(LAB)], place);
  assert.equal(document.activeElement, takeOff("edit"));

  // Save sends the other changes, without the folder that is off already, and keeps the one that
  // only the worker shares.
  requests.length = 0;
  answers["PATCH /api/workers/reader"] = worker([at("docs", "/src/docs", true), LAB], { role: "reads mail" });
  await fire($("#worker-form"), "submit");
  assert.deepEqual(requests, [["PATCH", "/api/workers/reader", { role: "reads mail", folders: ["docs", "lab"] }]]);
  assert.ok(!$("#worker-dialog").open);

  // Taking one off isn't itself a change left to save.
  await edit(worker([SITE, DESK]));
  answers[DELETE("desk")] = worker([SITE]);
  takeOff("edit").focus();
  await fire(takeOff("edit"), "click");
  assert.equal($("#worker-dialog").hasUnsavedChanges(), false);
  assert.ok($("#worker-folders").contains(document.activeElement), "the focus stays with the folders");
}

async function refused() {
  for (const place of ["row", "edit"]) {
    await edit(worker([DESK, LAB]));
    if (place === "row") $("#worker-dialog").close();
    else await type("#worker-role", "typed");
    answers[DELETE("desk")] = () => { throw new Error("the agent is stopping"); };
    takeOff(place).focus();
    await fire(takeOff(place), "click");
    assert.equal(error(place), "the agent is stopping");
    assert.equal(error(place, 1), null, "only beside its folder");
    assert.equal(words(takeOff(place)), "Take it off");
    assert.equal(takeOff(place).getAttribute("aria-disabled"), null);
    assert.equal(document.activeElement, takeOff(place));
    assert.deepEqual(toasts, []);
    if (place === "edit") assert.equal($("#worker-role").value, "typed");
    // Tried again, what it said goes at once.
    const reply = held();
    answers[DELETE("desk")] = reply.answer;
    const click = fire(takeOff(place), "click");
    await settle();
    assert.equal(error(place), null);
    reply.resolve(worker([LAB]));
    await click;
    assert.deepEqual(warnings(place), [warning(LAB)]);
  }

  // The reply is lost, but the folder is off: both show what the worker has now.
  await edit(worker([SITE, DESK]));
  answers[DELETE("desk")] = () => {
    answers[LIST] = list(worker([SITE]));
    throw new Error("the agent didn't answer");
  };
  await fire(takeOff("edit"), "click");
  assert.deepEqual([...warnings("row"), ...warnings("edit")], []);
  assert.deepEqual(folders(), ["*site", "docs"]);
  assert.deepEqual(toasts, [["the agent didn't answer", "error"]]);
}

async function deployed() {
  // A release's worker shows its folders read-only: the warning is there with them.
  const release = { agent: "triage", version: "1.2.0", state: "running" };
  await edit(worker([SITE, DESK], { release }));
  assert.ok($("#worker-folders-field").hidden);
  assert.deepEqual(warnings("edit"), [warning(DESK)], "once, not in the hidden checkboxes too");
  assert.ok($("#worker-release").contains(takeOff("edit")));
  $("#worker-workiq").checked = true;
  answers[DELETE("desk")] = worker([SITE], { release });
  takeOff("edit").focus();
  await fire(takeOff("edit"), "click");
  assert.deepEqual(warnings("edit"), []);
  assert.match(words($("#worker-release")), /its data folder, site(?!, desk)/);
  assert.ok($("#worker-workiq").checked, "the other edit stays");
  assert.ok($("#worker-release").contains(document.activeElement));
}

async function inTurn() {
  // Each answer is all of the worker, so its changes wait for one another.
  await edit(worker([SITE, DESK, LAB]));
  await type("#worker-role", "reads mail");
  await tick("docs", true);
  const [first, second] = [held(), held()];
  answers[DELETE("desk")] = first.answer;
  answers[DELETE("lab")] = second.answer;
  answers["PATCH /api/workers/reader"] = worker([SITE, at("docs", "/src/docs", true)], { role: "reads mail" });
  const clicks = [fire(takeOff("row", 0), "click"), fire(takeOff("row", 1), "click"), fire($("#worker-form"), "submit")];
  await settle();
  assert.deepEqual(requests, [["DELETE", route("desk")]]);
  assert.deepEqual([0, 1].map((i) => words(takeOff("row", i))), ["Taking it off…", "Taking it off…"]);
  first.resolve(worker([SITE, LAB]));
  await settle();
  assert.deepEqual(requests.slice(1), [["DELETE", route("lab")]]);
  second.resolve(worker([SITE]));
  await Promise.all(clicks);
  assert.deepEqual(requests.slice(2), [["PATCH", "/api/workers/reader", { role: "reads mail", folders: ["site", "docs"] }]]);
  assert.deepEqual(warnings("row"), []);
  assert.ok(!$("#worker-dialog").open);

  // One that fails doesn't hold up the next.
  await show(worker([DESK, LAB]));
  answers[DELETE("desk")] = () => { throw new Error("the agent is stopping"); };
  answers[DELETE("lab")] = worker([DESK]);
  await Promise.all([fire(takeOff("row", 0), "click"), fire(takeOff("row", 1), "click")]);
  assert.deepEqual(requests, [["DELETE", route("desk")], ["DELETE", route("lab")]]);
  assert.deepEqual(warnings("row"), [warning(DESK)]);
}

async function refreshed() {
  // Its owner stops sharing one, and it loses another, while its Edit… is open.
  await edit(worker([SITE, LAB]));
  await type("#worker-role", "typed");
  await tick("docs", true);
  const now = list(worker([at("site", "/src/site", false)]));
  now.folders = [{ name: "docs", path: "/src/docs", max_access: "read-only" }];
  answers[LIST] = now;
  await page.loadWorkers();
  assert.deepEqual(folders(), ["*docs"]);
  assert.deepEqual(warnings("edit"), [warning(SITE)]);
  assert.equal($("#worker-role").value, "typed");
}

async function whileSaving() {
  // Its owner stops sharing one that is saved, and another is ticked, before the answer comes.
  await edit(worker([SITE]));
  await tick("docs", true);
  const reply = held();
  answers["PATCH /api/workers/reader"] = reply.answer;
  const save = fire($("#worker-form"), "submit");
  await settle();
  await type("#worker-role", "typed");
  reply.resolve(worker([at("docs", "/src/docs", true)]));
  await save;
  assert.ok($("#worker-dialog").open);
  assert.match($("#worker-error").textContent, /^Saved, but not what you changed/);
  assert.deepEqual(folders(), ["site", "*docs"], "the folder it lost isn't ticked");
  requests.length = 0;
  answers["PATCH /api/workers/reader"] = worker([at("docs", "/src/docs", true)], { role: "typed" });
  await fire($("#worker-form"), "submit");
  assert.deepEqual(requests, [["PATCH", "/api/workers/reader", { role: "typed" }]], "nor asked for again");

  // What is ticked or unticked meanwhile stays, to save next.
  await edit(worker([SITE, LAB]));
  await type("#worker-role", "typed");
  const next = held();
  answers["PATCH /api/workers/reader"] = next.answer;
  const saving = fire($("#worker-form"), "submit");
  await settle();
  await tick("docs", true);
  await tick("site", false);
  next.resolve(worker([SITE], { role: "typed" }));
  await saving;
  assert.deepEqual(folders(), ["site", "*docs"]);
}

async function kept() {
  // Edit… lists the MCP servers of a folder only the worker shares, and Save keeps both.
  const own = { folder: "desk", server: "files", tools: ["read", "list"], workiq: false, changes: false };
  const site = { folder: "site", server: "browser", tools: ["click"], workiq: false, changes: false };
  const offer = { server: "browser", tools: ["click", "look"], workiq: false, changes: false };
  const offered = (...workers) => {
    const now = list(...workers);
    now.folders[0].mcp = [offer];
    return now;
  };
  const has = worker([SITE, DESK], { mcp: [own, site] });
  const open = async () => {
    await show(has);
    answers[LIST] = offered(has);
    await page.loadWorkers();
    await fire($("#worker-edit-reader"), "click");
  };
  await open();
  assert.equal(words($("#worker-folders").querySelector(".worker-unshared-servers")),
    "MCP servers here: files (read, list). Save keeps the folder and its servers as they are.");
  assert.equal($("#worker-list").querySelector(".worker-unshared-servers"), null, "only in Edit…");
  const boxes = $("#worker-folders").querySelectorAll("input").map((i) => i.value);
  assert.ok(!boxes.includes("desk") && !boxes.includes("files"), `no checkbox for either: ${boxes}`);
  assert.equal($("#worker-dialog").hasUnsavedChanges(), false);
  await type("#worker-role", "reads mail");
  await tick("docs", true);
  answers["PATCH /api/workers/reader"] = worker([SITE, DESK, at("docs", "/src/docs", true)], { role: "reads mail", mcp: [own, site] });
  await fire($("#worker-form"), "submit");
  assert.deepEqual(requests, [["PATCH", "/api/workers/reader", { role: "reads mail", folders: ["site", "docs", "desk"] }]],
    "the servers aren't sent, so all stay");

  // The agent can't keep them with other changes to the servers: said, and nothing is sent.
  await open();
  const server = $("#worker-folders").querySelector('[data-worker-server="browser"]').querySelector("input");
  server.checked = false;
  await fire(server, "change");
  await fire($("#worker-form"), "submit");
  assert.deepEqual(requests, []);
  assert.ok($("#worker-dialog").open);
  assert.match(words($("#worker-form").querySelector('[data-problem-for="worker-folders-field"]')),
    /can't be saved while desk, which only reader shares, has servers: they would be lost/);
  $("#worker-dialog").close();

  // One its owner's folder gave it isn't offered to its tasks while its owner doesn't share that.
  const docs = at("docs", "/elsewhere/docs", false);
  const mail = (folder) => ({ folder, server: "workiq", tools: ["ask"], workiq: true, changes: false });
  const gone = ({ folder, server, tools }) => ({ folder, server, tools, changes: false, all: true });
  const mails = [mail("desk"), mail("docs")];
  await edit(worker([DESK, docs], { mcp: [own, ...mails], mcp_gone: mails.map(gone) }));
  assert.deepEqual($("#worker-folders").querySelectorAll(".worker-unshared-servers").map(words), [
    "MCP servers here: files (read, list); workiq: not offered (you don't share desk). Save keeps the folder and its servers as they are.",
    "MCP servers here: workiq: not offered (you don't share this folder). Save keeps the folder and its servers as they are.",
  ]);
  assert.equal($("#worker-dialog").hasUnsavedChanges(), false);

  // While its owner's other folder by that name offers some of it, only the rest isn't offered.
  const part = (tools, changes, lost) => worker([docs], {
    mcp: [{ ...mail("docs"), tools, changes: true }], mcp_gone: [{ folder: "docs", server: "workiq", all: false, tools: lost, changes }],
  });
  for (const [w, said] of [
    [part(["ask", "fetch"], false, ["fetch"]), "workiq (ask, and it may make changes; fetch not offered now)"],
    [part(["ask", "create_entity"], true, ["create_entity"]), "workiq (ask; changes not offered now)"],
    [part(null, false, ["fetch"]), "workiq (every tool it has, and it may make changes; fetch not offered now)"],
  ]) {
    await edit(w);
    assert.equal(words($("#worker-folders").querySelector(".worker-unshared-servers")),
      `MCP servers here: ${said}. Save keeps the folder and its servers as they are.`);
  }
}

const field = (name) => $(`#start-${name}`);
/// The form that shares a folder is open and filled in with `folder`, and sent nothing.
function filledIn(folder) {
  assert.equal(hash, "#start");
  assert.ok(!$("#worker-dialog").open && !$("#start").hidden);
  assert.deepEqual([field("name").value, field("path").value, field("checks").value], [folder.name, folder.path, ""]);
  assert.equal(document.activeElement, field("path"));
  assert.match(words(field("share-note")), new RegExp(`^Only reader shares ${folder.name}\\..*Nothing is shared until you choose Share folder\\.$`));
  assert.equal(document.querySelectorAll("#start-folder-fields").length, 1, "the one form there is");
  assert.deepEqual(requests, []);
}

async function shared() {
  for (const place of ["row", "edit"]) {
    await (place === "row" ? show : edit)(worker([SITE, DESK]));
    await fire(shareIt(place), "click");
    await settle();
    filledIn(DESK);
    assert.ok(field("replaces").hidden);
    assert.equal(stored.size, 0, "Get started wasn't begun by it");
    // Cancel shares nothing, and goes back to the worker.
    await fire(field("share-cancel"), "click");
    await settle();
    assert.equal(hash, SETTINGS);
    assert.equal(document.activeElement, $("#worker-edit-reader"));
    assert.deepEqual(requests, []);
    assert.deepEqual(warnings("row"), [warning(DESK)]);

    // A refusal stays on the form, with what was typed.
    await fire(shareIt("row"), "click");
    await settle();
    field("checks").value = "test=npm test";
    answers["POST /api/start/folder"] = () => { throw new Error("no such folder"); };
    await fire(field("link"), "click");
    assert.equal(words(field("repo-error")), "no such folder");
    assert.deepEqual([field("name").value, field("path").value, field("checks").value], ["desk", DESK.path, "test=npm test"]);
    requests.length = 0;

    // Confirmed, it is the owner's too: the warning goes.
    answers["POST /api/start/folder"] = { name: "desk", path: DESK.path };
    const now = list(worker([SITE, at("desk", DESK.path, true)]));
    now.folders.push({ name: "desk", path: DESK.path, max_access: "workspace-write" });
    answers[LIST] = now;
    await fire(field("link"), "click");
    await settle();
    assert.deepEqual(requests.map(([method, to, { name, path: where }]) => [method, to, name, where]),
      [["POST", "/api/start/folder", "desk", DESK.path]]);
    assert.equal(hash, SETTINGS);
    assert.deepEqual(warnings("row"), []);
    assert.equal(document.activeElement, $("#worker-edit-reader"));
    await fire($("#worker-edit-reader"), "click");
    assert.deepEqual(folders(), ["*site", "docs", "*desk"], "with a checkbox, as the owner's others");
  }

  // Get started opened by itself has its own form back.
  $("#worker-dialog").close();
  win.location.hash = "#start";
  await settle();
  assert.equal(field("share-note"), null);
  assert.equal(field("path"), null, "its step is done");
  win.location.hash = SETTINGS;
  await settle();
  stored.clear();
}

async function sharedOverAnother() {
  // The owner shares another folder by its name: the form says that sharing this one replaces it.
  await show(worker([at("docs", "/elsewhere/docs", false)]));
  await fire(shareIt("row"), "click");
  await settle();
  assert.match(words(field("replaces")), /^You already share another folder as docs \(\/src\/docs\)\. Sharing this one replaces it/);
  await type("#start-name", "reader-docs");
  assert.ok(field("replaces").hidden, "another name replaces nothing");
  await type("#start-name", "docs");
  assert.ok(!field("replaces").hidden);
  await fire(field("share-cancel"), "click");
  await settle();
  assert.deepEqual(requests, []);

  // The steps drawn again keep what was typed, and the warning is about that.
  const redraw = async (limits) => {
    const before = field("name");
    answers["GET /api/start"] = { ...STARTED, facts: { ...STARTED.facts, limits } };
    await page.startLoad();
    assert.notEqual(field("name"), before, "the form was drawn again");
  };
  await show(worker([DESK]));
  await fire(shareIt("row"), "click");
  await settle();
  assert.ok(field("replaces").hidden);
  await type("#start-name", "site");
  await redraw("tasks at once: 3");
  assert.equal(field("name").value, "site");
  assert.ok(!field("replaces").hidden);
  assert.match(words(field("replaces")), /^You already share another folder as site \(\/src\/site\)/);
  await type("#start-name", "desk");
  await redraw("tasks at once: 4");
  assert.ok(field("replaces").hidden);
  await fire(field("share-cancel"), "click");
  await settle();
}

async function sharedWithUnsavedEdits() {
  const answer = async (value) => {
    assert.ok($("#confirm-dialog").open, "it asks first");
    $("#confirm-dialog").returnValue = value;
    $("#confirm-dialog").close();
    await settle();
  };
  await edit(worker([SITE, DESK]));
  await type("#worker-role", "typed");
  await fire(shareIt("edit"), "click");
  await answer("");
  assert.ok($("#worker-dialog").open);
  assert.equal($("#worker-role").value, "typed");
  assert.equal(hash, SETTINGS);
  // Kept open, closing it later opens no form.
  $("#worker-dialog").close();
  await settle();
  assert.equal(hash, SETTINGS);

  await edit(worker([SITE, DESK]));
  await type("#worker-role", "typed");
  await fire(shareIt("edit"), "click");
  await answer("ok");
  filledIn(DESK);
  await fire(field("share-cancel"), "click");
  await settle();
}

(async () => {
  for (const cases of [
    warned, asText, fromTheRow, fromEdit, refused, deployed, inTurn, refreshed, whileSaving, kept, shared,
    sharedOverAnother, sharedWithUnsavedEdits,
  ]) await cases();
  console.log("ok: a folder only the worker shares says so on its row and in Edit…, Take it off takes it off from both, Save keeps it, and Share it as yours… opens the form that shares a folder, filled in");
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
