// Cases for From an idea's A new repository (ui/idea.js) on a connected worker that isn't a
// digital worker of the owner's, run by tests/ui.rs. The New from an idea dialog loads from
// ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's own functions
// (tests/app-loader.cjs) and an API that records each request and answers as the agent would.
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
let answer = () => assert.fail("no request was expected");
// The agent's check of the choices: laptop can't have a new repository.
const laptopWhy = "laptop doesn't let you control it, so it doesn't link a new repository for you: let owner control it on its agent (proofkin peers control), or link the repository there";
const checks = [];
// Next's previews: nothing is made for them.
const previews = [];
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  if (request.at === "POST /api/ideas/check") {
    checks.push(request.body);
    const fresh = request.body.new_repo !== null;
    return { problems: fresh && request.body.peer === "laptop" ? { repo: laptopWhy } : {} };
  }
  if (request.at === "POST /api/ideas/preview") {
    previews.push(request.body);
    return { preview: { target: `@${request.body.peer}`, folder: request.body.new_repo, reviewers: request.body.reviewers, lands: true, playbook_first: "spec @office:wishlist Write the spec\n", stages: [] }, check: { ok: true, problems: [] } };
  }
  requests.push(request);
  const { status = 200, body: answered } = await answer(request);
  if (status >= 400) throw new Error(answered.error);
  return JSON.parse(JSON.stringify(answered));
}
const asked = [];
let confirmed = true;
async function confirmDialog(options) {
  asked.push(options);
  return confirmed;
}
const toasts = [];
function toast(text) {
  toasts.push(text);
}

// office: a connected worker on another machine, which links a new repository for this agent;
// laptop: one that doesn't (it doesn't let this agent control it), with a folder to work in.
const data = { name: "data", access: "read-only" };
const peers = [
  { name: "office", capabilities: ["copilot"], shares: [data], owner: null, new_repo: true },
  { name: "laptop", capabilities: ["copilot"], shares: [data, { name: "app", access: "full" }], owner: null, new_repo: false },
];
const squads = [{ name: "any", built_in: true, members: [{ name: "office", online: true }, { name: "laptop", online: true }] }];
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, confirmDialog, toast, state: { peers, squads } });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
vm.runInContext("initIdeas()", sandbox);

// ---------- helpers ----------
const form = $("#idea-new-form");
// The fake page has no form reset: it empties what was typed, as the browser does.
form.reset = () => {
  for (const input of form.querySelectorAll("input, textarea")) {
    if (input.getAttribute("type") !== "radio") input.value = "";
  }
};
async function pickPeer(name) {
  $("#idea-peer").value = name;
  await fire($("#idea-peer"), "change");
}
async function where(value) {
  for (const radio of document.querySelectorAll('input[name="idea-where"]')) radio.checked = radio.value === value;
  await fire(document.querySelector(`input[name="idea-where"][value="${value}"]`), "change");
}
const note = () => $("#idea-repo-error").textContent;
const plan = {
  slug: "octo/wishlist", visibility: "private", starter: "python", folder: "wishlist", profile: "office",
  summary: "Create the private repository octo/wishlist on github.com, owned by octo, from the Python service starter, and link it as folder wishlist on office with checks lint and test.",
};

(async () => {
  // The hint names connected workers, not only digital ones.
  assert.match($("#idea-repo-hint").textContent, /one of your digital workers, or a connected worker that lets you control it/);
  assert.equal($("#idea-repo").getAttribute("aria-describedby"), "idea-repo-hint idea-repo-error");

  await fire($("#idea-new-btn"), "click");
  assert.equal($("#idea-new-dialog").open, true);
  assert.deepEqual($("#idea-peer").querySelectorAll("option").map((o) => o.value), ["office", "laptop", "#any"]);

  // A peer that doesn't link a new repository for you says so, in the agent's words, only
  // for a new repository.
  await pickPeer("laptop");
  assert.equal(note(), "");
  await where("new");
  assert.equal($("#idea-repo-field").hidden, false);
  assert.equal($("#idea-folder-field").hidden, true);
  assert.equal(note(), `Error: ${laptopWhy}`);
  await pickPeer("office");
  assert.equal(note(), "");
  await pickPeer("laptop");
  await where("folder");
  assert.equal(note(), "", "a folder the peer shares needs no new repository");
  await where("new");
  await pickPeer("office");

  $("#idea-problem").value = "People forget what they want to buy";
  $("#idea-repo").value = "wishlist";
  $("#idea-repo-starter").value = "python";
  const fields = { starter: "python", private: true, owner: null, name: "wishlist", folder: "wishlist" };

  // Next previews the stages in the new repository, before anything is planned or made.
  await fire(form, "submit");
  assert.deepEqual(previews.map((b) => [b.peer, b.folder, b.new_repo, b.starter]), [["office", null, "wishlist", "python"]]);
  assert.deepEqual(requests, []);
  assert.match($("#idea-preview-intro").textContent, /^Work in the new repository wishlist on @office.*Start makes the repository first, once you confirm it\.$/);
  assert.equal($("#idea-new-submit").textContent, "Start");

  // The server refuses: inline, in its words, with what was typed kept and nothing started.
  const refusal = "office isn't signed in to GitHub on github.com, so it can't link a new repository";
  answer = () => ({ status: 400, body: { error: refusal } });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/new-repo", { ...fields, peer: "office", confirm: false }],
  ]);
  assert.equal($("#idea-new-error").textContent, `Error: ${refusal}`);
  assert.equal($("#idea-repo").value, "wishlist");
  assert.equal($("#idea-new-submit").disabled, false);
  assert.equal($("#idea-new-submit").textContent, "Start");
  assert.deepEqual(asked, []);

  // Declined: nothing is made, and no flow starts.
  answer = () => ({ body: { plan, message: `${plan.summary} Nothing is created until you confirm.` } });
  confirmed = false;
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/new-repo"]);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].title, "Create private octo/wishlist?");
  assert.equal(asked[0].body, `${plan.summary} Then the flow starts there.`);
  assert.equal($("#idea-new-error").textContent, "Nothing was created.");

  // Confirmed: the flow is asked for on office, with the new repository, confirmed.
  confirmed = true;
  const started = "Started idea-1: People forget what they want to buy. Made octo/wishlist as folder wishlist on office, which shares it with you; the spec starts once it does.";
  answer = (r) => {
    if (r.at === "POST /api/new-repo") return { body: { plan, message: plan.summary } };
    if (r.at === "POST /api/ideas") return { body: { id: "idea-1", message: started } };
    if (r.at === "GET /api/ideas") return { body: { ideas: [] } };
    return assert.fail(`unexpected ${r.at}`);
  };
  await fire(form, "submit");
  const sent = requests.splice(0);
  assert.deepEqual(sent.map((r) => r.at), ["POST /api/new-repo", "POST /api/ideas", "GET /api/ideas"]);
  assert.deepEqual(sent[0].body, { ...fields, peer: "office", confirm: false });
  const flow = sent[1].body;
  assert.equal(flow.peer, "office");
  assert.equal(flow.folder, null);
  assert.equal(flow.new_repo, "wishlist");
  assert.equal(flow.starter, "python");
  assert.equal(flow.private, true);
  assert.equal(flow.confirmed, true);
  assert.equal(flow.reviewers, "any");
  assert.equal($("#idea-new-dialog").open, false);
  assert.deepEqual(toasts, [started]);
  assert.equal($("#idea-dialog").open, true, "the flow's page opens");

  assert.doesNotMatch(read("idea.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: From an idea's A new repository goes to a connected worker that links it, saying when a peer can't, and starts the flow there only once confirmed");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
