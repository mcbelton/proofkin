// Cases for Connect a repository's flow (ui/repo-connect.js, #1396), run by tests/ui.rs. The
// dialog loads from ui/index.html on the small fake page of tests/fake-page.cjs, with app.js's
// own functions (tests/app-loader.cjs) and an API that records each request and answers as the
// agent would.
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

mount(index, "dialog", 'id="repo-connect-dialog"');
const opener = document.createElement("button");
opener.setAttribute("id", "connect-repo-btn");
body.append(opener);

// ---------- the API ----------
// Each request as `METHOD path`, with its body parsed; `answer` answers it.
const requests = [];
// Every request, kept: what the whole flow confirmed.
const log = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  requests.push(request);
  log.push(request);
  const { status = 200, body: answered } = await answer(request);
  if (status >= 400) throw new Error(answered.error);
  return JSON.parse(JSON.stringify(answered));
}

const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, api, setTimeout, clearTimeout });
Object.assign(sandbox, {
  workerState: { list: [{ name: "builder" }, { name: "tester" }] },
  state: {
    squads: [{ name: "devs", members: [{ name: "builder" }, { name: "pat" }] }],
    // builder is a digital worker, devbox one of the owner's own peers, carol-pc another person's.
    trusted: [
      { name: "builder", own_peer: true }, { name: "devbox", own_peer: true },
      { name: "carol-pc", own_peer: false, other_person: true },
    ],
  },
});
vm.runInContext(read("repo-connect.js"), sandbox, { filename: "repo-connect.js" });
vm.runInContext("initRepoConnect()", sandbox);
const R = vm.runInContext("({ onRepoConnectProgress, repoConnect })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const form = $("#repo-connect-form");
// The fake page has no form reset: it empties what was typed, as the browser does.
form.reset = () => {
  for (const input of form.querySelectorAll("input, textarea")) {
    input.value = "";
    input.checked = false;
  }
};
const url = $("#repo-connect-url");
const ok = $("#repo-connect-ok");
const skip = $("#repo-connect-skip");
const radios = () => $("#repo-connect-choices").querySelectorAll("input[name=repo-connect-choice]");
async function pick(kind) {
  for (const r of radios()) r.checked = r.value === kind;
  await fire($("#repo-connect-choices"), "change");
}
async function typeUrl(text) {
  url.value = text;
  await fire(url, "change");
}
const steps = () => $("#repo-connect-steps").querySelectorAll("li[data-stage]")
  .map((li) => `${li.dataset.stage}: ${li.children[1].textContent}${li.hasAttribute("aria-current") ? " (shown)" : ""}`);
const lines = () => $("#repo-connect-lines").querySelectorAll("li").map((li) => li.textContent);
const confirmed = () => [...new Set(log.filter((r) => r.body?.confirm).map((r) => r.at))];

const repo = { host: "github.com", slug: "octo/app" };
const stages = [
  { id: "clone", title: "Clone it on each worker" },
  { id: "checks", title: "Find how to build, test and lint it" },
  { id: "skill", title: "Draft its skill" },
  { id: "ci", title: "Find its CI" },
  { id: "plan", title: "A first plan" },
];
const offered = (more = {}) => ({
  repo, service: "GitHub", kept: null, stages,
  choices: [
    { kind: "gh-auth", label: "An account the GitHub CLI signed in", hint: "gh keeps its token",
      fields: [{ name: "user", label: "GitHub login", secret: false, options: ["octo", "pat"] }] },
    { kind: "github-token", label: "A GitHub token", hint: "Kept in the OS credential store",
      fields: [{ name: "token", label: "Token", secret: true, options: [] }] },
  ],
  ...more,
});
const request = { url: "https://github.com/octo/app", workers: ["builder"], squad: null, folder: null };
const found = {
  clone: {
    stage: "clone", repo, ask: "Clone github.com/octo/app on builder and share it there as folder app?",
    lines: ["github.com/octo/app (private): the token kept for github.com/octo/app reaches it and can read and write it",
      "builder: clone it and share it as folder app, with full access for you and pull request steps"],
    detail: { kind: "clone", workers: [{ worker: "builder", folder: "app", linked: false }], skipped: [] },
  },
  checks: {
    stage: "checks", repo, ask: "Save the checks you keep on folder app of builder?",
    lines: ["The build-run-discovery task read 3 of its files, starting from the checks its build files propose",
      "test: make test (from Makefile target \"test\")", "lint: make lint (from Makefile target \"lint\")",
      "build: make build (from build-run-discovery: README says to build first)",
      "Git hooks: pre-commit (.pre-commit-config.yaml); it needs pre-commit, which this machine has",
      "Git hooks: lefthook (lefthook.yml); it needs lefthook, which this machine lacks: install lefthook",
      "Git hooks: or leave hooks out of verify: in the folder's plan conventions, so its steps don't run them"],
    detail: {
      kind: "checks", workers: [], existing: {}, read: ["README.md", "Makefile"], findings: "It builds with make.",
      proposals: [
        { name: "test", command: "make test", source: "Makefile target \"test\"" },
        { name: "lint", command: "make lint", source: "Makefile target \"lint\"" },
        { name: "build", command: "make build", source: "build-run-discovery: README says to build first" },
      ],
      hooks: { setups: [
        { kind: "pre-commit", config: ".pre-commit-config.yaml", text: "pre-commit (.pre-commit-config.yaml)", tool: "pre-commit", has_tool: true },
        { kind: "lefthook", config: "lefthook.yml", text: "lefthook (lefthook.yml)", tool: "lefthook", has_tool: false },
      ] },
    },
  },
  skill: {
    stage: "skill", repo, ask: "Save this skill for folder app on builder? Its model tasks follow it from then on",
    lines: ["Drafted the skill for app"], detail: { kind: "skill", workers: [], draft: { text: "Run `make test`." } },
  },
  ci: {
    stage: "ci", repo, ask: null, lines: ["GitHub Actions: ci.yml runs on pull requests"],
    detail: { kind: "ci", workflows: [{ file: "ci.yml", pull_requests: true }], other: [], add_ci: null },
  },
  plan: {
    stage: "plan", repo, ask: "Save it as your playbook connect-app, to start from Plan mode?",
    lines: ["The discover playbook on builder's folder app"],
    detail: { kind: "plan", playbook: "connect-app", description: "First plan", text: "# plan\n" },
  },
};
/** The agent: what each stage finds, and its change once confirmed; and how well Proofkin fits it. */
function agent(r) {
  if (r.at === "POST /api/repo-connect/accounts") return { body: offered() };
  if (r.at === "POST /api/repo-connect/account") return { body: { repo, reach: { permission: "write", private: true } } };
  if (r.at === "GET /api/repos/app/fit") {
    return { body: { folder: "app", repo: "github.com/octo/app", url: "https://github.com/octo/app", rows: [] } };
  }
  const stage = r.at.slice("POST /api/repo-connect/".length);
  if (r.body.confirm) return { body: { done: { stage, lines: [`${stage}: changed`] } } };
  return { body: { found: found[stage] } };
}

(async () => {
  // Opening: the form, with the owner's digital workers, own peers (#2191) and squads to pick.
  await fire(opener, "click");
  assert.ok($("#repo-connect-dialog").open);
  assert.equal(document.activeElement, url);
  assert.deepEqual($("#repo-connect-workers").querySelectorAll("input").map((i) => i.value), ["builder", "tester", "devbox"]);
  assert.deepEqual($("#repo-connect-workers").querySelectorAll("label").map((l) => l.textContent),
    ["builder", "tester", "devbox (your own peer)"]);
  assert.deepEqual($("#repo-connect-squad").querySelectorAll("option").map((o) => o.textContent), ["None", "#devs (2 members)"]);
  assert.equal($("#repo-connect-choices").children.length, 0);

  // A host the agent doesn't take: it refuses it, in its own words, and no account is offered.
  answer = () => ({ status: 400, body: { error: "https://gitlab.com/o/r is on gitlab.com: Connect a repository takes GitHub repositories (github.com or a GitHub Enterprise Server) and Azure DevOps repositories" } });
  await typeUrl("https://gitlab.com/o/r");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["POST /api/repo-connect/accounts", { url: "https://gitlab.com/o/r" }]]);
  assert.match($("#repo-connect-error").textContent, /is on gitlab\.com/);
  assert.equal($("#repo-connect-error").getAttribute("role"), "alert");
  assert.equal(radios().length, 0);
  assert.match($("#repo-connect-url-hint").textContent, /https:\/\/dev\.azure\.com\/organization\/project\/_git\/repo/);

  // A GitHub URL: the accounts the agent offers for its host, the first picked with its fields.
  answer = agent;
  await typeUrl("https://github.com/octo/app");
  assert.equal(requests.splice(0).length, 1);
  assert.equal($("#repo-connect-error").textContent, "");
  assert.deepEqual(radios().map((r) => [r.value, r.checked]), [["gh-auth", true], ["github-token", false]]);
  assert.deepEqual($("#repo-connect-gh-auth-user").querySelectorAll("option").map((o) => o.value), ["octo", "pat"]);
  assert.equal($("#repo-connect-github-token-token").getAttribute("type"), "password");
  const fields = (kind) => $(`#repo-connect-${kind}-${kind === "gh-auth" ? "user" : "token"}`).closest(".repo-connect-fields");
  assert.equal(fields("gh-auth").hidden, false);
  assert.equal(fields("github-token").hidden, true);
  await pick("github-token");
  assert.equal(fields("gh-auth").hidden, true);
  assert.equal(fields("github-token").hidden, false);

  // What is missing is said before anything is sent.
  await fire(form, "submit");
  assert.equal($("#repo-connect-error").textContent, "Pick the workers that work on it, or a squad.");
  $("#repo-connect-workers").querySelector("input[value=builder]").checked = true;
  await fire(form, "submit");
  assert.equal($("#repo-connect-error").textContent, "Fill in Token.");
  assert.equal(document.activeElement, $("#repo-connect-github-token-token"));
  assert.deepEqual(requests, []);

  // Connect and review: the account (its token beside it), then the clone stage looks.
  $("#repo-connect-github-token-token").value = "ghp_example";
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/repo-connect/account", { url: request.url, account: { kind: "github-token" }, token: "ghp_example" }],
    ["POST /api/repo-connect/clone", request],
  ]);
  assert.equal(form.hidden, true);
  assert.equal($("#repo-connect-run").hidden, false);
  assert.equal($("#repo-connect-run-h").textContent, "Connect github.com/octo/app");

  // Each stage, listed; the clone says what it found and waits for the OK.
  assert.deepEqual(steps(), [
    "clone: Waits for your OK (shown)", "checks: Waiting", "skill: Waiting", "ci: Waiting", "plan: Waiting", "fit: Waiting",
  ]);
  assert.equal($("#repo-connect-stage-h").textContent, "Clone it on each worker");
  assert.deepEqual(lines(), found.clone.lines);
  assert.equal($("#repo-connect-ask").textContent, found.clone.ask);
  assert.equal(ok.textContent, "Clone it");
  assert.equal(skip.hidden, false);
  assert.deepEqual(confirmed(), [], "looking changes nothing");

  // The OK clones: the same request, confirmed; then the checks stage looks, its progress shown.
  let release;
  answer = (r) => (r.body?.confirm ? agent(r) : new Promise((resolve) => { release = () => resolve(agent(r)); }));
  const cloned = fire(ok, "click");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/repo-connect/clone", { ...request, confirm: true }],
    ["POST /api/repo-connect/checks", request],
  ]);
  assert.equal(ok.textContent, "Looking…");
  assert.equal(ok.disabled, true);
  assert.equal(skip.disabled, true);
  R.onRepoConnectProgress({ type: "repo-connect", stage: "checks", progress: "Reading Makefile" });
  assert.equal($("#repo-connect-progress").textContent, "Reading Makefile…");
  release();
  await cloned;
  assert.deepEqual(steps().slice(0, 2), ["clone: Done", "checks: Waits for your OK (shown)"]);
  assert.equal($("#repo-connect-steps").querySelector("li[data-stage=clone] ul").textContent, "clone: changed");

  // The checks proposed are rows to keep, edit or drop, not lines again. Its hook setups are one
  // line of their own (#2523); only what this machine lacks of them stays a line, with its fix.
  assert.deepEqual(lines(), [found.checks.lines[0], found.checks.lines[5], found.checks.lines[6]]);
  assert.equal($("#repo-connect-hooks").textContent,
    "Git hooks: pre-commit (.pre-commit-config.yaml); lefthook (lefthook.yml).");
  assert.equal($("#repo-connect-hooks").getAttribute("class"), "muted small");
  assert.equal($("#repo-connect-detail").querySelector("pre").textContent, "It builds with make.");
  const rows = R.repoConnect.rows;
  assert.deepEqual(rows.map((r) => [r.name.value, r.command.value, r.keep.checked]), [
    ["test", "make test", true], ["lint", "make lint", true], ["build", "make build", true],
  ]);
  assert.equal(ok.textContent, "Save the checks");

  // None kept: said, and nothing is sent.
  for (const row of rows) row.keep.checked = false;
  await fire(ok, "click");
  assert.equal($("#repo-connect-stage-error").textContent, "Keep at least one check, or skip this stage.");
  assert.deepEqual(requests, []);

  // A refusal shows inline in the server's words, and keeps what was kept and edited.
  rows[0].keep.checked = true;
  rows[2].keep.checked = true;
  rows[2].command.value = "make all";
  answer = (r) => (r.body.confirm ? { status: 400, body: { error: "builder hasn't cloned github.com/octo/app yet" } } : agent(r));
  await fire(ok, "click");
  assert.equal(requests.splice(0).length, 1);
  assert.equal($("#repo-connect-stage-error").textContent, "builder hasn't cloned github.com/octo/app yet");
  assert.equal(rows[2].command.value, "make all");
  assert.equal(R.repoConnect.stages[1].state, "asks");
  assert.equal(ok.textContent, "Save the checks");
  assert.equal(ok.disabled, false);

  // The OK saves just the checks kept, as edited; then the skill is drafted for review.
  answer = agent;
  await fire(ok, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/repo-connect/checks", { ...request, confirm: true, checks: { test: "make test", build: "make all" } }],
    ["POST /api/repo-connect/skill", request],
  ]);
  assert.equal($("#repo-connect-stage-error").textContent, "");
  assert.equal(steps()[1], "checks: Done");
  assert.equal($("#repo-connect-text").value, "Run `make test`.");
  assert.equal(ok.textContent, "Save the skill");

  // Skip: the skill isn't saved, nothing is sent but the next stage's look.
  await fire(skip, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["POST /api/repo-connect/ci", request]]);
  assert.equal(steps()[2], "skill: Skipped: nothing changed");

  // CI it has: nothing to change, so Next goes on and there is nothing to skip.
  assert.equal($("#repo-connect-ask").textContent, "");
  assert.equal(ok.textContent, "Next");
  assert.equal(skip.hidden, true);
  await fire(ok, "click");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/repo-connect/plan"]);
  assert.equal(steps()[3], "ci: Nothing to change");

  // A first plan, left unconfirmed: closing changes nothing. The last stage only reads how
  // well Proofkin fits it, from the folder the clone stage found.
  assert.equal($("#repo-connect-text").value, "# plan\n");
  assert.equal(ok.textContent, "Save the plan");
  await fire(skip, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["GET /api/repos/app/fit", null]]);
  assert.equal($("#repo-connect-stage-h").textContent, "Connected");
  assert.deepEqual(lines(), ["2 of 5 stages made their change."]);
  assert.deepEqual(steps(), [
    "clone: Done", "checks: Done", "skill: Skipped: nothing changed", "ci: Nothing to change", "plan: Skipped: nothing changed",
    "fit: Shown: changes nothing (shown)",
  ]);
  assert.deepEqual(confirmed(), ["POST /api/repo-connect/clone", "POST /api/repo-connect/checks"],
    "only the clone and the checks were confirmed: the skill and the plan weren't saved");
  assert.equal(ok.textContent, "Close");
  await fire(ok, "click");
  assert.equal($("#repo-connect-dialog").open, false);
  assert.equal(document.activeElement, opener);

  // Opened again: a repository that keeps its account offers to keep it, and connects nothing.
  answer = (r) => (r.at.endsWith("/accounts")
    ? { body: offered({ kept: { account: { kind: "gh-auth", user: "octo" }, label: "gh auth account octo" } }) }
    : agent(r));
  await fire(opener, "click");
  assert.equal(form.hidden, false);
  assert.equal($("#repo-connect-run").hidden, true);
  assert.equal($("#repo-connect-error").textContent, "");
  // Submitted before the accounts for its URL were shown: they show first, and nothing connects.
  url.value = "octo/app";
  $("#repo-connect-squad").value = "devs";
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/repo-connect/accounts"]);
  assert.equal($("#repo-connect-error").textContent, "Pick the account it uses, then connect.");
  assert.deepEqual(radios().map((r) => [r.value, r.checked]), [["keep", true], ["gh-auth", false], ["github-token", false]]);
  assert.match($("#repo-connect-choices").textContent, /Keep the account it uses: gh auth account octo/);
  // A stage that fails says so in the server's words, and can be tried again.
  answer = (r) => (r.at.endsWith("/clone") ? { status: 400, body: { error: "the token for github.com/octo/app is wrong" } } : agent(r));
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/repo-connect/clone", { url: "octo/app", workers: [], squad: "devs", folder: null }],
  ]);
  assert.equal($("#repo-connect-stage-error").textContent, "the token for github.com/octo/app is wrong");
  assert.equal(steps()[0], "clone: Failed (shown)");
  assert.equal(ok.textContent, "Try again");
  answer = agent;
  await fire(ok, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body.confirm]), [["POST /api/repo-connect/clone", undefined]]);
  assert.equal(steps()[0], "clone: Waits for your OK (shown)");
  // Cancel: the clone isn't confirmed, so nothing is changed.
  await fire($("#repo-connect-close"), "click");
  assert.equal($("#repo-connect-dialog").open, false);
  assert.deepEqual(requests, []);
  assert.equal(confirmed().length, 2, "nothing more was confirmed");

  // Opened with a URL and a suggested login, and submitted before its accounts were found: the
  // lookup that replaces the first one still picks that login.
  const lookups = [];
  answer = (r) => new Promise((resolve) => { lookups.push(() => resolve(agent(r))); });
  sandbox.openRepoConnect({ currentTarget: opener }, "https://github.com/octo/app", "pat");
  $("#repo-connect-workers").querySelector("input[value=builder]").checked = true;
  const early = fire(form, "submit");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/repo-connect/accounts", "POST /api/repo-connect/accounts"]);
  for (const finish of lookups) finish();
  await early;
  assert.equal($("#repo-connect-error").textContent, "Pick the account it uses, then connect.");
  assert.equal($("#repo-connect-gh-auth-user").value, "pat");
  await fire($("#repo-connect-cancel"), "click");

  // An Azure DevOps repository: the accounts the agent offers for it (the Azure CLI's signed-in
  // user to pick, or a token kept as a secret), and the stages go on with the account picked.
  const azure = { host: "dev.azure.com", slug: "acme/app/app" };
  const azureUrl = "https://dev.azure.com/acme/app/_git/app";
  answer = (r) => {
    if (r.at.endsWith("/accounts")) {
      return { body: offered({ repo: azure, service: "Azure DevOps", choices: [
        { kind: "az-login", label: "The account the Azure CLI signed in", hint: "az keeps its sign-in",
          fields: [{ name: "user", label: "Azure DevOps user name", secret: false, options: ["ada@example.com"] }] },
        { kind: "azure-token", label: "An Azure DevOps token", hint: "Kept in the OS credential store",
          fields: [{ name: "token", label: "Token", secret: true, options: [] }] },
      ] }) };
    }
    if (r.at.endsWith("/account")) return { body: { repo: azure, reach: { permission: "write", private: true } } };
    return { body: { found: { ...found.clone, repo: azure, ask: `Clone dev.azure.com/acme/app/app on builder and share it there as folder app?` } } };
  };
  await fire(opener, "click");
  await typeUrl(azureUrl);
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["POST /api/repo-connect/accounts", { url: azureUrl }]]);
  assert.equal($("#repo-connect-error").textContent, "");
  assert.deepEqual(radios().map((r) => [r.value, r.checked]), [["az-login", true], ["azure-token", false]]);
  assert.deepEqual($("#repo-connect-az-login-user").querySelectorAll("option").map((o) => o.value), ["ada@example.com"]);
  assert.equal($("#repo-connect-azure-token-token").getAttribute("type"), "password");
  $("#repo-connect-workers").querySelector("input[value=builder]").checked = true;
  await fire(form, "submit");
  const azureRequest = { url: azureUrl, workers: ["builder"], squad: null, folder: null };
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [
    ["POST /api/repo-connect/account", { url: azureUrl, account: { kind: "az-login", user: "ada@example.com" } }],
    ["POST /api/repo-connect/clone", azureRequest],
  ]);
  assert.equal($("#repo-connect-run-h").textContent, "Connect dev.azure.com/acme/app/app");
  assert.equal(steps()[0], "clone: Waits for your OK (shown)");
  await fire($("#repo-connect-close"), "click");
  assert.deepEqual(requests, []);

  // Its CI stage (#1894): the base branch has no build validation, so the agent says whether the
  // repository's account may add the starter pipeline and its build validation policy.
  const starterPipeline = (more = {}) => ({
    path: ".azure-pipelines/proofkin-checks.yml", yaml: "# Added by Proofkin\ntrigger: none\n",
    name: "Proofkin checks", branch: "main", pipeline: null, committed: false,
    vm_image: "ubuntu-latest", checks: { test: "make test" }, may: true, why_not: null, ...more,
  });
  const starterAsk = "Add a starter pipeline to dev.azure.com/acme/app/app, with its account: commit "
    + ".azure-pipelines/proofkin-checks.yml to its main branch, then create the pipeline Proofkin checks "
    + "that runs it, then make that pipeline a blocking build validation of the main branch?";
  const pipelineUrl = "https://dev.azure.com/acme/app/_build?definitionId=7";
  const azureCi = (starter) => ({
    stage: "ci", repo: azure, ask: starter.may ? starterAsk : null,
    lines: [
      "No Azure Pipelines: the repository has no pipeline YAML, and az lists no pipeline that builds it",
      starter.may
        ? "Azure Pipelines: the main branch has no build validation. Proofkin can add a starter pipeline, Proofkin checks (.azure-pipelines/proofkin-checks.yml), that runs the checks test on ubuntu-latest, a job each, and make it the branch's blocking build validation, with the repository's account"
        : `Azure Pipelines: the main branch has no build validation, and Proofkin can't add a starter pipeline: ${starter.why_not}`,
    ],
    detail: { kind: "ci", workflows: [], pipelines: [], yaml: [], other: [], add_ci: null, starter },
  });
  /** Opens Connect on the Azure repository and skips to its CI stage, which finds `starter`. */
  async function toAzureCi(starter) {
    answer = (r) => {
      if (r.at.endsWith("/accounts")) {
        return { body: offered({ repo: azure, service: "Azure DevOps", choices: [
          { kind: "az-login", label: "The account the Azure CLI signed in", hint: "az keeps its sign-in",
            fields: [{ name: "user", label: "Azure DevOps user name", secret: false, options: ["ada@example.com"] }] },
        ] }) };
      }
      if (r.at.endsWith("/account")) return { body: { repo: azure, reach: { permission: "write", private: true } } };
      const stage = r.at.slice("POST /api/repo-connect/".length);
      if (stage === "ci") return r.body.confirm ? { body: { done: { stage, lines: ["Added pipeline Proofkin checks (#7)"], url: pipelineUrl } } } : { body: { found: azureCi(starter) } };
      return r.body?.confirm ? agent(r) : { body: { found: { ...found[stage], repo: azure } } };
    };
    await fire(opener, "click");
    await typeUrl(azureUrl);
    $("#repo-connect-workers").querySelector("input[value=builder]").checked = true;
    await fire(form, "submit");
    for (let i = 0; i < 3; i++) await fire(skip, "click");
    assert.equal(steps()[3], `ci: ${starter.may ? "Waits for your OK" : "Nothing to change"} (shown)`);
    requests.splice(0);
    log.splice(0);
  }

  // The account may: it asks first, with the pipeline's YAML to read, and adds them on the OK.
  await toAzureCi(starterPipeline());
  assert.equal($("#repo-connect-ask").textContent, starterAsk);
  assert.equal($("#repo-connect-detail").querySelector("summary").textContent,
    "The starter pipeline's YAML (.azure-pipelines/proofkin-checks.yml)");
  assert.equal($("#repo-connect-detail").querySelector("pre").textContent, "# Added by Proofkin\ntrigger: none\n");
  assert.equal($("#repo-connect-detail").querySelector(".note"), null);
  assert.equal(ok.textContent, "Add the pipeline");
  assert.equal(skip.hidden, false);
  assert.deepEqual(confirmed(), [], "nothing is added before the OK");
  let added;
  const agree = answer;
  answer = (r) => (r.body?.confirm ? new Promise((resolve) => { added = () => resolve(agree(r)); }) : agree(r));
  const adding = fire(ok, "click");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["POST /api/repo-connect/ci", {
    ...azureRequest, confirm: true, text: "# Added by Proofkin\ntrigger: none\n", committed: false,
  }]], "the OK sends the YAML it showed, and whether it was on the branch: it is added only as it was read");
  assert.equal(ok.textContent, "Adding…");
  assert.equal(ok.disabled, true);
  assert.equal(skip.disabled, true);
  added();
  await adding;
  assert.equal(steps()[3], "ci: Done");
  const link = $("#repo-connect-steps").querySelector("li[data-stage=ci] a");
  assert.equal(link.getAttribute("href"), pipelineUrl);
  assert.equal(link.textContent, "Open the pipeline");
  assert.equal(link.getAttribute("target"), "_blank");
  assert.deepEqual(confirmed(), ["POST /api/repo-connect/ci"]);
  await fire($("#repo-connect-close"), "click");

  // The person declines: Skip adds nothing.
  await toAzureCi(starterPipeline());
  assert.equal(ok.textContent, "Add the pipeline");
  await fire(skip, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["POST /api/repo-connect/plan", azureRequest]]);
  assert.equal(steps()[3], "ci: Skipped: nothing changed");
  assert.equal($("#repo-connect-steps").querySelector("li[data-stage=ci] a"), null);
  assert.deepEqual(confirmed(), [], "declined: nothing was added");
  await fire($("#repo-connect-close"), "click");

  // The account may not: it says why, once, and offers nothing to OK.
  const why = "ada@example.com lacks the permission: Edit policies on the project";
  await toAzureCi(starterPipeline({ may: false, why_not: why }));
  assert.equal($("#repo-connect-ask").textContent, "");
  const note = $("#repo-connect-detail").querySelector(".note");
  assert.equal(note.textContent, `Proofkin offers no starter pipeline: ${why}. Nothing is added.`);
  assert.equal(lines().filter((l) => l.includes(why)).length, 0, "why is said in the note, not again as a line");
  assert.equal(lines().length, 1);
  assert.equal($("#repo-connect-detail").querySelector("pre"), null, "no YAML is offered");
  assert.equal(ok.textContent, "Next");
  assert.equal(skip.hidden, true);
  await fire(ok, "click");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/repo-connect/plan"]);
  assert.equal(steps()[3], "ci: Nothing to change");
  assert.deepEqual(confirmed(), [], "nothing was added");
  await fire($("#repo-connect-close"), "click");
  requests.splice(0);

  // The hooks line (#2523) when the repository has none, when its setups couldn't be read (which
  // isn't none), and from an older agent that doesn't give them.
  const showChecks = (hooks, hookLines) => vm.runInContext("renderRepoConnectFound", sandbox)({
    ...found.checks, lines: [found.checks.lines[0], ...hookLines],
    detail: { ...found.checks.detail, proposals: [], hooks },
  });
  showChecks({ setups: [] }, ["Git hooks: none (no pre-commit, husky or lefthook config, and no core.hooksPath folder in its tree)"]);
  assert.equal($("#repo-connect-hooks").textContent,
    "Git hooks: none. It has no pre-commit, husky or lefthook config, and no core.hooksPath folder.");
  assert.deepEqual(lines(), [found.checks.lines[0]]);
  showChecks({ setups: [], error: "HEAD isn't a commit" }, ["Git hooks: not read: HEAD isn't a commit"]);
  assert.equal($("#repo-connect-hooks").textContent, "Git hooks: couldn't be read: HEAD isn't a commit");
  assert.equal($("#repo-connect-hooks").getAttribute("class"), "small", "a failed read isn't shown as none");
  assert.deepEqual(lines(), [found.checks.lines[0]]);
  showChecks(undefined, ["Git hooks: pre-commit (.pre-commit-config.yaml); it needs pre-commit, which this machine has"]);
  assert.equal($("#repo-connect-hooks"), null);
  assert.deepEqual(lines(), [found.checks.lines[0], found.checks.lines[4]], "an older agent's hook lines stay");

  // No markup from strings, and no style attributes (the page's CSP blocks them).
  assert.doesNotMatch(read("repo-connect.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: Connect a repository offers the accounts its host takes, then takes each stage through what it found to its owner's OK, saving only the checks kept and changing nothing a stage isn't confirmed for");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
