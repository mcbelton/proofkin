// Cases for New from an idea's Next (ui/idea.js), run by tests/ui.rs: Next previews the three
// stages, each stage's plans and their steps, where each step runs and its checks, its model
// runs and, where recent runs show it, about how long it takes, before anything runs. The first
// stage's plan is edited there and checked like any other plan, and Start runs it as edited.
// The dialog loads from ui/index.html on the small fake page of tests/fake-page.cjs, with
// app.js's own functions (tests/app-loader.cjs) and an API that records each request and answers
// as the agent would.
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
// The preview as the agent builds it (src/idea/preview.rs): the spec playbook's plan for the
// peer and folder, or the owner's edit, which its check refuses while it names a peer that
// isn't one of theirs.
function previewOf(sent) {
  const target = sent.peer.startsWith("#") ? sent.peer : `@${sent.peer}`;
  const where = `${target}:${sent.folder ?? sent.new_repo}`;
  const original = `spec ${where} verify=spec:spec attempts=3 Write the spec\nok after spec approve @boss Accept it\nland after ok pr ${where} Spec\n`;
  const spec = sent.plan
    ? { playbook: "spec", text: sent.plan, edited: true, steps: [{ id: "sketch", kind: "model", runs: where, attempts: 1 }], model_runs: 1, most_model_runs: 1 }
    : {
      playbook: "spec", text: original, edited: false, model_runs: 1, most_model_runs: 3,
      steps: [
        { id: "spec", kind: "model", runs: where, checks: ["spec:spec"], attempts: 3 },
        { id: "ok", after: ["spec"], kind: "sign-off", runs: "@boss", attempts: 0 },
        { id: "land", after: ["ok"], kind: "pull request", runs: where, attempts: 0 },
      ],
    };
  const plan = (playbook, runs) => ({ playbook, text: `${playbook} ${where} Do it\n`, edited: false, steps: [{ id: playbook, kind: "model", runs: where, attempts: 1 }], model_runs: runs, most_model_runs: runs });
  const check = sent.plan?.includes("@nobody")
    ? { ok: false, steps: 1, claims: 0, problems: [{ step: "sketch", error: true, message: "nobody isn't a peer of yours" }] }
    : { ok: true, steps: 3, claims: 0, problems: [] };
  return {
    preview: {
      title: "People forget what they want to buy", target, folder: sent.folder ?? sent.new_repo, reviewers: sent.reviewers, lands: true,
      playbook_first: original,
      stages: [
        { key: "spec", title: "Spec and prototype", about: "user stories and a prototype", plans: [spec], model_runs: spec.model_runs, most_model_runs: spec.most_model_runs, took: { secs: 900, runs: 3 } },
        { key: "design", title: "Architecture and design", about: "the design package", plans: [plan("design", 2)], model_runs: 2, most_model_runs: 2, took: { secs: 5400, runs: 1 } },
        { key: "ready", title: "Readiness and the implementation plan", about: "readiness, then the implementation", plans: [plan("readiness", 1), plan("implement-spec", 3)], model_runs: 4, most_model_runs: 4 },
      ],
    },
    check,
  };
}
const requests = [];
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  if (request.at === "POST /api/ideas/check") return { problems: {} };
  requests.push(request);
  if (request.at === "POST /api/ideas/preview") return previewOf(request.body);
  if (request.at === "POST /api/ideas") return { id: "idea-1", message: "Started idea-1." };
  if (request.at === "GET /api/ideas") return { ideas: [] };
  return assert.fail(`unexpected ${request.at}`);
}
function toast() {}

const data = { name: "data", access: "read-only" };
const app = { name: "app", access: "full", pull_requests: true, checks: ["test", "lint"] };
const peers = [
  { name: "office", capabilities: ["copilot"], owner: null, new_repo: true, shares: [data, app] },
  { name: "laptop", capabilities: ["copilot"], owner: null, new_repo: false, shares: [data, app] },
];
const squads = [{ name: "qa", members: [{ name: "office", online: true }] }];
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, toast, state: { peers, squads } });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
vm.runInContext("initIdeas()", sandbox);

// ---------- helpers ----------
$("#idea-new-form").reset = () => {
  for (const input of $("#idea-new-form").querySelectorAll("input, textarea")) {
    if (input.getAttribute("type") !== "radio") input.value = "";
  }
};
const submit = () => fire($("#idea-new-form"), "submit");
const panes = () => ({
  fields: !$("#idea-new-fields").hidden,
  preview: !$("#idea-preview").hidden,
  back: !$("#idea-new-back").hidden,
  submit: $("#idea-new-submit").textContent,
});
const stages = () => $("#idea-preview-stages").querySelectorAll("li.idea-stage").map((li) => ({
  title: li.querySelector("h4").textContent,
  runs: li.querySelector("p.small").textContent,
  plans: li.querySelectorAll(".idea-preview-plan").map((p) => [p.querySelector("p").textContent, ...p.querySelectorAll("li").map((s) => s.textContent)]),
}));
const said = () => $("#idea-preview-check").textContent;
async function editPlan(text) {
  $("#idea-preview-plan").value = text;
  await fire($("#idea-preview-plan"), "change");
}

(async () => {
  assert.equal($("#idea-new-submit").textContent, "Next: preview the stages");
  await fire($("#idea-new-btn"), "click");
  assert.deepEqual(panes(), { fields: true, preview: false, back: false, submit: "Next: preview the stages" });
  $("#idea-problem").value = "People forget what they want to buy";

  // Next: the preview, and nothing but it asked for.
  await submit();
  assert.deepEqual(requests.map((r) => r.at), ["POST /api/ideas/preview"]);
  assert.deepEqual(requests[0].body, {
    problem: "People forget what they want to buy", users: "", constraints: "", peer: "office", folder: "app",
    new_repo: null, reviewers: "qa", test: null, lint: null, plan: null,
  });
  requests.splice(0);
  assert.equal($("#idea-new-dialog").open, true);
  assert.deepEqual(panes(), { fields: false, preview: true, back: true, submit: "Start" });
  assert.equal(document.activeElement, $("#idea-preview-h"));
  assert.equal($("#idea-preview-intro").textContent, "Work in folder app on @office, reviewed by #qa. Each stage's work lands by a pull request. Nothing has started: no run, repository or issue is made until Start.");

  // The three stages, their plans and steps: where each runs, its checks, the model runs and
  // about how long each stage takes where recent runs show it.
  assert.deepEqual(stages(), [
    {
      title: "1. Spec and prototype",
      runs: "1 model run, up to 3 if checks fail and steps try again · about 15 minutes, going by 3 recent runs",
      plans: [["Plan spec: 3 steps", "spec: model on @office:app · checks spec:spec · up to 3 tries", "ok: sign-off by @boss · after spec", "land: pull request on @office:app · after ok"]],
    },
    {
      title: "2. Architecture and design",
      runs: "2 model runs · about 1.5 hours, going by 1 recent run",
      plans: [["Plan design: 1 step", "design: model on @office:app"]],
    },
    {
      title: "3. Readiness and the implementation plan",
      runs: "4 model runs · no recent runs show how long it takes",
      plans: [["Plan readiness: 1 step", "readiness: model on @office:app"], ["Plan implement-spec: 1 step", "implement-spec: model on @office:app"]],
    },
  ]);
  const original = previewOf({ peer: "office", folder: "app" }).preview.playbook_first;
  assert.equal($("#idea-preview-plan").value, original);
  assert.equal(said(), "✓ Its check found no problems.");

  // An edit is checked like any other plan: its errors are said under it, and Start stops on
  // them without starting anything.
  const wrong = "sketch @nobody:app Sketch the wish list\n";
  await editPlan(wrong);
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.plan]), [["POST /api/ideas/preview", wrong]]);
  assert.equal(said(), "Can't run yet:Error (step sketch): nobody isn't a peer of yours");
  await submit();
  assert.deepEqual(requests, [], "nothing started");
  assert.equal($("#idea-new-error").textContent, "The first stage's plan can't run as it is: its check, under it, says why.");
  assert.equal(document.activeElement, $("#idea-preview-plan"));
  assert.equal(panes().submit, "Start");

  // A plan that checks out shows in the stages as edited.
  const edited = "sketch @office:app Sketch the wish list\n";
  await editPlan(edited);
  requests.splice(0);
  assert.equal(said(), "✓ Its check found no problems.");
  assert.deepEqual(stages()[0].plans, [["Plan spec, as you edited it: 1 step", "sketch: model on @office:app"]]);
  assert.equal(stages()[0].runs, "1 model run · about 15 minutes, going by 3 recent runs");

  // Back keeps the edit while the choices give the same plan.
  await fire($("#idea-new-back"), "click");
  assert.deepEqual(panes(), { fields: true, preview: false, back: false, submit: "Next: preview the stages" });
  await submit();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.plan]), [["POST /api/ideas/preview", null], ["POST /api/ideas/preview", edited]]);
  assert.equal($("#idea-preview-plan").value, edited);
  assert.equal($("#idea-preview-plan-note").textContent, "");
  assert.deepEqual(stages()[0].plans, [["Plan spec, as you edited it: 1 step", "sketch: model on @office:app"]]);

  // Start runs it as edited.
  await submit();
  const sent = requests.splice(0);
  assert.deepEqual(sent.map((r) => r.at), ["POST /api/ideas", "GET /api/ideas"]);
  assert.equal(sent[0].body.plan, edited);
  assert.equal(sent[0].body.peer, "office");
  assert.equal(sent[0].body.folder, "app");
  assert.equal($("#idea-new-dialog").open, false);
  assert.equal($("#idea-new-submit").textContent, "Next: preview the stages");

  // Other choices give another plan: an edit made for the old ones is said to be gone, and an
  // unedited plan isn't sent with Start.
  await fire($("#idea-new-btn"), "click");
  $("#idea-problem").value = "People forget what they want to buy";
  await submit();
  await editPlan(edited);
  await fire($("#idea-new-back"), "click");
  $("#idea-peer").value = "laptop";
  await fire($("#idea-peer"), "change");
  requests.splice(0);
  await submit();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.peer, r.body.plan]), [["POST /api/ideas/preview", "laptop", null]]);
  assert.equal($("#idea-preview-plan").value, previewOf({ peer: "laptop", folder: "app" }).preview.playbook_first);
  assert.equal($("#idea-preview-plan-note").textContent, "Your choices changed, so the first stage's plan was built again from its playbook, without your edit.");
  await submit();
  const started = requests.splice(0);
  assert.equal(started[0].at, "POST /api/ideas");
  assert.equal("plan" in started[0].body, false);

  assert.doesNotMatch(read("idea.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: Next previews the stages, their plans and steps before anything runs, and Start runs the first stage's plan as edited and checked");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
