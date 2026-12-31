// Cases for New from an idea's check of its choices (ui/idea.js), run by tests/ui.rs: a choice
// that can't work is said next to its field as soon as it is made, in the agent's words, and
// Start stops on it before asking for anything. The dialog loads from ui/index.html on the
// small fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs)
// and an API that records each request and answers as the agent would.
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
// The agent's check answers what `problemsFor` says of the choices it is sent; while `gate`
// is set, its answer waits for it.
const checks = [];
let problemsFor = () => ({});
let gate = null;
const requests = [];
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  if (request.at === "POST /api/ideas/check") {
    checks.push(request.body);
    const problems = problemsFor(request.body);
    if (gate) await gate;
    return { problems };
  }
  requests.push(request);
  if (request.at === "POST /api/ideas/preview") {
    return { preview: { target: `@${request.body.peer}`, folder: request.body.folder, reviewers: request.body.reviewers, lands: true, playbook_first: "spec @office:app Write the spec\n", stages: [] }, check: { ok: true, problems: [] } };
  }
  if (request.at === "POST /api/ideas") return { id: "idea-1", message: "Started idea-1." };
  if (request.at === "GET /api/ideas") return { ideas: [] };
  return assert.fail(`unexpected ${request.at}`);
}
function toast() {}

// office shares app, where it runs test and lint, and docs, which you may only read; laptop
// shares app too, without full access. Both share svc, whose repository keeps plan conventions
// (squad: devboxes, verify: fmt, clippy, checks: ci).
const data = { name: "data", access: "read-only" };
const conventions = { squad: "devboxes", verify: ["fmt", "clippy"], checks: "ci" };
const peers = [
  { name: "office", capabilities: ["copilot"], owner: null, new_repo: true, shares: [data, { name: "app", access: "full", pull_requests: true, checks: ["test", "lint"] }, { name: "docs", access: "read-only" }, { name: "svc", access: "full", pull_requests: true, checks: ["fmt", "clippy", "test"], conventions }] },
  { name: "laptop", capabilities: ["copilot"], owner: null, new_repo: false, shares: [data, { name: "app", access: "workspace-write", pull_requests: true, checks: ["test", "lint"] }, { name: "svc", access: "full", pull_requests: true, checks: ["fmt", "clippy", "unit"], conventions }] },
];
const member = (name) => ({ name, online: true });
const squads = [
  { name: "any", built_in: true, members: peers.map((p) => member(p.name)) },
  { name: "devboxes", members: [member("office"), member("laptop")] },
  { name: "qa", members: [member("office")] },
];
// The built-in checks, as GET /api/state lists them and the page keeps them (loadState).
const builtinChecks = [{ name: "deps" }, { name: "changed" }, { name: "spec:api" }];
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, toast, state: { peers, squads, builtinChecks } });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
vm.runInContext("initIdeas()", sandbox);

// ---------- helpers ----------
$("#idea-new-form").reset = () => {
  for (const input of $("#idea-new-form").querySelectorAll("input, textarea")) {
    if (input.getAttribute("type") !== "radio") input.value = "";
  }
};
async function pick(id, value) {
  $(id).value = value;
  await fire($(id), "change");
}
async function where(value) {
  for (const radio of document.querySelectorAll('input[name="idea-where"]')) radio.checked = radio.value === value;
  await fire(document.querySelector(`input[name="idea-where"][value="${value}"]`), "change");
}
const shown = () => ({
  peer: $("#idea-peer-error").textContent,
  folder: $("#idea-folder-error").textContent,
  repo: $("#idea-repo-error").textContent,
  reviewers: $("#idea-reviewers-error").textContent,
  checks: $("#idea-checks-note").textContent,
});
const none = { peer: "", folder: "", repo: "", reviewers: "", checks: "" };
// Errors and warnings say what they are in words, not only by their color (#2551).
const error = (text) => `Error: ${text}`;
const warning = (text) => `Warning: ${text}`;
async function start() {
  $("#idea-problem").value = "People forget what they want to buy";
  await fire($("#idea-new-form"), "submit");
}

const readOnly = "you may only read folder 'docs' on office: the flow's stages write their work there, so pick a folder you may edit";
const noChecks = "The implementation runs the checks test and lint: its checks need full access in folder 'app' on laptop; you have workspace-write. Fix it before then, or name checks the folder has.";
const offline = "no member of #devboxes that runs coding tasks is connected: connect one, or pick another peer or squad";
const gone = "there is no squad #qa for the reviewers: pick one of yours (#any, #devboxes), or make one with New squad under Settings › Peers and allowlist, or proofkin squad create qa --member NAME";
const laptopWhy = "laptop doesn't let you control it, so it doesn't link a new repository for you: let owner control it on its agent (proofkin peers control), or link the repository there";

(async () => {
  // Each field says where its words go.
  for (const [id, error] of [["#idea-peer", "idea-peer-error"], ["#idea-folder", "idea-folder-error"], ["#idea-repo", "idea-repo-error"], ["#idea-reviewers", "idea-reviewers-error"]]) {
    assert.ok($(id).getAttribute("aria-describedby").split(" ").includes(error), id);
    assert.equal($(`#${error}`).getAttribute("role"), "alert");
  }
  for (const id of ["#idea-folder", "#idea-repo-starter", "#idea-test", "#idea-lint"]) {
    assert.ok($(id).getAttribute("aria-describedby").split(" ").includes("idea-checks-note"), id);
  }

  // Opening the dialog checks what it picked for you.
  problemsFor = (c) => (c.folder === "docs" ? { folder: readOnly } : {});
  await fire($("#idea-new-btn"), "click");
  assert.deepEqual(checks.splice(0), [{ peer: "office", folder: "app", new_repo: null, reviewers: "qa", test: null, lint: null }]);
  assert.deepEqual(shown(), none);

  // A folder you may only read: said as soon as it's picked, before Start.
  await pick("#idea-folder", "docs");
  assert.deepEqual(checks.splice(0).map((c) => c.folder), ["docs"]);
  assert.deepEqual(shown(), { ...none, folder: error(readOnly) });
  assert.deepEqual(requests, [], "nothing but the check was asked");

  // Next runs the same check as Start and stops on it: inline, at the field, nothing previewed
  // or started.
  await start();
  assert.equal(checks.splice(0).length, 1);
  assert.deepEqual(requests, []);
  assert.equal($("#idea-new-error").textContent, error(readOnly));
  assert.equal(document.activeElement, $("#idea-folder"));
  assert.equal($("#idea-new-submit").disabled, false);
  assert.equal($("#idea-new-submit").textContent, "Next: preview the stages");

  // Another folder clears it.
  await pick("#idea-folder", "app");
  assert.deepEqual(shown(), none);

  // A squad with no connected member that can do the work.
  problemsFor = (c) => (c.peer === "#devboxes" ? { peer: offline } : {});
  await pick("#idea-peer", "#devboxes");
  assert.deepEqual(shown(), { ...none, peer: error(offline) });
  await start();
  assert.deepEqual(requests, []);
  assert.equal($("#idea-new-error").textContent, error(offline));
  assert.equal(document.activeElement, $("#idea-peer"));

  // A reviewers squad that no longer exists: said under Reviewers and checks, opened.
  $("#idea-more").open = false;
  problemsFor = () => ({ reviewers: gone });
  await pick("#idea-peer", "office");
  assert.deepEqual(shown(), { ...none, reviewers: error(gone) });
  assert.equal($("#idea-more").open, true);
  await start();
  assert.deepEqual(requests, []);
  assert.equal(document.activeElement, $("#idea-reviewers"));

  // A worker that can't have the new repository: said as soon as A new repository is picked.
  problemsFor = (c) => (c.new_repo !== null && c.peer === "laptop" ? { repo: laptopWhy } : {});
  await pick("#idea-peer", "laptop");
  assert.deepEqual(shown(), none);
  await where("new");
  assert.deepEqual(checks.at(-1), { peer: "laptop", folder: null, new_repo: "", starter: "static", private: true, owner: null, reviewers: "qa", test: null, lint: null });
  assert.deepEqual(shown(), { ...none, repo: error(laptopWhy) });
  // Its name is checked once typed; Start checks without it, as the next step checks it.
  await pick("#idea-repo", "wishlist");
  assert.equal(checks.at(-1).new_repo, "wishlist");
  checks.splice(0);
  await start();
  assert.deepEqual(checks.map((c) => c.new_repo), [""]);
  assert.deepEqual(requests, [], "no repository is planned or made");
  assert.equal($("#idea-new-error").textContent, error(laptopWhy));
  assert.equal(document.activeElement, $("#idea-repo"));

  // An answer that comes after a later one is dropped.
  let release;
  gate = new Promise((resolve) => {
    release = resolve;
  });
  problemsFor = () => ({ repo: "stale" });
  $("#idea-peer").value = "office";
  const late = fire($("#idea-peer"), "change");
  gate = null;
  problemsFor = () => ({});
  await pick("#idea-repo-starter", "python");
  release();
  await late;
  assert.deepEqual(shown(), none);

  // Checks: a default the owner didn't choose is never warned about, even where the agent's
  // check finds a problem with it. A check they named that the folder has, but runs without
  // the access it needs, is said in the agent's words. Neither stops Next or Start: they can be
  // fixed first.
  await where("folder");
  problemsFor = (c) => (c.peer === "laptop" && c.folder === "app" ? { checks: noChecks } : {});
  await pick("#idea-peer", "laptop");
  assert.deepEqual(shown(), none);
  await pick("#idea-test", "test");
  assert.equal(checks.at(-1).test, "test");
  assert.deepEqual(shown(), { ...none, checks: warning(noChecks) });
  checks.splice(0);
  await start();
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/ideas/preview"]);
  // Start, on the preview, checks the choices again: a choice that can't work now stops it,
  // back at its field.
  problemsFor = () => ({ peer: offline });
  await start();
  assert.deepEqual(requests, []);
  assert.equal($("#idea-new-error").textContent, error(offline));
  assert.equal($("#idea-new-fields").hidden, false);
  assert.equal(document.activeElement, $("#idea-peer"));
  problemsFor = (c) => (c.peer === "laptop" && c.folder === "app" ? { checks: noChecks } : {});
  await start();
  checks.splice(0);
  await start();
  assert.equal(checks.length, 1);
  assert.deepEqual(requests.map((r) => r.at), ["POST /api/ideas/preview", "POST /api/ideas", "GET /api/ideas"]);
  assert.equal(requests[1].body.peer, "laptop");
  assert.equal(requests[1].body.folder, "app");
  assert.equal($("#idea-new-dialog").open, false);

  // A folder whose repository keeps plan conventions: picking it moves the work to the squad
  // they name and fills Test and Lint with their verify checks, which aren't warned about even
  // where the agent's check finds a problem with them. The hint says where they came from and
  // that tests are left to the pull request's CI.
  problemsFor = (c) => (c.folder === "svc" ? { checks: "the access a default needs" } : {});
  await fire($("#idea-new-btn"), "click");
  assert.equal($("#idea-peer").value, "laptop", "the last peer picked");
  assert.equal($("#idea-folder").value, "app", "the last folder picked");
  await pick("#idea-folder", "svc");
  assert.equal($("#idea-peer").value, "#devboxes");
  assert.equal($("#idea-folder").value, "svc");
  assert.deepEqual([$("#idea-test").value, $("#idea-lint").value], ["fmt", "clippy"]);
  assert.deepEqual(checks.at(-1), { peer: "#devboxes", folder: "svc", new_repo: null, reviewers: "qa", test: "fmt", lint: "clippy" });
  assert.deepEqual(shown(), none);
  assert.equal($("#idea-checks-hint").textContent, "The checks the implementation runs: the folder's own, or a built-in one such as changed. Empty: test and lint. These come from the folder's conventions (verify: fmt, clippy). Tests are left to the pull request's CI (checks: ci): the worker doesn't run the checks CI runs.");
  // The list under them offers the folder's own checks, on every member, then the built-in ones.
  assert.deepEqual($("#idea-checks-list").querySelectorAll("option").map((o) => [o.getAttribute("value"), o.getAttribute("label")]), [
    ["fmt", "the folder's check"], ["clippy", "the folder's check"], ["test", "the folder's check"], ["unit", "the folder's check"],
    ["deps", "built-in check"], ["changed", "built-in check"], ["spec:api", "built-in check"],
  ]);
  // A check the owner names that the folder doesn't have is warned about, naming what to pick
  // instead; a built-in one isn't.
  await pick("#idea-test", "e2e");
  assert.deepEqual(shown(), { ...none, checks: warning("Folder 'svc' has no check e2e: pick one of its checks instead (fmt, clippy, test, unit), or a built-in one such as changed.") });
  await pick("#idea-test", "changed");
  assert.deepEqual(shown(), none);
  // A folder without conventions takes back the defaults the owner didn't change, and keeps the
  // one they typed.
  await pick("#idea-folder", "app");
  assert.deepEqual([$("#idea-test").value, $("#idea-lint").value], ["changed", ""]);
  assert.equal($("#idea-checks-hint").textContent, "The checks the implementation runs: the folder's own, or a built-in one such as changed. Empty: test and lint.");
  // A peer picked by hand stays as it is when a folder with conventions is picked.
  await pick("#idea-peer", "office");
  await pick("#idea-folder", "svc");
  assert.equal($("#idea-peer").value, "office");
  assert.deepEqual([$("#idea-test").value, $("#idea-lint").value], ["changed", "clippy"]);
  // A folder with no checks of its own says how to add one.
  sandbox.state.peers[0].shares.push({ name: "bare", access: "full", pull_requests: true });
  await pick("#idea-peer", "office");
  await pick("#idea-folder", "bare");
  await pick("#idea-lint", "style");
  assert.deepEqual(shown(), { ...none, checks: warning("Folder 'bare' has no checks of its own, so no check style: pick a built-in one such as changed instead, or ask its owner to add it with share add --check NAME=COMMAND.") });

  console.log("ok: New from an idea says why a choice can't work next to its field as soon as it is made, and Start stops on the same check before asking for anything; it takes its squad and checks from the folder's conventions and warns only about checks the owner named, saying what to pick instead");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
