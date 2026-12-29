// A digital worker's folder that its owner doesn't share (issue #4327), run by tests/ui.rs:
// ui/workers.js on ui/index.html's own Settings page and worker dialog, with app.js's own
// helpers, on the small fake page of tests/fake-page.cjs. The agent's answers are played here.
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
const state = { me: null, peers: [], squads: [], knowledge: [] };
const page = loadApp({ document, Node, HTMLElement: Element, console, state, ICONS: {} },
  statement("const availabilityPending"), statement("const availabilityErrors"), statement("const ACCESS_SHORT"));
Object.assign(page, {
  toast: (text, kind = "") => toasts.push([text, kind]),
  avatar: () => null, icon: () => null, renderMeAvatar() {}, stamp: (ms) => `T${ms}`,
  deferWhileHidden: () => false,
  api: async (route, options = {}) => {
    const method = options.method ?? "GET";
    if (method !== "GET") requests.push([method, route, ...(options.body ? [JSON.parse(options.body)] : [])]);
    const answer = answers[`${method} ${route.replace("?accounts=true", "")}`];
    assert.ok(answer, `${method} ${route} is expected`);
    return structuredClone(typeof answer === "function" ? await answer() : answer);
  },
});
mountSettings(index);
for (const id of ["worker-dialog", "worker-view-dialog"]) mount(index, "dialog", `id="${id}"`);
for (const file of ["models.js", "menu.js", "workers.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), page, { filename: file });
}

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
const warnings = (place) => notes(place).map((n) => words(n.querySelector("span")));
const takeOff = (place, i = 0) => notes(place)[i].querySelector("button");
const error = (place, i = 0) => {
  const said = notes(place)[i].querySelector(".form-error");
  if (said) assert.equal(said.getAttribute("role"), "alert");
  return said && words(said);
};
const folders = () => $("#worker-folders").querySelectorAll("input").map((i) => `${i.checked ? "*" : ""}${i.value}`);
const warning = (f) => `Warning: you don't share ${f.name}: it shares it on its own (${f.path})`;
const settle = () => new Promise((resolve) => setImmediate(resolve));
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
    // Listed as the dialog lists its folders: the owner's first.
    const shown = place === "row" ? [DESK, docs] : [docs, DESK];
    assert.deepEqual(warnings(place), shown.map(warning), place);
    assert.equal(words(notes(place)[0].querySelector("strong")), "Warning:", "said in words, not by color alone");
    const button = takeOff(place, place === "row" ? 0 : 1);
    assert.equal(button.localName, "button");
    assert.equal(button.getAttribute("type"), "button", "it doesn't submit the dialog");
    assert.equal(words(button), "Take it off");
    assert.equal(button.getAttribute("aria-label"), "Take it off: desk, from reader");
  }
  assert.deepEqual(folders(), ["*site", "*docs", "*desk"]);
  assert.doesNotMatch(words($("#worker-folders")), /you no longer share it/, "it is said once");
  const ids = document.querySelectorAll(".worker-unshared button").map((b) => b.id);
  assert.equal(new Set(ids).size, 4);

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
  await tick("lab", false);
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
  assert.deepEqual(folders(), ["site", "*docs", "lab"], "the other choices stay, an unticked folder too");
  assert.equal($("#worker-role").value, "reads mail");
  for (const place of ["row", "edit"]) assert.deepEqual(warnings(place), [warning(LAB)], place);
  assert.equal(document.activeElement, takeOff("edit"));

  // Save sends the other changes, without the folder that is off already.
  requests.length = 0;
  answers["PATCH /api/workers/reader"] = worker([at("docs", "/src/docs", true)], { role: "reads mail" });
  await fire($("#worker-form"), "submit");
  assert.deepEqual(requests, [["PATCH", "/api/workers/reader", { role: "reads mail", folders: ["docs"] }]]);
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
  assert.deepEqual(folders(), ["*docs", "*site"]);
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

(async () => {
  for (const cases of [warned, asText, fromTheRow, fromEdit, refused, deployed, inTurn, refreshed, whileSaving]) await cases();
  console.log("ok: a folder only the worker shares is warned of on its row and in Edit…, and Take it off takes it off from both");
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
