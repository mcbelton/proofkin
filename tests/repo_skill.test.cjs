// Cases for Learn this repository's dialog (ui/repo-skill.js, #1157) as it drafts and proposes
// the repository's own skill, run by tests/ui.rs. The dialog loads from ui/index.html on the
// small fake page of tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs),
// ui/branches.js's diff and an API that records each request and answers as the agent would.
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

mount(index, "dialog", 'id="repo-skill-dialog"');
mount(index, "dialog", 'id="confirm-dialog"');

// ---------- the API ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  requests.push(`${method} ${p}${options.body ? ` ${options.body}` : ""}`);
  const { status = 200, body: answered } = await answer(`${method} ${p}`);
  if (status >= 400) {
    const err = new Error(answered.error);
    err.body = answered;
    throw err;
  }
  return JSON.parse(JSON.stringify(answered));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, console, api, setTimeout, clearTimeout,
  toast: (text, kind) => toasts.push({ text, kind }),
  stamp: (ms) => `at ${ms}`,
  loadGithub: async () => {},
});
vm.runInContext(read("branches.js"), sandbox, { filename: "branches.js" });
vm.runInContext(read("repo-skill.js"), sandbox, { filename: "repo-skill.js" });
vm.runInContext("initRepoSkill()", sandbox);
const S = vm.runInContext("({ openRepoSkill, repoSkill })", sandbox);

// ---------- helpers ----------
const tick = () => new Promise((resolve) => setImmediate(resolve));
const clean = (text) => text.replace(/\s+/g, " ").trim();
const box = $("#repo-skill-text");
const save = $("#repo-skill-save");
const form = $("#repo-skill-form");
const nameBox = $("#repo-skill-name");
async function pick(toRepo) {
  $("#repo-skill-to-repo").checked = toRepo;
  $("#repo-skill-to-folder").checked = !toRepo;
  await fire(toRepo ? $("#repo-skill-to-repo") : $("#repo-skill-to-folder"), "change");
}
async function typeName(name) {
  nameBox.value = name;
  await fire(nameBox, "input");
}
const opener = document.createElement("button");
body.append(opener);

const r = { name: "app", slug: "acme/app" };
const kept = "---\nname: app-dev\ndescription: How to change app\n---\nRun `make old`.\n";
const repository = {
  skills: [{ name: "app-dev", file: ".proofkin/skills/app-dev.md", text: kept }],
  left_out: [".proofkin/skills/big.md: it is 252 bytes over 64 KB (65,788 of 65,536 bytes, counted with LF line ends); skills go into prompts, keep them short"],
};
const saved = { text: "Run `make check`.", saved_ms: 1000 };
const draft = {
  text: "---\nname: app-dev\ndescription: How to change app\n---\n\nRun `make test`.",
  files: ["README.md", "Makefile"], provider: "copilot", model: "gpt-6-sol", tries: 1, at_ms: 2000,
  prompt_sha256: "ab", prompt_chars: 10, repository: "app-dev", updates: ".proofkin/skills/app-dev.md",
};
const shown = (more = {}) => ({ name: "app", saved, draft: null, repository, ...more });

(async () => {
  // The choice's markup: a group named by its legend, with its hint.
  const where = $("#repo-skill-to");
  assert.equal(where.localName, "fieldset");
  assert.equal(clean(where.querySelector("legend").textContent), "Where the skill goes");
  assert.equal(where.getAttribute("aria-describedby"), "repo-skill-to-hint");
  assert.match($("#repo-skill-to-hint").className, /\bmuted\b.*\bsmall\b/);
  assert.equal(nameBox.getAttribute("aria-describedby"), "repo-skill-name-hint");

  // It opens on the folder's own skill, as before: saved with the folder, AGENTS.md offered.
  answer = () => ({ body: shown() });
  await S.openRepoSkill(r, opener);
  assert.deepEqual(requests.splice(0), ["GET /api/repos/app/skill"]);
  assert.equal($("#repo-skill-to-folder").checked, true);
  assert.equal($("#repo-skill-to-repo").checked, false);
  assert.equal($("#repo-skill-name-field").hidden, true);
  assert.equal($("#repo-skill-agents-md-field").hidden, false);
  assert.equal(save.textContent, "Save the skill");
  assert.equal(box.value, saved.text);
  assert.equal($("#repo-skill-changes-h").textContent, "Changes from the saved skill");

  // In the repository: its skill's name, the file the pull request updates, and the box with
  // that file, compared with it.
  await pick(true);
  assert.equal($("#repo-skill-name-field").hidden, false);
  assert.equal($("#repo-skill-agents-md-field").hidden, true);
  assert.equal($("#repo-skill-agents-md-hint").hidden, true);
  assert.equal(save.textContent, "Open the pull request");
  assert.equal(nameBox.value, "app-dev", "the skill the repository keeps");
  assert.equal(
    $("#repo-skill-name-hint").textContent,
    "The repository has it: the pull request updates .proofkin/skills/app-dev.md. The repository's skills: app-dev. Left out: .proofkin/skills/big.md: it is 252 bytes over 64 KB (65,788 of 65,536 bytes, counted with LF line ends); skills go into prompts, keep them short.",
  );
  assert.equal(box.value, kept);
  assert.equal($("#repo-skill-changes").hidden, false);
  assert.equal($("#repo-skill-changes-h").textContent, "Changes from .proofkin/skills/app-dev.md");
  assert.equal($("#repo-skill-diff").textContent, "None: the box has .proofkin/skills/app-dev.md.");
  assert.equal($("#repo-skill-draft").textContent, "Draft again");

  // A skill it hasn't yet: the pull request adds it, from the folder's saved skill.
  await typeName("app-review");
  assert.equal(
    $("#repo-skill-name-hint").textContent.split(". ")[0],
    "The pull request adds .proofkin/skills/app-review.md",
  );
  assert.equal(box.value, saved.text);
  assert.equal($("#repo-skill-changes").hidden, true);
  await typeName("app-dev");
  assert.equal(box.value, kept);
  // What its owner typed stays when the place changes.
  box.value = "My own words.";
  await pick(false);
  assert.equal(box.value, "My own words.");
  assert.equal(save.textContent, "Save the skill");
  await pick(true);
  box.value = kept;

  // Draft drafts the repository's skill named; the draft fills the box, compared with the file.
  answer = () => ({ body: shown({ draft }) });
  await fire($("#repo-skill-draft"), "click");
  assert.deepEqual(requests.splice(0), ['POST /api/repos/app/skill/draft {"repository":"app-dev"}']);
  assert.equal(box.value, draft.text);
  assert.match(
    $("#repo-skill-state").textContent,
    /^Drafted at 2000 by Copilot's model \(gpt-6-sol\) for the repository's skill app-dev, from \.proofkin\/skills\/app-dev\.md: review and edit it, then open its pull request\. Nothing uses a draft\./,
  );
  const diff = $("#repo-skill-diff");
  assert.equal(diff.querySelector("summary").textContent, ".proofkin/skills/app-dev.md");
  assert.ok(diff.querySelectorAll(".diff-add").some((n) => n.textContent === "+Run `make test`."));
  assert.ok(diff.querySelectorAll(".diff-del").some((n) => n.textContent === "-Run `make old`."));

  // Opened again, a draft for the repository's skill picks the repository and its name.
  answer = () => ({ body: shown({ draft }) });
  await S.openRepoSkill(r, opener);
  requests.length = 0;
  assert.equal($("#repo-skill-to-repo").checked, true);
  assert.equal(nameBox.value, "app-dev");
  assert.equal(save.textContent, "Open the pull request");

  // Open the pull request: the text and the name, the button saying so meanwhile; a refusal
  // shows inline in the server's words and keeps the text.
  let release;
  answer = () => new Promise((resolve) => { release = resolve; });
  let submitted = fire(form, "submit");
  await tick();
  assert.deepEqual(requests.splice(0), [
    `POST /api/repos/app/skill/pull-request ${JSON.stringify({ text: draft.text.trim(), repository: "app-dev" })}`,
  ]);
  assert.equal(save.textContent, "Opening…");
  assert.equal(save.disabled, true);
  assert.equal(nameBox.disabled, true);
  assert.equal($("#repo-skill-to-folder").disabled, true);
  release({ status: 400, body: { error: "profile 'owner' is not signed in to GitHub" } });
  await submitted;
  assert.equal($("#repo-skill-error").textContent, "profile 'owner' is not signed in to GitHub");
  assert.equal($("#repo-skill-error").getAttribute("role"), "alert");
  assert.equal(box.value, draft.text);
  assert.equal(save.textContent, "Open the pull request");
  assert.equal(save.disabled, false);
  assert.ok($("#repo-skill-dialog").open);
  assert.deepEqual(toasts, []);

  // Opened: it says where, and the dialog closes back to the button that opened it.
  answer = () => ({
    body: shown({
      url: "https://github.com/acme/app/pull/9", file: ".proofkin/skills/app-dev.md",
      branch: "proofkin/skill-app-dev-1", updated: true,
    }),
  });
  document.scrolledTo = null;
  submitted = fire(form, "submit");
  await submitted;
  assert.equal(requests.splice(0).length, 1);
  assert.equal($("#repo-skill-error").textContent, "");
  assert.deepEqual(toasts.splice(0), [{
    text: "Opened pull request https://github.com/acme/app/pull/9: it updates .proofkin/skills/app-dev.md",
    kind: undefined,
  }]);
  assert.equal($("#repo-skill-dialog").open, false);
  assert.equal(document.activeElement, opener);
  assert.equal(document.scrolledTo, null, "the page behind it stays where it was (#4551)");

  // A name that can't be one is refused before anything is sent, in the name field.
  answer = () => ({ body: shown() });
  await S.openRepoSkill(r, opener);
  requests.length = 0;
  await pick(true);
  for (const [name, said] of [
    ["", "Name the skill: the repository keeps it as .proofkin/skills/<name>.md."],
    [".hidden", "The skill's name can have letters, digits, -, _ and ., at most 64, not starting with a dot."],
    ["a/b", "The skill's name can have letters, digits, -, _ and ., at most 64, not starting with a dot."],
  ]) {
    await typeName(name);
    box.value = "Run `make test`.";
    await fire(form, "submit");
    assert.deepEqual(requests, [], name);
    assert.equal($("#repo-skill-error").textContent, said);
    assert.equal(nameBox.getAttribute("aria-invalid"), "true");
    assert.equal(document.activeElement, nameBox);
    await fire($("#repo-skill-draft"), "click");
    assert.deepEqual(requests, [], `no draft for ${name}`);
  }

  // Back with the folder, Save the skill saves it there as before.
  await typeName("app-dev");
  assert.equal(nameBox.hasAttribute("aria-invalid"), false);
  await pick(false);
  answer = () => ({ body: shown() });
  await fire(form, "submit");
  assert.deepEqual(requests.splice(0), [
    `PUT /api/repos/app/skill ${JSON.stringify({ text: "Run `make test`.", agents_md: false })}`,
  ]);
  assert.deepEqual(toasts.splice(0).map((t) => t.text), ["Saved the skill for app"]);

  // No markup from strings, and no style attributes (the page's CSP blocks them).
  assert.doesNotMatch(read("repo-skill.js"), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|window\.confirm|style:/);
  console.log("ok: Learn this repository picks the folder or the repository, drafts the repository's skill from its file, and opens its pull request, refusing a name that can't be one before anything is sent");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
