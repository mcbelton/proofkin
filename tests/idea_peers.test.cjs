// Cases for New from an idea's Peer or squad and Reviewers fields (ui/idea.js), run by
// tests/ui.rs. The dialog loads from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and an API that
// records each request and answers as the agent would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "dialog", 'id="idea-new-dialog"');
mount(index, "dialog", 'id="idea-dialog"');
for (const [tag, id] of [["button", "idea-new-btn"], ["span", "ideas-count"], ["ul", "ideas-list"]]) {
  const node = document.createElement(tag);
  node.setAttribute("id", id);
  body.append(node);
}

// ---------- the API ----------
const requests = [];
// The checks of the choices (tests/idea_check.test.cjs tests them): none finds a problem.
const checks = [];
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  if (request.at === "POST /api/ideas/check") {
    checks.push(request.body);
    return { problems: {} };
  }
  requests.push(request);
  if (request.at === "POST /api/ideas/preview") {
    return { preview: { target: request.body.peer, folder: request.body.folder, reviewers: request.body.reviewers, lands: true, playbook_first: "spec #devboxes:app Write the spec\n", stages: [] }, check: { ok: true, problems: [] } };
  }
  if (request.at === "POST /api/ideas") return { id: "idea-1", message: "Started idea-1." };
  if (request.at === "GET /api/ideas") return { ideas: [] };
  return assert.fail(`unexpected ${request.at}`);
}
function toast() {}

// The connected peers: three that run coding tasks (laptop paused by you, standby offline),
// and five that can't do the work: two Microsoft 365 workers of yours, a peer that runs no
// tasks, and one that shares only a folder you may read.
const data = { name: "data", access: "read-only" };
const app = { name: "app", access: "full", pull_requests: true };
const peers = [
  { name: "office", capabilities: ["copilot"], shares: [data, app], owner: null, new_repo: true },
  { name: "laptop", capabilities: ["copilot"], shares: [data, { name: "app", access: "workspace-write" }, { name: "web", access: "full" }], owner: null, new_repo: false, paused: true },
  { name: "standby", capabilities: ["claude"], shares: [data, app], owner: null, new_repo: false, availability: { standby: true } },
  { name: "m365-reader", capabilities: ["copilot"], owner: "boss", new_repo: true, chat_workiq: true, shares: [data, { name: "desk", access: "workspace-write", mcp: ["workiq"] }] },
  { name: "ux-m365", capabilities: ["copilot"], owner: "boss", new_repo: true, shares: [{ name: "data", access: "full", mcp: ["workiq"] }] },
  { name: "chatter", capabilities: [], shares: [data, app], owner: null, new_repo: true },
  { name: "reader", capabilities: ["copilot"], shares: [data, { name: "docs", access: "read-only" }], owner: null, new_repo: false },
];
const member = (name) => ({ name, online: true });
const any = { name: "any", built_in: true, members: peers.map((p) => member(p.name)) };
const devboxes = { name: "devboxes", members: [member("office"), member("laptop")] };
const m365 = { name: "m365", members: [member("m365-reader"), member("ux-m365")] };
const qa = { name: "qa", members: [member("office")] };
const state = { peers, squads: [any, devboxes, m365] };
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, toast, state });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
vm.runInContext("initIdeas()", sandbox);

// ---------- helpers ----------
// The fake page has no form reset: it empties what was typed, as the browser does.
$("#idea-new-form").reset = () => {
  for (const input of $("#idea-new-form").querySelectorAll("input, textarea")) {
    if (input.getAttribute("type") !== "radio") input.value = "";
  }
};
const options = (id) => $(id).querySelectorAll("option").map((o) => [o.value, o.textContent]);
const values = (id) => $(id).querySelectorAll("option").map((o) => o.value);
async function open() {
  if ($("#idea-new-dialog").open) $("#idea-new-dialog").close();
  await fire($("#idea-new-btn"), "click");
}
async function pick(id, value) {
  $(id).value = value;
  await fire($(id), "change");
}
async function where(value) {
  for (const radio of document.querySelectorAll('input[name="idea-where"]')) radio.checked = radio.value === value;
  await fire(document.querySelector(`input[name="idea-where"][value="${value}"]`), "change");
}
const peerOf = (name) => peers.find((p) => p.name === name);

(async () => {
  // Peer or squad: the coding peers, paused and offline ones marked, then the squads with a
  // member that can do the work. The Microsoft 365 workers, a peer that runs no tasks and
  // one that shares nothing you may edit are left out, and so is their squad.
  await open();
  assert.equal($("#idea-new-dialog").open, true);
  assert.deepEqual(options("#idea-peer"), [
    ["office", "office"],
    ["laptop", "laptop (paused)"],
    ["standby", "standby (offline)"],
    ["#any", "#any"],
    ["#devboxes", "#devboxes"],
  ]);
  assert.deepEqual($("#idea-peer").querySelectorAll("optgroup").map((g) => g.getAttribute("label")), ["Peers", "Squads"]);
  assert.equal($("#idea-peer").value, "office");
  assert.equal($("#idea-peer-note").textContent, "");

  // Reviewers: only existing squads that can review, never a qa that doesn't exist. With no
  // qa squad, the first of yours. A squad's label stays short, however many members it has: how
  // many, and how many are connected; its title and the hint name them.
  assert.deepEqual(options("#idea-reviewers"), [
    ["any", "#any (every peer on your allowlist)"],
    ["devboxes", "#devboxes (2 members, 2 connected)"],
  ]);
  assert.equal($("#idea-reviewers").value, "devboxes");
  assert.equal($("#idea-reviewers").querySelectorAll("option")[1].getAttribute("title"), "office, laptop");
  assert.match($("#idea-reviewers-hint").textContent, / Members of #devboxes: office, laptop\.$/);
  assert.equal($("#idea-reviewers-note").textContent, "");

  // A squad works in the folders its members may edit, and may have a new repository: the
  // agent's check says whether it can.
  await pick("#idea-peer", "#devboxes");
  assert.deepEqual(options("#idea-folder"), [["app", "app"], ["web", "web"]]);
  await where("new");
  assert.equal(checks.at(-1).peer, "#devboxes");
  assert.equal(checks.at(-1).new_repo, "");
  assert.equal($("#idea-repo-error").textContent, "");
  await where("folder");

  // Started on the squad, reviewed by the squad picked: Next previews it, then Start.
  $("#idea-problem").value = "People forget what they want to buy";
  await fire($("#idea-new-form"), "submit");
  await fire($("#idea-new-form"), "submit");
  const sent = requests.splice(0);
  assert.deepEqual(sent.map((r) => r.at), ["POST /api/ideas/preview", "POST /api/ideas", "GET /api/ideas"]);
  assert.equal(sent[1].body.peer, "#devboxes");
  assert.equal(sent[1].body.folder, "app");
  assert.equal(sent[1].body.reviewers, "devboxes");
  assert.equal("plan" in sent[1].body, false, "the playbook's plan, unedited");

  // A qa squad that can review is the default once it exists.
  state.squads = [any, devboxes, m365, qa];
  await open();
  assert.deepEqual(values("#idea-reviewers"), ["any", "devboxes", "qa"]);
  assert.equal($("#idea-reviewers").value, "qa");
  assert.equal($("#idea-peer").value, "#devboxes", "the owner's pick stays while it can take the work");

  // Never a paused or offline default, even the one picked before: with every one away, none
  // is picked, the field says so, and Start asks for one.
  await pick("#idea-peer", "laptop");
  await open();
  assert.equal($("#idea-peer").value, "office");
  peerOf("office").paused = true;
  await open();
  assert.deepEqual(options("#idea-peer"), [
    ["", "Pick a peer or squad"],
    ["office", "office (paused)"],
    ["laptop", "laptop (paused)"],
    ["standby", "standby (offline)"],
    ["#any", "#any (paused)"],
    ["#devboxes", "#devboxes (paused)"],
    ["#qa", "#qa (paused)"],
  ]);
  assert.equal($("#idea-peer").value, "");
  assert.equal($("#idea-peer-note").textContent, "Warning: Every peer and squad that can do the work is paused or offline: pick one, and the work waits for it.");
  assert.equal($("#idea-reviewers").value, "");
  $("#idea-problem").value = "People forget what they want to buy";
  await fire($("#idea-new-form"), "submit");
  assert.equal($("#idea-new-error").textContent, "Error: Pick the peer or squad that does the work.");
  assert.deepEqual(requests, []);
  peerOf("office").paused = false;

  // The last peer, folder and reviewers picked are kept by the browser for the page's profile,
  // and picked again when the dialog opens, after a reload too; another profile has its own.
  const stored = new Map();
  sandbox.localStorage = { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, String(v)) };
  const profile = document.createElement("meta");
  profile.setAttribute("name", "proofkin-profile");
  profile.setAttribute("content", "work");
  body.append(profile);
  await open();
  assert.equal($("#idea-reviewers").value, "qa");
  await pick("#idea-peer", "#devboxes");
  await pick("#idea-folder", "web");
  await pick("#idea-reviewers", "devboxes");
  assert.deepEqual(Object.fromEntries(stored), {
    "proofkin-idea-pick:work:peer": "#devboxes",
    "proofkin-idea-pick:work:folder": "web",
    "proofkin-idea-pick:work:reviewers": "devboxes",
  });
  vm.runInContext("ideaState.unsaved.clear()", sandbox);
  $("#idea-folder").replaceChildren();
  await open();
  assert.deepEqual([$("#idea-peer").value, $("#idea-folder").value, $("#idea-reviewers").value], ["#devboxes", "web", "devboxes"]);
  profile.setAttribute("content", "home");
  await open();
  assert.deepEqual([$("#idea-peer").value, $("#idea-folder").value, $("#idea-reviewers").value], ["office", "app", "qa"]);

  // A squad of many members keeps a short label.
  const crew = ["office", "c1", "c2", "c3", "c4", "c5", "c6", "c7"];
  state.squads = [any, qa, { name: "big", members: crew.map((name) => ({ name, online: name !== "c7" })) }];
  await open();
  await pick("#idea-reviewers", "big");
  assert.deepEqual(options("#idea-reviewers").at(-1), ["big", "#big (8 members, 7 connected)"]);
  assert.equal($("#idea-reviewers").querySelectorAll("option").at(-1).getAttribute("title"), crew.join(", "));
  assert.match($("#idea-reviewers-hint").textContent, / Members of #big: office, c1, c2, c3, c4, c5, c6, c7\.$/);
  profile.remove();
  delete sandbox.localStorage;

  // No squad fits: the reviewers say how to make one, and Start refuses inline.
  state.squads = [m365];
  await open();
  assert.deepEqual(options("#idea-reviewers"), [["", "No squad can review"]]);
  const how = "make one with New squad under Settings › Peers and allowlist, or run proofkin squad create NAME --member PEER, with a peer that runs coding tasks and shares a folder you may edit.";
  assert.equal($("#idea-reviewers-note").textContent, `Warning: No squad of yours has a connected member that can review the work: ${how}`);
  $("#idea-problem").value = "People forget what they want to buy";
  await fire($("#idea-new-form"), "submit");
  assert.equal($("#idea-new-error").textContent, `Error: No squad can review the implementation: ${how}`);
  assert.equal($("#idea-more").open, true);
  assert.equal(document.activeElement, $("#idea-reviewers"));
  assert.deepEqual(requests, []);

  // Nothing can do the work: none is offered, and the field says what to do.
  state.peers = peers.filter((p) => !["office", "laptop", "standby"].includes(p.name));
  await open();
  assert.deepEqual(options("#idea-peer"), [["", "No peer or squad can do the work"]]);
  assert.match($("#idea-peer-note").textContent, /^Warning: None of your connected peers can do the work: .*Microsoft 365 workers don't run coding steps\.$/);

  console.log("ok: New from an idea offers coding peers and squads that can do the work, marks paused and offline ones without defaulting to them, takes reviewers only from existing squads with short labels, and keeps the last picks for each profile");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
