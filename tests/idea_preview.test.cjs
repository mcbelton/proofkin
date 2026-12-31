// Cases for New from an idea's Next (ui/idea.js), run by tests/ui.rs: Next previews the three
// stages, each stage's plans and their steps, where each step runs and its checks, its model
// runs and, where recent runs show it, about how long it takes, before anything runs. The first
// stage's plan is edited there and checked like any other plan, and Start runs it as edited.
// Both steps keep one frame (#2551): a header with the title, the intro and where you are, a body
// of section cards that alone scrolls, and a footer with Cancel, Back and the primary button.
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
    // A Microsoft 365 topic for a member without a grant (#2562): one error, the members and
    // commands folded under it, and Run without that content.
    : sent.knowledge?.includes("shop")
      ? {
        ok: false, steps: 3, claims: 0, problems: [{
          step: "spec", error: true, code: "m365-content",
          message: "step 'spec' gets Microsoft 365 content (labels: General) that office may not receive: it has no Microsoft 365 grant. Run without that content, or, if you decide it may have it, grant it: the plan check lists the commands",
          details: ["office: proofkin workiq grant office --labels General"],
          fixes: [{ label: "Run without that content", edits: [{ do: "remove", step: "spec", option: "context=shop" }] }],
        }],
      }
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
const app = { name: "app", access: "full", pull_requests: true, checks: ["test", "lint"], repo: "github.com/octo/shop" };
const peers = [
  { name: "office", capabilities: ["copilot"], owner: null, new_repo: true, shares: [data, app] },
  { name: "laptop", capabilities: ["copilot"], owner: null, new_repo: false, shares: [data, app] },
];
const squads = [{ name: "qa", members: [{ name: "office", online: true }] }];
// Knowledge (#2562): none is checked by default, not even a topic named like the folder or, from
// Microsoft 365, like its repository.
const knowledge = [
  { name: "app", chars: 120, tsg: null, workiq: null },
  { name: "notes", chars: 40, tsg: null, workiq: null },
  { name: "shop", chars: 300, tsg: null, workiq: ["General"] },
];
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, toast, state: { peers, squads, knowledge } });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("m365.js"), sandbox, { filename: "m365.js" });
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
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

/// The bodies of app.css's rules for `selector` (one of a rule's selectors), joined.
function rulesFor(selector) {
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sels]) => sels.split(",").map((s) => s.trim()).includes(selector))
    .map(([, , body]) => body.replace(/\s+/g, " ").trim()).join(" ");
}

/// The dialog's frame in `step` ("idea" or "preview"), #2551: a header with the title, the
/// one-line intro and where you are; a body that holds the step's pane; and a footer with the
/// error, Cancel, Back (on the preview) and the one primary button. On the idea's step the body
/// is section cards, each named by its heading, holding its fields.
function frame(step) {
  const form = $("#idea-new-form");
  assert.deepEqual(form.children.map((c) => c.id), ["idea-new-head", "idea-new-body", "idea-new-foot"]);
  const head = $("#idea-new-head");
  assert.deepEqual(head.children.map((c) => c.id), ["idea-new-h", "idea-new-intro", "idea-new-steps"]);
  assert.equal($("#idea-new-dialog").getAttribute("aria-labelledby"), "idea-new-h");
  assert.equal($("#idea-new-h").textContent, "New from an idea");
  const steps = $("#idea-new-steps").querySelectorAll("li");
  assert.deepEqual(steps.map((li) => li.textContent), ["1. The idea", "2. Preview the stages"]);
  assert.deepEqual(steps.filter((li) => li.getAttribute("aria-current") === "step").map((li) => li.id), [`idea-new-step-${step}`]);
  const body = $("#idea-new-body");
  assert.deepEqual(body.children.map((c) => c.id), ["idea-new-fields", "idea-preview"]);
  assert.equal($("#idea-new-fields").hidden, step !== "idea");
  assert.equal($("#idea-preview").hidden, step !== "preview");
  const foot = $("#idea-new-foot");
  assert.ok(foot.className.split(" ").includes("form-footer"));
  assert.ok(foot.contains($("#idea-new-error")));
  assert.deepEqual(foot.querySelectorAll("button").filter((b) => !b.hidden).map((b) => b.id),
    step === "idea" ? ["idea-new-cancel", "idea-new-submit"] : ["idea-new-cancel", "idea-new-back", "idea-new-submit"]);
  assert.deepEqual($("#idea-new-dialog").querySelectorAll("button.primary").map((b) => b.id), ["idea-new-submit"]);

  // The idea's step: a section card for each group, named by its heading, Reviewers and checks
  // folded; short fields in the field grid.
  const cards = $("#idea-new-fields").children;
  assert.deepEqual(cards.map((c) => [c.localName, c.className]), [
    ["section", "form-section"], ["section", "form-section"], ["section", "form-section"], ["details", "form-section"],
  ]);
  const named = cards.map((c) => {
    const h = c.localName === "details" ? c.querySelector("summary h3") : $(`#${c.getAttribute("aria-labelledby")}`);
    assert.ok(h && c.contains(h) && h.localName === "h3");
    return h.textContent;
  });
  assert.deepEqual(named, ["The idea", "Who does the work", "Where it goes", "Reviewers, checks and knowledge"]);
  const holds = [
    ["#idea-problem", "#idea-users", "#idea-constraints"],
    ["#idea-peer"],
    ['input[name="idea-where"]', "#idea-folder", "#idea-repo", "#idea-repo-starter", 'input[name="idea-repo-visibility"]', "#idea-repo-owner"],
    ["#idea-reviewers", "#idea-test", "#idea-lint", "#idea-knowledge"],
  ];
  holds.forEach((ids, at) => ids.forEach((id) => assert.ok(cards[at].contains($(id)), `${id} in ${named[at]}`)));
  assert.ok(cards[0].contains(vm.runInContext("ideaImages.box.node", sandbox)), "the images go with the idea");
  assert.equal(cards[3], $("#idea-more"));
  for (const id of ["#idea-folder", "#idea-repo-starter", "#idea-repo-owner", "#idea-test", "#idea-lint"]) {
    const grid = $(id).closest(".form-grid");
    assert.ok(grid, `${id} in a field grid`);
    assert.ok(!$(id).closest(".field").className.split(" ").includes("form-grid-full"), `${id} is a short field`);
  }
  assert.ok($("#idea-preview").className.split(" ").includes("form-section"));
}

// ui/app.css: the dialog fits the window, its header and footer keep their height, and only its
// body scrolls, keeping its scroll to itself.
{
  const has = (selector, ...decls) => {
    const rules = rulesFor(selector);
    for (const decl of decls) assert.ok(rules.includes(decl), `${selector} { ${decl} }: ${rules}`);
    return rules;
  };
  assert.match(rulesFor("dialog"), /max-height: calc\(100vh - 64px\)/);
  has("#idea-new-dialog", "width: min(760px, calc(100vw - 32px))", "overflow: hidden");
  assert.doesNotMatch(rulesFor("#idea-new-dialog"), /max-height/, "the dialog keeps every dialog's height limit");
  has("#idea-new-dialog[open]", "display: flex", "flex-direction: column");
  has("#idea-new-form", "flex: 1 1 auto", "min-height: 0", "padding: 0");
  has(".idea-new-head", "flex: none");
  has("#idea-new-form > .idea-new-foot", "flex: none", "position: static");
  has(".idea-new-body", "flex: 1 1 auto", "min-height: 0", "overflow: auto", "overscroll-behavior: contain");
  for (const selector of ["#idea-new-form", ".idea-new-head", "#idea-new-form > .idea-new-foot", ".idea-new-sections"]) {
    assert.doesNotMatch(rulesFor(selector), /overflow/, `${selector} doesn't scroll`);
  }
}

(async () => {
  assert.equal($("#idea-new-submit").textContent, "Next: preview the stages");
  await fire($("#idea-new-btn"), "click");
  assert.deepEqual(panes(), { fields: true, preview: false, back: false, submit: "Next: preview the stages" });
  frame("idea");
  $("#idea-problem").value = "People forget what they want to buy";

  // Next: the preview, and nothing but it asked for. Knowledge is empty by default, even with
  // a topic named like the folder.
  const boxes = () => $("#idea-knowledge").querySelectorAll('input[type="checkbox"]');
  assert.deepEqual(boxes().map((b) => [b.value, b.checked]), [["app", false], ["notes", false], ["shop", false]]);
  assert.deepEqual($("#idea-knowledge").querySelectorAll("label").map((l) => l.textContent),
    [" app (120 chars)", " notes (40 chars)", " shop (Microsoft 365 · General · 300 chars)"]);
  await submit();
  assert.deepEqual(requests.map((r) => r.at), ["POST /api/ideas/preview"]);
  assert.deepEqual(requests[0].body, {
    problem: "People forget what they want to buy", users: "", constraints: "", peer: "office", folder: "app",
    new_repo: null, reviewers: "qa", test: null, lint: null, knowledge: [], plan: null,
  });
  requests.splice(0);
  assert.equal($("#idea-new-dialog").open, true);
  assert.deepEqual(panes(), { fields: false, preview: true, back: true, submit: "Start" });
  frame("preview");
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
  assert.equal($("#idea-new-error").textContent, "Error: The first stage's plan can't run as it is: its check, under it, says why.");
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
  frame("idea");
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
  assert.equal($("#idea-preview-plan-note").textContent, "Warning: Your choices changed, so the first stage's plan was built again from its playbook, without your edit.");
  await submit();
  const started = requests.splice(0);
  assert.equal(started[0].at, "POST /api/ideas");
  assert.equal("plan" in started[0].body, false);

  // A Microsoft 365 topic the owner picks for a member without a grant (#2562): one error, Run
  // without that content first, the members and commands folded under it. Running without it
  // unpicks that topic, keeps the owner's other pick, and previews again.
  await fire($("#idea-new-btn"), "click");
  assert.deepEqual(boxes().map((b) => [b.value, b.checked]), [["app", false], ["notes", false], ["shop", false]]);
  $("#idea-problem").value = "People forget what they want to buy";
  for (const name of ["notes", "shop"]) {
    const box = boxes().find((b) => b.value === name);
    box.checked = true;
    await fire(box, "change");
  }
  requests.splice(0);
  await submit();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.knowledge]), [["POST /api/ideas/preview", ["notes", "shop"]]]);
  const refused = $("#idea-preview-check").querySelectorAll("li.bad");
  assert.equal(refused.length, 1);
  assert.deepEqual(refused[0].querySelectorAll("button").map((b) => b.textContent), ["Run without that content"]);
  const folded = refused[0].querySelector("details.plan-check-details");
  assert.equal(folded.querySelector("summary").textContent, "Members and commands (1)");
  assert.deepEqual(folded.querySelectorAll("li").map((li) => li.textContent), ["office: proofkin workiq grant office --labels General"]);
  assert.ok(refused[0].children.indexOf(refused[0].querySelector(".plan-check-fixes")) < refused[0].children.indexOf(folded),
    "Run without that content comes before the grant");
  await fire(refused[0].querySelector("button"), "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.knowledge, r.body.plan]), [["POST /api/ideas/preview", ["notes"], null]]);
  assert.deepEqual(boxes().map((b) => [b.value, b.checked]), [["app", false], ["notes", true], ["shop", false]]);
  assert.equal(said(), "✓ Its check found no problems.");
  assert.equal(document.activeElement, $("#idea-preview-plan"));

  assert.doesNotMatch(read("idea.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: Next previews the stages, their plans and steps before anything runs, and Start runs the first stage's plan as edited and checked; both steps keep the header, the section cards in a body that alone scrolls, and the footer; Knowledge is empty until the owner picks topics, and Microsoft 365 content a member may not have offers Run without that content before the grant");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
