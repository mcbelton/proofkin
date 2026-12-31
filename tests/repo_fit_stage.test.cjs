// Cases for Connect a repository's last stage, how well Proofkin fits the repository
// (ui/repo-connect.js, #1893), run by tests/ui.rs. The dialog loads from ui/index.html on the
// small fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and
// an API that records each request and answers as the agent would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");

mount(read("index.html"), "dialog", 'id="repo-connect-dialog"');
const opener = document.createElement("button");
opener.setAttribute("id", "connect-repo-btn");
body.append(opener);

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const request = { at: `${options.method ?? "GET"} ${p}`, body: options.body ? JSON.parse(options.body) : null };
  requests.push(request);
  const { status = 200, body: answered } = await answer(request);
  if (status >= 400) throw new Error(answered.error);
  return JSON.parse(JSON.stringify(answered));
}

const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, api, setTimeout, clearTimeout });
Object.assign(sandbox, { workerState: { list: [{ name: "builder" }] }, state: { squads: [] } });
vm.runInContext(read("repo-connect.js"), sandbox, { filename: "repo-connect.js" });
vm.runInContext("initRepoConnect()", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const form = $("#repo-connect-form");
form.reset = () => {
  for (const input of form.querySelectorAll("input, textarea")) {
    input.value = "";
    input.checked = false;
  }
};
const ok = $("#repo-connect-ok");
const steps = () => $("#repo-connect-steps").querySelectorAll("li[data-stage]")
  .map((li) => `${li.dataset.stage}: ${li.children[1].textContent}${li.hasAttribute("aria-current") ? " (shown)" : ""}`);
const DOCS = "https://github.com/mcbelton/proofkin/blob/main/";
const repo = { host: "github.com", slug: "acme/shop" };
const offered = {
  repo, service: "GitHub", kept: { account: { kind: "gh-auth", user: "octo" }, label: "gh auth account octo" },
  choices: [], stages: [{ id: "clone", title: "Clone it on each worker" }],
};
/** The clone stage: linked already as `folder` on builder, so there is nothing to change. */
const cloneFound = (folder) => ({
  found: {
    stage: "clone", repo, ask: null, lines: [`builder: has it already, as folder ${folder}`],
    detail: { kind: "clone", workers: [{ worker: "builder", folder, linked: true }], skipped: [] },
  },
});
/** A report with each status: a fix to read in the docs, one in the repository's settings, and
 * one with no link. */
const report = {
  folder: "shop", repo: "github.com/acme/shop", url: "https://github.com/acme/shop",
  rows: [
    { area: "host", title: "Host", status: "works_fully", status_label: "Works fully",
      why: "GitHub (github.com): pull requests, checks, reviews and merges all work", fix: null },
    { area: "tracker", title: "Tracker", status: "missing", status_label: "Missing",
      why: "No tracker is linked: plans aren't tracked as issues",
      fix: { text: "Link a GitHub repository as the tracker", link: `${DOCS}docs/lifecycle.md#tracked-work` } },
    { area: "ci", title: "CI", status: "works_partly", status_label: "Works partly",
      why: "Buildkite's commit status gates the merge; Proofkin can't read its logs",
      fix: { text: "Fix its failures by hand", link: `${DOCS}docs/ci-fix-logs.md` } },
    { area: "merge_rules", title: "Merge rules", status: "needs_a_person", status_label: "Needs a person",
      why: "2 required reviewers: pull requests wait for people",
      fix: { text: "Ask people to review Proofkin's pull requests, or change the main branch's rules",
        link: "https://github.com/acme/shop/settings/rules" } },
    { area: "workers", title: "Workers", status: "works_partly", status_label: "Works partly",
      why: "builder lacks cargo", fix: { text: "Install cargo on builder", link: null } },
  ],
};

/** Opens Connect, keeps the account the repository uses, and goes through its one stage. */
async function connect() {
  await fire(opener, "click");
  $("#repo-connect-url").value = "acme/shop";
  $("#repo-connect-workers").querySelector("input[value=builder]").checked = true;
  await fire(form, "submit");
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["POST /api/repo-connect/accounts", "POST /api/repo-connect/clone"]);
  assert.equal(ok.textContent, "Finish");
  assert.equal(document.activeElement, ok);
}

(async () => {
  // The last stage looks while Close already works, and focus is on it.
  let release;
  answer = (r) => {
    if (r.at.endsWith("/accounts")) return { body: offered };
    if (r.at.endsWith("/clone")) return { body: cloneFound("shop") };
    return new Promise((resolve) => { release = () => resolve({ body: report }); });
  };
  await connect();
  assert.deepEqual(steps(), ["clone: Nothing to change (shown)", "fit: Waiting"]);
  const finished = fire(ok, "click");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => [r.at, r.body]), [["GET /api/repos/shop/fit", null]],
    "it asks for the clone's folder, and sends nothing that changes anything");
  assert.equal($("#repo-connect-stage-h").textContent, "Connected");
  assert.equal($("#repo-connect-progress").textContent, "Reading how well Proofkin fits it…");
  assert.equal($("#repo-connect-progress").getAttribute("role"), "status");
  assert.deepEqual(steps(), ["clone: Nothing to change", "fit: Looking… (shown)"]);
  assert.equal(ok.textContent, "Close");
  assert.equal(ok.disabled, false);
  assert.equal(document.activeElement, ok);
  release();
  await finished;

  // Its five rows in order, each status in words beside its colour, why, then the fix.
  assert.equal($("#repo-connect-progress").textContent, "");
  assert.deepEqual(steps(), ["clone: Nothing to change", "fit: Shown: changes nothing (shown)"]);
  assert.equal($("#repo-fit-h").textContent, "How well Proofkin fits it: github.com/acme/shop");
  const rows = $("#repo-connect-detail").querySelectorAll("li.repo-fit-row");
  assert.deepEqual(rows.map((li) => li.dataset.area), ["host", "tracker", "ci", "merge_rules", "workers"]);
  const shown = rows.map((li) => {
    const badge = li.querySelector(".badge");
    return [li.querySelector(".repo-fit-title").textContent, badge.textContent, badge.dataset.status,
      badge.getAttribute("class"), li.querySelector(".repo-fit-why").textContent];
  });
  assert.deepEqual(shown, [
    ["Host", "Works fully", "works_fully", "badge ok", report.rows[0].why],
    ["Tracker", "Missing", "missing", "badge danger", report.rows[1].why],
    ["CI", "Works partly", "works_partly", "badge neutral", report.rows[2].why],
    ["Merge rules", "Needs a person", "needs_a_person", "badge warn", report.rows[3].why],
    ["Workers", "Works partly", "works_partly", "badge neutral", report.rows[4].why],
  ]);
  assert.equal(rows[0].querySelector(".repo-fit-fix"), null, "a row that works fully has no fix");
  const fixes = rows.slice(1).map((li) => {
    const fix = li.querySelector(".repo-fit-fix");
    const a = fix.querySelector("a");
    return [fix.textContent, a && [a.getAttribute("href"), a.getAttribute("target"), a.getAttribute("rel"), a.getAttribute("aria-label")]];
  });
  assert.deepEqual(fixes, [
    ["Fix: Link a GitHub repository as the tracker Read how",
      [`${DOCS}docs/lifecycle.md#tracked-work`, "_blank", "noopener", "Read how for Tracker (opens a new tab)"]],
    ["Fix: Fix its failures by hand Read how",
      [`${DOCS}docs/ci-fix-logs.md`, "_blank", "noopener", "Read how for CI (opens a new tab)"]],
    ["Fix: Ask people to review Proofkin's pull requests, or change the main branch's rules Open the setting",
      ["https://github.com/acme/shop/settings/rules", "_blank", "noopener", "Open the setting for Merge rules (opens a new tab)"]],
    ["Fix: Install cargo on builder", null],
  ]);
  assert.equal($("#repo-connect-stage-error").textContent, "");
  assert.equal($("#repo-connect-skip").hidden, true);
  await fire(ok, "click");
  assert.equal($("#repo-connect-dialog").open, false);
  assert.equal(document.activeElement, opener);
  assert.deepEqual(requests, []);

  // A report that can't be loaded: the stage says so in the server's words, and Connect still
  // finishes and closes.
  answer = (r) => {
    if (r.at.endsWith("/accounts")) return { body: offered };
    if (r.at.endsWith("/clone")) return { body: cloneFound("shop-2") };
    return { status: 400, body: { error: "there is no linked repository 'shop-2' on profile 'boss' or its digital workers" } };
  };
  await connect();
  await fire(ok, "click");
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["GET /api/repos/shop-2/fit"]);
  assert.equal($("#repo-connect-stage-h").textContent, "Connected");
  assert.equal($("#repo-connect-stage-error").textContent,
    "How well Proofkin fits it couldn't be loaded: there is no linked repository 'shop-2' on profile 'boss' or its digital workers. The repository is connected all the same.");
  assert.equal($("#repo-connect-stage-error").getAttribute("role"), "alert");
  assert.deepEqual(steps(), ["clone: Nothing to change", "fit: Couldn't load it (shown)"]);
  assert.equal($("#repo-connect-detail").children.length, 0);
  assert.equal($("#repo-connect-progress").textContent, "");
  assert.equal(ok.textContent, "Close");
  assert.equal(ok.disabled, false);
  await fire(ok, "click");
  assert.equal($("#repo-connect-dialog").open, false);

  // Closed before the report comes: its late answer is dropped.
  answer = (r) => {
    if (r.at.endsWith("/accounts")) return { body: offered };
    if (r.at.endsWith("/clone")) return { body: cloneFound("shop") };
    return new Promise((resolve) => { release = () => resolve({ body: report }); });
  };
  await connect();
  const late = fire(ok, "click");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => r.at), ["GET /api/repos/shop/fit"]);
  await fire(ok, "click");
  assert.equal($("#repo-connect-dialog").open, false);
  release();
  await late;
  assert.equal($("#repo-connect-detail").children.length, 0);

  assert.doesNotMatch(read("repo-connect.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: Connect a repository's last stage shows how well Proofkin fits the repository, a row each with its status in words, why and its fix's link, and says so when it can't be loaded, changing nothing");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
