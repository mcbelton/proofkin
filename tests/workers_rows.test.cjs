// A digital worker's row and the worker dialog's folders (issue #4328), run by tests/ui.rs:
// ui/workers.js on ui/index.html's own Settings page, message box and worker dialogs, with
// app.js's own helpers, on the small fake page of tests/fake-page.cjs. The agent's answers and
// the confirm dialog's are played here.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, mountSettings } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
Element.prototype.reset = () => {};

const toasts = [];
const requests = [];
const confirms = [];
const copied = [];
const steps = [];
let confirmed = true;
let answers = {};
const state = { me: { providers: ["claude"] }, peers: [], trusted: [], squads: [], knowledge: [] };
const location = { hash: "#settings/workers" };
const page = loadApp({
  document, Node, HTMLElement: Element, console, state, ICONS: {}, location, chat: { m365: { account: null, agents: [] } },
  innerWidth: 1280, innerHeight: 800, requestAnimationFrame: (draw) => draw(),
}, statement("const availabilityPending"), statement("const availabilityErrors"), statement("const ACCESS_SHORT"));
Object.assign(page, {
  toast: (text, kind = "") => toasts.push([text, kind]),
  copy: (text, what) => copied.push([text, what]),
  avatar: () => null, renderMeAvatar() {}, renderPeers() {}, renderSquads() {}, stamp: (ms) => `T${ms}`,
  redraws: () => ({ due: new Set() }),
  deferWhileHidden: () => false, deferUntilSettings: () => false,
  confirmDialog: async (asked) => {
    confirms.push(asked);
    return confirmed;
  },
  auditItem: (e) => page.el("li", { class: "audit-item", text: e.text }),
  // The rest of the page, as the menu's choices go to it.
  settingsRoute: (hash) => ({ open: hash.startsWith("#settings") }),
  settingsApply: (hash) => steps.push(`settings ${hash || "closed"}`),
  layoutShowComposer: () => steps.push("composer shown"),
  newAskConversation: () => {
    steps.push("new conversation");
    $("#chat-responder").replaceChildren(...[...page.chatAskTargets().keys()].map((value) => page.el("option", { value })));
  },
  showChatContext: () => steps.push("context cleared"), updateChatAudience: () => steps.push("audience"),
  renderShareOptions() {}, renderModelOptions() {}, updateComposer() {},
  api: async (route, options = {}) => {
    const method = options.method ?? "GET";
    requests.push(`${method} ${route}`);
    const answer = answers[`${method} ${route.replace("?accounts=true", "")}`];
    assert.ok(answer, `${method} ${route} is expected`);
    return structuredClone(typeof answer === "function" ? await answer(options) : answer);
  },
});
mountSettings(index);
mount(index, "form", 'class="composer" id="composer"');
for (const id of ["worker-dialog", "worker-view-dialog"]) mount(index, "dialog", `id="${id}"`);
for (const file of ["models.js", "menu.js", "workers.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), page, { filename: file });
}
for (const mode of ["chat", "task"]) {
  $(`.segmented [data-mode="${mode}"]`).addEventListener("click", () => steps.push(`${mode} mode`));
}

const bare = {
  name: "bare", id: "w2", role: "", providers: ["copilot"], models: {}, folders: [], mcp: [], workiq: false,
  memory: { context: [], lessons: null, retention_days: 90 }, squads: [], start_with_owner: false, paused: false,
  release: null, process: null, online: false, data_folder: "/data/bare",
};
const full = {
  ...bare, name: "full", id: "w1", providers: ["copilot", "codex"], folders: ["site"], workiq: true,
  models: { copilot: { default: "gpt-5.5" } },
  mcp: [
    { folder: "data", server: "workiq", changes: false }, { folder: "desk", server: "workiq", changes: false },
    { folder: "desk", server: "github", tools: ["read"], changes: false },
  ],
  memory: { context: ["glossary", "style"], lessons: "full-lessons", retention_days: 30 },
  squads: ["qa", "web"], data_folder: "/data/full",
};
const peer = { id: "w1", name: "full", capabilities: ["codex", "copilot"], chat_context: true, shares: [{ name: "data" }], availability: {}, load: {} };
const LONG = "C:\\Users\\ada\\source\\repos\\customer-projects\\2026\\storefront-web";
const FOLDERS = [{ name: "site", path: LONG, max_access: "full" }, { name: "docs", path: "/srv/docs", max_access: "read-only" }];
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const settle = async () => {
  for (let i = 0; i < 10; i += 1) await null;
  await new Promise((resolve) => setImmediate(resolve));
};
async function show(...workers) {
  answers = {
    "GET /api/workers": {
      profile: "boss", owner: null, can_own: true, workers, gh_accounts: [], folders: FOLDERS,
      signed_in: [{ provider: "copilot", account: "ada" }],
    },
  };
  await page.loadWorkers();
  for (const seen of [toasts, requests, confirms, copied, steps]) seen.length = 0;
}
const row = (name) => $("#worker-list").querySelectorAll("li.worker").find((li) => li.getAttribute("data-worker") === name);
const more = (name) => $(`#worker-more-${name}`);
const items = (name) => $(`#worker-more-${name}-menu`).querySelectorAll("[role=menuitem]");
const item = (name, text) => items(name).find((i) => words(i).startsWith(text));
/// Opens the worker's More… and chooses `text` in it.
async function choose(name, text) {
  more(name).focus();
  $(`#worker-more-${name}-menu`).showPopover();
  await fire(item(name, text), "click");
}
const view = () => ({
  open: $("#worker-view-dialog").open ?? $("#worker-view-dialog").hasAttribute("open"),
  title: words($("#worker-view-h")), about: words($("#worker-view-desc")), error: words($("#worker-view-error")),
});

async function details() {
  await show(full, bare, { name: "older", id: null, providers: [], folders: [], data_folder: "/data/older" });
  const has = row("full").querySelector(".worker-has");
  assert.equal(words(has), "Work IQ · MCP: workiq (its data folder, desk), github (desk) · memory: glossary, style (+lessons)"
    + " · models: its own · squads: #qa, #web");
  const about = Object.fromEntries(has.querySelectorAll("span").map((part) => [words(part).split(":")[0], part.getAttribute("title")]));
  assert.equal(about.memory, "It reads glossary, style; keeps lessons in full-lessons for 30 days");
  assert.match(about.models, /^Copilot: gpt-5\.5/);
  assert.ok(about["Work IQ"] && about.MCP && about.squads);
  // With none of them, or from an answer without those fields, there is no line.
  assert.equal(row("bare").querySelector(".worker-has"), null);
  assert.equal(row("older").querySelector(".worker-has"), null);
  // Each part alone.
  const alone = async (given) => {
    await show({ ...bare, ...given });
    return words(row("bare").querySelector(".worker-has"));
  };
  assert.equal(await alone({ memory: { context: [], lessons: "own" } }), "memory: (+lessons)");
  assert.equal(await alone({ squads: ["qa"] }), "squads: #qa");
}

async function menu() {
  state.peers = [peer];
  await show(full, bare);
  assert.deepEqual(items("full").map((i) => words(i.querySelector(".menu-text").firstElementChild)),
    ["Chat with it", "Give it a task", "Open its log", "Show its data folder's path", "Open its audit log", "Delete…"]);
  assert.equal(more("full").getAttribute("aria-label"), "More… full");
  assert.equal(row("full").querySelectorAll("button").filter((b) => /delete/i.test(b.getAttribute("aria-label") ?? "")).length, 0,
    "Delete is only in the menu");
  // The keyboard: the first item has the focus, the arrows go round, Escape goes back.
  const pop = $("#worker-more-full-menu");
  more("full").focus();
  pop.showPopover();
  assert.equal(document.activeElement, items("full")[0]);
  await fire(pop, "keydown", { key: "ArrowUp" });
  assert.equal(document.activeElement, item("full", "Delete…"));
  // Its list isn't drawn again under it.
  page.renderWorkers();
  assert.equal($("#worker-more-full-menu"), pop);
  await fire(pop, "keydown", { key: "Escape" });
  assert.equal(document.activeElement, more("full"));

  // Offline, it can't answer or take a task: the menu says why, and choosing them does nothing.
  assert.equal(item("bare", "Chat with it").getAttribute("aria-disabled"), "true");
  assert.match(words(item("bare", "Give it a task")), /offline: choose Online under Availability first/);
  assert.equal(items("bare").filter((i) => i.getAttribute("aria-disabled") === "true").length, 2);
  await choose("bare", "Chat with it");
  assert.deepEqual(steps, []);
  $("#worker-more-bare-menu").hidePopover();
}

async function chatAndTask() {
  state.peers = [peer];
  await show(full);
  await choose("full", "Chat with it");
  assert.deepEqual(steps, ["settings closed", "composer shown", "chat mode", "new conversation", "context cleared", "audience"]);
  assert.equal($("#chat-responder").value, "w1:copilot");
  assert.equal(document.activeElement, $("#chat-input"));

  // A task runs with the provider chosen in Run task if the worker offers it, else its first.
  for (const [chosen, provider] of [["codex", "codex"], ["claude", "copilot"]]) {
    location.hash = "#settings/workers";
    await show(full);
    page.renderTaskOptions();
    $("#provider").value = chosen;
    await choose("full", "Give it a task");
    assert.deepEqual(steps, ["settings closed", "composer shown", "task mode"]);
    assert.deepEqual([$("#provider").value, $("#target").value], [provider, "w1"]);
    assert.equal(document.activeElement, $("#composer-input"));
  }

  // While the message box is sending it can't change: Settings stays, and it says so.
  location.hash = "#settings/workers";
  await show(full);
  $('.segmented [data-mode="task"]').disabled = true;
  await choose("full", "Give it a task");
  assert.deepEqual(steps, []);
  assert.equal(location.hash, "#settings/workers");
  assert.match(toasts[0][0], /can't change now/);
  $('.segmented [data-mode="task"]').disabled = false;

  // One that shares no chat context isn't asked in Chat, but takes tasks.
  state.peers = [{ ...peer, chat_context: false }];
  await show(full);
  assert.match(words(item("full", "Chat with it")), /doesn't answer in Chat/);
  assert.equal(item("full", "Give it a task").getAttribute("aria-disabled"), null);
}

async function logAndFolder() {
  state.peers = [];
  await show(full);
  const LOG = "GET /api/workers/full/log";
  answers[LOG] = { name: "full", file: "/w/full.log", text: "one\ntwo\n", cut: true };
  await choose("full", "Open its log");
  assert.deepEqual(requests, [LOG]);
  assert.deepEqual(view(), { open: true, title: "Log of full", about: "The end of /w/full.log", error: "" });
  assert.equal($("#worker-view-body pre").textContent, "one\ntwo\n");
  assert.equal(document.activeElement, $("#worker-view-h"));
  // Its row drawn again meanwhile, the focus goes back to its new More….
  page.renderWorkers();
  await fire($("#worker-view-close"), "click");
  assert.equal(view().open, false);
  assert.equal(document.activeElement, more("full"));

  answers[LOG] = { name: "full", file: "/w/full.log", text: "", cut: false };
  await choose("full", "Open its log");
  assert.match(view().about, /^Its log is empty/);
  assert.ok($("#worker-view-body").hidden);
  $("#worker-view-dialog").close();
  answers[LOG] = () => { throw new Error("reading the log of 'full': denied"); };
  await choose("full", "Open its log");
  assert.deepEqual(view(), { open: true, title: "Log of full", about: "", error: "reading the log of 'full': denied" });
  $("#worker-view-dialog").close();

  // A log that comes once another view shows is dropped.
  let late;
  answers[LOG] = () => new Promise((resolve) => { late = resolve; });
  const slow = choose("full", "Open its log");
  await settle();
  $("#worker-view-dialog").close();
  await choose("full", "Show its data folder's path");
  late({ name: "full", file: "/w/full.log", text: "late", cut: false });
  await slow;
  assert.equal(view().title, "Data folder of full");
  assert.equal(words($(".worker-view-path")), "/data/full");
  assert.match(view().about, /^On the computer that boss runs on/);
  await fire($("#worker-view-body").querySelector("button"), "click");
  assert.deepEqual(copied, [["/data/full", "Path"]]);
  $("#worker-view-dialog").close();
}

async function auditLog() {
  await show(full);
  const AUDIT = "GET /api/workers/full/audit?limit=50";
  answers[AUDIT] = { enabled: true, entries: [{ text: "newest" }, { text: "newer" }], next: 70 };
  answers[`${AUDIT}&before=70`] = { enabled: true, entries: [{ text: "oldest" }], next: null };
  await choose("full", "Open its audit log");
  const entries = () => $("#worker-view-body").querySelectorAll("li").map(words);
  assert.equal(view().title, "Audit log of full");
  assert.deepEqual(entries(), ["newest", "newer"]);
  await fire($("#worker-view-older"), "click");
  assert.deepEqual(entries(), ["newest", "newer", "oldest"]);
  assert.equal($("#worker-view-older"), null, "that was the log's end");
  assert.equal(words(document.activeElement), "oldest");
  $("#worker-view-dialog").close();
  for (const [enabled, about] of [[true, /^Nothing is in its audit log yet/], [false, /^Its audit log is off/]]) {
    answers[AUDIT] = { enabled, entries: [], next: null };
    await choose("full", "Open its audit log");
    assert.match(view().about, about);
    $("#worker-view-dialog").close();
  }
}

async function deleting() {
  await show({ ...full, process: { state: "running" } }, bare);
  const DELETE = "DELETE /api/workers/full";
  confirmed = false;
  await choose("full", "Delete…");
  assert.equal(confirms[0].typed, "full", "its name is typed to confirm");
  assert.ok(confirms[0].irreversible && confirms[0].danger);
  assert.match(confirms[0].body, /^It's running, so it's stopped first\..*Its data folder stays \(\/data\/full\)/);
  assert.deepEqual(requests, [], "Cancel deletes nothing");
  confirmed = true;
  let busy = null;
  answers[DELETE] = async () => {
    busy = [words(more("full")), more("full").getAttribute("aria-label"), more("full").getAttribute("aria-disabled")];
    return { squads: ["qa"] };
  };
  await choose("full", "Delete…");
  assert.deepEqual(requests, [DELETE]);
  assert.deepEqual(busy, ["Deleting full…", "Deleting full…", "true"]);
  assert.equal(toasts.at(-1)[0], "Deleted full; it left #qa");
  // Its row goes, and the focus it had goes to New worker.
  answers["GET /api/workers"].workers = [bare];
  await page.loadWorkers();
  assert.equal(row("full"), undefined);
  assert.equal(document.activeElement, $("#add-worker-btn"));
}

async function redrawnAfterEdit() {
  state.peers = [];
  await show(full);
  await fire($("#worker-edit-full"), "click");
  $("#worker-workiq").checked = false;
  answers["PATCH /api/workers/full"] = { ...full, workiq: false, squads: [], memory: { context: ["glossary"], lessons: null, retention_days: 30 } };
  await fire($("#worker-form"), "submit");
  assert.equal(words(row("full").querySelector(".worker-has")),
    "MCP: workiq (its data folder, desk), github (desk) · memory: glossary · models: its own");
  assert.equal(items("full").length, 6);
  assert.equal(document.activeElement, $("#worker-edit-full"));
}

async function folders() {
  await show(full);
  const check = () => {
    const [site, docs] = $("#worker-folders").querySelectorAll(".worker-folder");
    const label = site.querySelector("label");
    const short = label.querySelector(".mono");
    assert.equal(words(label), "site · at most full ~\\…\\2026\\storefront-web".replace("full", page.ACCESS_WORDS));
    // Whole: for the pointer, for a screen reader, and shown while the keyboard is on it.
    assert.equal(short.getAttribute("title"), LONG);
    assert.equal(short.getAttribute("aria-hidden"), "true");
    const whole = document.getElementById(site.querySelector("input").getAttribute("aria-describedby"));
    assert.equal(whole.textContent, LONG);
    assert.ok(!label.contains(whole), "it isn't in the checkbox's name too");
    // One that fits shows whole, once.
    assert.match(words(docs), /\/srv\/docs$/);
    assert.equal(docs.querySelector("input").getAttribute("aria-describedby"), null);
  };
  page.ACCESS_WORDS = vm.runInContext("ACCESS_SHORT.full", page).toLowerCase();
  await fire($("#worker-edit-full"), "click");
  check();
  $("#worker-dialog").close();
  await fire($("#add-worker-btn"), "click");
  check();
  $("#worker-dialog").close();
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.worker-folder:not\(:has\(input:focus-visible\)\) > \.worker-folder-whole \{/);

  for (const [given, shown] of [
    ["/home/ada/src/app", "~/src/app"], ["/Users/ada", "~"], ["/root/app", "~/app"], ["/rooted/app", "/rooted/app"],
    ["C:\\Users\\Public\\app", "C:\\Users\\Public\\app"], ["D:\\src\\app", "D:\\src\\app"],
    ["/srv/one/two/three/four/five/six/seven/eight", "/…/three/four/five/six/seven/eight"],
  ]) assert.equal(page.shortPath(given), shown);
  const wide = page.shortPath(`/srv/${"é😀".repeat(40)}`);
  assert.ok([...wide].length <= 36 && wide.startsWith("/…/é") && wide.endsWith("😀"), wide);
}

(async () => {
  for (const cases of [details, menu, chatAndTask, logAndFolder, auditLog, deleting, redrawnAfterEdit, folders]) await cases();
  console.log("ok: a worker's row says what it has, its More… menu acts on it, and each folder is one line with its whole path at hand");
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
