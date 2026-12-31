// Edit… on a digital worker (issue #4325), run by tests/ui.rs: ui/workers.js on ui/index.html's
// own Settings page and worker dialog, with app.js's own helpers, on the small fake page of
// tests/fake-page.cjs. The agent's answers and the confirm dialog's are played here.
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

// Each focus, with whether it leaves the page's scroll as it is.
const focuses = [];
const plainFocus = Element.prototype.focus;
Element.prototype.focus = function focus(options) {
  focuses.push([this.id, Boolean(options?.preventScroll)]);
  plainFocus.call(this);
};

const toasts = [];
const requests = [];
const confirms = [];
const opened = [];
let confirmed = true;
let answers = {};
const state = { me: null, peers: [], squads: [], knowledge: null };
const page = loadApp({ document, Node, HTMLElement: Element, console, state, ICONS: {} },
  statement("const availabilityPending"), statement("const availabilityErrors"), statement("const ACCESS_SHORT"));
Object.assign(page, {
  toast: (text, kind = "") => toasts.push([text, kind]),
  avatar: () => null, icon: () => null, renderMeAvatar() {}, stamp: (ms) => `T${ms}`,
  deferWhileHidden: () => false,
  confirmDialog: async (asked) => {
    confirms.push(asked);
    return confirmed;
  },
  openFactoryAgent: (...args) => opened.push(args),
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
page.guardDialog($("#worker-dialog"));

const tester = {
  name: "tester", id: "w1", role: "test engineer", providers: ["copilot", "codex"], models: {}, folders: ["site", "old"],
  mcp: [], workiq: true, memory: { context: ["glossary", "gone"], lessons: "tester-lessons", retention_days: 30 },
  squads: [], start_with_owner: true, paused: false, release: null, process: { state: "running", since_ms: 5 },
  online: true, data_folder: "/data/tester",
};
const deployed = {
  ...tester, name: "triager", id: "w2", role: "triages issues", folders: ["site"], workiq: false,
  models: { copilot: { default: "gpt-5.5" } }, release: { agent: "triage", version: "1.2.0", state: "running" },
};
const list = (...workers) => ({
  profile: "boss", owner: null, can_own: true, workers, gh_accounts: [], workiq: true,
  signed_in: [{ provider: "copilot", account: "ada" }, { provider: "claude", account: "ada@example.com" }],
  folders: [{ name: "site", path: "/src/site", max_access: "full" }, { name: "docs", path: "/src/docs", max_access: "read-only" }],
});
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const boxes = (selector) => $(selector).querySelectorAll("input");
/// The choices in a box as it shows them: * marks those ticked, - those that can't be.
const choices = (selector) => boxes(selector).map((i) => `${i.disabled ? "-" : ""}${i.checked ? "*" : ""}${i.value}`);
const tick = async (selector, value, on) => {
  const box = value === null ? $(selector) : boxes(selector).find((i) => i.value === value);
  box.checked = on;
  await fire(box, "input");
  await fire(box, "change");
};
const type = async (selector, text) => {
  $(selector).value = text;
  await fire($(selector), "input");
};
const button = (within, text) => $(within).querySelectorAll("button").find((b) => words(b) === text);
const save = async () => {
  requests.length = 0;
  await fire($("#worker-form"), "submit");
  return requests.map(([method, route, body]) => [method, route, body]);
};
const settle = async () => {
  for (let i = 0; i < 10; i += 1) await null;
  await new Promise((resolve) => setImmediate(resolve));
};
/// The worker as its row's Edit… opens it.
async function edit(worker) {
  answers = { "GET /api/workers": list(worker) };
  await page.loadWorkers();
  const opener = $(`#worker-edit-${worker.name}`);
  opener.focus();
  focuses.length = 0;
  await fire(opener, "click");
  assert.ok($("#worker-dialog").open);
  toasts.length = 0;
}
const PATCH = "PATCH /api/workers/tester";

async function filledIn() {
  // Health hasn't shown, so the page hasn't read its knowledge: Edit… does. A read that fails
  // is said, and the topics the worker has still show.
  page.loadOps = async () => { throw new Error("busy"); };
  await edit(tester);
  assert.deepEqual(choices("#worker-context"), ["*glossary", "*gone", "tester-lessons"]);
  assert.match(words($("#worker-context")), /Your knowledge couldn't be read/);
  $("#worker-dialog").close();
  let reads = 0;
  page.loadOps = async () => {
    reads += 1;
    state.knowledge = [
      { name: "glossary", sharing: { scope: "private" } }, { name: "architecture", sharing: { scope: "private" } },
      { name: "owner-decisions", sharing: { scope: "private" } },
    ];
  };
  await edit(tester);
  assert.equal(reads, 1);
  assert.equal(words($("#worker-h")), "Edit tester");
  assert.equal($("#worker-name").value, "tester");
  assert.ok($("#worker-name").hasAttribute("readonly"), "its name shows and can't change");
  assert.equal($("#worker-role").value, "test engineer");
  // Only those signed in are offered, and the one it has whose sign-in is gone can be taken off.
  assert.deepEqual(choices("#worker-providers"), ["*copilot", "claude", "*codex"]);
  assert.match(words($("#worker-providers")), /not signed in/);
  assert.deepEqual(choices("#worker-folders"), ["*site", "docs", "*old"]);
  assert.match(words($("#worker-folders")), /old · you no longer share it/);
  assert.ok($("#worker-workiq").checked);
  assert.deepEqual(choices("#worker-context"), ["*glossary", "*gone", "architecture", "tester-lessons"], "private decisions aren't offered");
  assert.match(words($("#worker-context")), /gone · not in your knowledge/);
  assert.equal($("#worker-lessons").value, "tester-lessons");
  assert.equal($("#worker-retention").value, "30");
  assert.ok($("#worker-start").checked);
  assert.equal(words($("#worker-submit")), "Save");
  assert.ok($("#worker-release").hidden);
  assert.equal(document.activeElement, $("#worker-role"));

  // Nothing changed: Save sends nothing, and Cancel asks nothing.
  assert.deepEqual(await save(), []);
  assert.ok(!$("#worker-dialog").open);
  assert.equal(document.activeElement, $("#worker-edit-tester"), "the focus goes back to its Edit…");
  assert.deepEqual(focuses.filter(([id]) => id === "worker-edit-tester"), [["worker-edit-tester", true], ["worker-edit-tester", true]],
    "drawn again as the dialog opens, then as it closes, its Edit… has the focus without scrolling the page");
}

async function onlyChanges() {
  await edit(tester);
  await type("#worker-role", " release engineer ");
  await tick("#worker-folders", "docs", true);
  // A choice put back as it was isn't a change.
  await tick("#worker-providers", "claude", true);
  await tick("#worker-providers", "claude", false);
  answers[PATCH] = (body) => ({ ...tester, ...body });
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { role: "release engineer", folders: ["site", "docs", "old"] }]]);
  assert.ok(!$("#worker-dialog").open);
  assert.deepEqual(toasts, [["Saved tester", ""]]);
  assert.match(words($("#worker-list")), /release engineer/, "the row shows the answer");
  assert.equal($(".worker-restart"), null, "nothing waits for a restart");
  assert.equal(document.activeElement, $("#worker-edit-tester"));

  // Cleared, a memory's topics are an empty list and its lessons null; the rest isn't sent.
  await edit(tester);
  await tick("#worker-context", "glossary", false);
  await tick("#worker-context", "gone", false);
  await type("#worker-lessons", "");
  await tick("#worker-workiq", null, false);
  await tick("#worker-start", null, false);
  answers[PATCH] = tester;
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester",
    { memory: { context: [], lessons: null }, workiq: false, start_with_owner: false }]]);

  await edit(tester);
  await type("#worker-retention", "7");
  answers[PATCH] = tester;
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { memory: { retention_days: 7 } }]]);

  // What can't be right is said beside its field, and not sent.
  await edit(tester);
  await type("#worker-retention", "0");
  await tick("#worker-providers", "copilot", false);
  await tick("#worker-providers", "codex", false);
  assert.deepEqual(await save(), []);
  assert.match(words($("#worker-providers-field-problem")), /Pick what it runs/);
  assert.match(words($("#worker-retention-problem")), /from 1 to 3650/);
  assert.equal(document.activeElement, $("#worker-providers-field"));
  await tick("#worker-providers", "claude", true);
  assert.equal($("#worker-providers-field-problem"), null, "its problem goes once it passes");
  $("#worker-dialog").close();

  // What is changed while it saves isn't lost: the dialog stays, and the next Save sends it.
  await edit(tester);
  await type("#worker-role", "one");
  answers[PATCH] = async (body) => {
    if (body.role === "one") await type("#worker-role", "two");
    return { ...tester, ...body };
  };
  await save();
  assert.ok($("#worker-dialog").open);
  assert.match(words($("#worker-error")), /not what you changed while it was saving/);
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { role: "two" }]]);
  assert.ok(!$("#worker-dialog").open);
}

async function lessonsTopic() {
  // A worker gets its lessons only from a topic it reads, so its lessons topic is a choice too.
  await edit(tester);
  assert.match(words($("#worker-context")), /tester-lessons · its lessons topic/);
  await tick("#worker-context", "tester-lessons", true);
  answers[PATCH] = tester;
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { memory: { context: ["glossary", "gone", "tester-lessons"] } }]]);

  // Its choice goes by the name typed and keeps its tick; the other choices keep theirs.
  const reads = { ...tester, memory: { ...tester.memory, context: ["tester-lessons", "glossary"] } };
  await edit(reads);
  assert.deepEqual(choices("#worker-context"), ["*glossary", "architecture", "*tester-lessons"]);
  assert.deepEqual(await save(), [], "shown in another place, it isn't a change");
  await edit(reads);
  await tick("#worker-context", "architecture", true);
  await type("#worker-lessons", "");
  assert.deepEqual(choices("#worker-context"), ["*glossary", "*architecture"]);
  // One that is also a topic of the owner's, or can't be one, is no second choice.
  for (const name of ["architecture", "owner-decisions", "all", "no spaces"]) {
    await type("#worker-lessons", name);
    assert.deepEqual(choices("#worker-context"), ["*glossary", "*architecture"], name);
  }
  await type("#worker-lessons", "new-lessons");
  assert.deepEqual(choices("#worker-context"), ["*glossary", "*architecture", "*new-lessons"]);
  answers[PATCH] = tester;
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester",
    { memory: { context: ["glossary", "architecture", "new-lessons"], lessons: "new-lessons" } }]]);

  // A worker without one gets the choice, unticked, once it is named.
  await edit({ ...tester, memory: { context: ["glossary"] } });
  assert.deepEqual(choices("#worker-context"), ["*glossary", "architecture"]);
  await type("#worker-lessons", "first-lessons");
  assert.deepEqual(choices("#worker-context"), ["*glossary", "architecture", "first-lessons"]);
  $("#worker-dialog").close();
}

async function roleAndMemory() {
  // The role's box takes several lines, but the role stays one line of text.
  await edit(tester);
  assert.equal(words($("#worker-role-count")), "13 of 200 characters");
  await type("#worker-role", "tests\nthe parser");
  assert.equal($("#worker-role").value, "tests the parser");
  assert.equal(words($("#worker-role-count")), "16 of 200 characters");
  answers[PATCH] = (body) => ({ ...tester, ...body });
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { role: "tests the parser" }]]);
  await edit({ ...tester, role: "tests\r\nthe parser" });
  assert.deepEqual(await save(), [], "a break it was given elsewhere isn't a change");

  // A worker without memory says so on one line, with the way to set some up.
  const parts = () => ["#worker-memory-none", "#worker-memory-field"].map((id) => !$(id).hidden);
  const none = { ...tester, memory: { context: [], lessons: null, retention_days: 90 } };
  await edit(tester);
  assert.deepEqual(parts(), [false, true]);
  $("#worker-dialog").close();
  await edit({ ...none, memory: { ...none.memory, retention_days: 30 } });
  assert.deepEqual(parts(), [false, true], "days of its own are shown");
  $("#worker-dialog").close();
  for (const memory of [none.memory, undefined]) {
    await edit({ ...none, memory });
    assert.deepEqual(parts(), [true, false]);
    assert.match(words($("#worker-memory-none")), /^Memory: none/);
    await fire($("#worker-memory-open"), "click");
    assert.deepEqual(parts(), [false, true]);
    assert.equal(document.activeElement, boxes("#worker-context")[0]);
    assert.deepEqual(await save(), [], "opening it changes nothing");
  }
  await edit(none);
  assert.deepEqual(parts(), [true, false], "it is collapsed again");
  await fire($("#worker-memory-open"), "click");
  await tick("#worker-context", "glossary", true);
  answers[PATCH] = (body) => ({ ...none, ...body });
  assert.deepEqual(await save(), [["PATCH", "/api/workers/tester", { memory: { context: ["glossary"] } }]]);
}

async function refusals() {
  // [what the owner changes, the field the agent's refusal names first, its words, where it shows]
  const cases = [
    [() => tick("#worker-providers", "claude", true), "providers", "'boss' isn't signed in to Claude, and its workers run on its sign-ins", "worker-providers-field"],
    [() => tick("#worker-folders", "docs", true), "folders", "you share no folder 'docs'", "worker-folders-field"],
    [() => tick("#worker-context", "architecture", true), "memory.context", "in boss's knowledge: the knowledge base has no topic 'architecture'", "worker-context-field"],
    [() => type("#worker-lessons", "owner-decisions"), "memory.lessons", "owner-decisions holds boss's decisions: name another topic for the worker's lessons", "worker-lessons"],
    [() => type("#worker-retention", "9"), "memory.retention_days", "lessons are kept 1 to 3650 days", "worker-retention"],
    [() => type("#worker-role", "a long one"), "role", "a role is at most 200 characters", "worker-role"],
    // Words about other fields don't move it from the one it names.
    [() => type("#worker-role", "a lead"), "role", "Work IQ, its folders and its topics are set elsewhere", "worker-role"],
  ];
  for (const [change, name, message, field] of cases) {
    await edit({ ...tester, workiq: false });
    await change();
    // Another field sent with it isn't blamed.
    await tick("#worker-workiq", null, true);
    answers[PATCH] = () => { throw new Error(`${name}: ${message}`); };
    const before = JSON.stringify(page.workerFieldValue(field));
    assert.equal((await save()).length, 1);
    assert.ok($("#worker-dialog").open);
    assert.deepEqual($("#worker-dialog").querySelectorAll(".field-problem").map((p) => p.id), [`${field}-problem`], message);
    assert.ok(words($(`#${field}-problem`)).endsWith(message));
    assert.ok(!words($(`#${field}-problem`)).includes(`${name}: `), "the API's name for the field isn't shown");
    assert.equal(document.activeElement, $(`#${field}`));
    assert.match($(`#${field}`).getAttribute("aria-describedby"), new RegExp(`${field}-problem`));
    assert.equal(words($("#worker-error")), "");
    assert.equal(JSON.stringify(page.workerFieldValue(field)), before, "what was chosen stays");
    assert.equal(words($("#worker-submit")), "Save");
    $("#worker-dialog").close();
  }
  await edit({ ...tester, workiq: false });
  await tick("#worker-workiq", null, true);
  answers[PATCH] = () => { throw new Error("workiq: 'boss' isn't signed in to Work IQ, and its workers use its account"); };
  await save();
  assert.match(words($("#worker-workiq-problem")), /isn't signed in to Work IQ/);
  // Cancel after a refusal still asks before it discards what was chosen.
  confirms.length = 0;
  confirmed = false;
  await fire($("#worker-cancel"), "click");
  await settle();
  assert.match(confirms[0].title, /^Discard /);
  assert.ok($("#worker-dialog").open);
  await tick("#worker-workiq", null, false);
  assert.equal($("#worker-workiq-problem"), null);

  // One that names no field, or several (it got a release meanwhile), shows under the form.
  for (const message of ["the agent is stopping", "role, workiq: Set by release 1.2.0 of factory agent triage: change them there"]) {
    await type("#worker-role", "other");
    answers[PATCH] = () => { throw new Error(message); };
    await save();
    assert.equal(words($("#worker-error")), message);
    assert.equal($("#worker-role").value, "other");
  }
  $("#worker-dialog").close();
}

async function restart() {
  const control = "POST /api/workers/tester/control";
  const online = { id: "w1", availability: {}, load: {} };
  const saveMemory = async () => {
    await edit(tester);
    await type("#worker-retention", "60");
    answers[PATCH] = { ...tester, memory: { ...tester.memory, retention_days: 60 }, applies_on_start: true };
    await save();
  };
  state.peers = [online];
  await saveMemory();
  assert.deepEqual(toasts, [["Saved tester. It applies when tester next starts", ""]]);
  assert.match(words($(".worker-restart")), /applies when tester next starts/);

  // When idle: offline, and online again only once its process has ended.
  answers[control] = "applied";
  requests.length = 0;
  await fire(button(".worker-restart", "Restart when idle"), "click");
  assert.deepEqual(requests, [["POST", "/api/workers/tester/control", { state: "offline", now: false }]]);
  assert.match(words($(".worker-restart")), /^Restarting: tester goes offline once its work is done/);
  requests.length = 0;
  await page.loadWorkers();
  assert.deepEqual(requests, [], "it still runs");
  answers["GET /api/workers"] = list({ ...tester, process: { state: "stopped", at_ms: 9 } });
  await page.loadWorkers();
  await settle();
  assert.deepEqual(requests, [["POST", "/api/workers/tester/control", { state: "online", now: false }]]);
  assert.equal($(".worker-restart"), null);

  // Now: it asks first, as Offline now… does.
  await saveMemory();
  answers[control] = "applied";
  confirms.length = requests.length = 0;
  confirmed = false;
  await fire(button(".worker-restart", "Restart now…"), "click");
  assert.equal(confirms.length, 1);
  assert.deepEqual(requests, []);
  assert.ok(button(".worker-restart", "Restart now…"), "declined, the offer stays");
  confirmed = true;
  answers["GET /api/workers"] = list({ ...tester, process: { state: "stopped", at_ms: 9 } });
  await fire(button(".worker-restart", "Restart now…"), "click");
  await settle();
  assert.deepEqual(requests.map((r) => r[2]), [{ state: "offline", now: true }, { state: "online", now: false }]);

  // Taken offline from its menu while it restarts, it stays offline: also once it says that it
  // waits for its work to end, which makes Offline when idle its current choice.
  for (const [availability, checked] of [[{}, "false"], [{ waiting_for_idle: 1 }, "true"]]) {
    online.availability = {};
    await saveMemory();
    answers[control] = () => {
      online.availability = availability;
      return "applied";
    };
    await fire(button(".worker-restart", "Restart when idle"), "click");
    requests.length = 0;
    answers["GET /api/workers"] = list({ ...tester, process: { state: "stopped", at_ms: 9 } });
    const offline = $("#worker-list").querySelectorAll("[role=menuitem], [role=menuitemradio]").find((i) => /^✓?\s*Offline when idle/.test(words(i)));
    assert.equal(offline.getAttribute("aria-checked"), checked);
    await fire(offline, "click");
    await settle();
    assert.deepEqual(requests.map((r) => r[2]), [{ state: "offline", now: false }]);
  }
  online.availability = {};

  // Restarted some other way, it reads the change: the offer goes.
  await saveMemory();
  assert.ok($(".worker-restart"));
  answers["GET /api/workers"] = list({ ...tester, process: { state: "running", since_ms: 20 } });
  await page.loadWorkers();
  assert.equal($(".worker-restart"), null);
  state.peers = [];
}

async function deployedWorker() {
  // Its release sets its models too, so its row has no Models….
  answers = { "GET /api/workers": list(tester, deployed) };
  await page.loadWorkers();
  const rows = $("#worker-list").querySelectorAll("li.worker");
  assert.deepEqual(rows.map((row) => row.querySelectorAll("button").some((b) => words(b) === "Models…")), [true, false]);
  await edit(deployed);
  assert.equal(words($("#worker-h")), "Edit triager");
  const release = $("#worker-release");
  assert.ok(!release.hidden);
  assert.match(words(release), /^Set by release 1\.2\.0 of factory agent triage: change them there\./);
  const facts = Object.fromEntries(release.querySelectorAll("dt").map((dt) => [words(dt), words(dt.nextElementSibling)]));
  assert.equal(facts.Role, "triages issues");
  assert.equal(facts.Runs, "Copilot, Codex");
  assert.match(facts.Models, /Copilot: gpt-5\.5/);
  assert.equal(facts.Folders, "its data folder, site");
  assert.equal(facts.Memory, "reads glossary, gone; keeps lessons in tester-lessons for 30 days");
  for (const id of ["worker-role-field", "worker-providers-field", "worker-folders-field", "worker-memory-field", "worker-memory-none", "worker-agents-field"]) {
    assert.ok($(`#${id}`).hidden, id);
  }
  await fire(button("#worker-release", "Open agent"), "click");
  assert.deepEqual([opened[0][0], opened[0][2]], ["triage", "deployments"]);

  // What its release sets is never sent, whatever its fields hold.
  $("#worker-role").value = "changed";
  $("#worker-lessons").value = "changed";
  await tick("#worker-workiq", null, true);
  answers["PATCH /api/workers/triager"] = { ...deployed, workiq: true };
  assert.deepEqual(await save(), [["PATCH", "/api/workers/triager", { workiq: true }]]);
}

async function newAfterEdit() {
  // An edit left with a refusal beside a field, then New worker.
  await edit({ ...deployed, release: null });
  await tick("#worker-folders", "docs", true);
  answers["PATCH /api/workers/triager"] = () => { throw new Error("folders: you share no folder 'docs'"); };
  await save();
  assert.ok($("#worker-folders-field-problem"));
  $("#worker-dialog").close();
  answers["GET /api/workers"] = { ...list(tester), signed_in: [{ provider: "claude", account: "ada@example.com" }] };
  await fire($("#add-worker-btn"), "click");
  assert.equal(words($("#worker-h")), "New digital worker");
  assert.ok(!$("#worker-intro").hidden);
  assert.match(words($("#worker-intro")), /only the MCP servers and skills you tick\. .* Agent factory instead, use its Deploy, below\.$/);
  assert.equal($("#worker-name").value, "");
  assert.ok(!$("#worker-name").hasAttribute("readonly"));
  assert.match(words($("#worker-name-hint")), /letters, digits/);
  assert.equal($("#worker-role").value, "");
  assert.deepEqual(choices("#worker-providers"), ["-copilot", "*claude", "-codex"], "the only one signed in is picked");
  assert.deepEqual(choices("#worker-folders"), ["site", "docs"]);
  for (const id of ["worker-role-field", "worker-providers-field", "worker-folders-field", "worker-workiq-field", "worker-skills-field", "worker-agents-field"]) assert.ok(!$(`#${id}`).hidden, id);
  for (const id of ["worker-release", "worker-memory-field", "worker-memory-none"]) assert.ok($(`#${id}`).hidden, id);
  assert.ok(!$("#worker-workiq").checked);
  assert.equal($("#worker-dialog").querySelector(".field-problem"), null);
  assert.ok($("#worker-start").checked);
  assert.ok(!$("#worker-start-new").hidden);
  assert.equal(words($("#worker-submit")), "Create worker");
  assert.equal(document.activeElement, $("#worker-name"));

  await type("#worker-name", "helper");
  answers["POST /api/workers"] = { started: true };
  assert.deepEqual(await save(), [["POST", "/api/workers",
    { name: "helper", role: "", providers: ["claude"], folders: [], start_with_owner: true }]]);
  assert.ok(!$("#worker-dialog").open);
}

(async () => {
  for (const cases of [filledIn, onlyChanges, lessonsTopic, roleAndMemory, refusals, restart, deployedWorker, newAfterEdit]) await cases();
  console.log("ok: Edit… fills in the worker, sends only what changed, says refusals beside their field and offers a restart");
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
