// Cases for the Documents dialog's form (#1403), run by tests/ui.rs in node, a section each:
// - `page`: on the fake page of tests/fake-page.cjs, with ui/index.html's dialog, ui/docs.js
//   and app.js's own helpers, Show documents is the form's only action (the dialog's Close
//   closes it), and the dialog fills in the repository and the branch last read when it opens
//   again;
// - `stylesheet`: ui/app.css aligns the form's row at the top, gives its inputs and its button
//   one height, and at 1024, 1440 and 1920 px wide every row's labels and inputs line up.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const source = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
const index = source("index.html");
const section = process.argv[2];

async function page() {
  const store = new Map();
  const requests = [];
  let answer = () => assert.fail("no request was expected");
  const sandbox = {
    document, Node, HTMLElement: Element,
    Event: function Event(type) {
      return newEvent(type);
    },
    MutationObserver: class {
      observe() {}
    },
    localStorage: {
      getItem: (key) => store.get(key) ?? null,
      setItem: (key, value) => store.set(key, String(value)),
    },
    signIn: Promise.resolve(), authLost: false, token: "token",
    SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
    fetch: async (p, options = {}) => {
      const request = { method: options.method ?? "GET", path: p, body: JSON.parse(options.body ?? "null") };
      requests.push(request);
      const { status = 200, body } = answer(request);
      return { ok: status < 400, status, statusText: "", json: async () => body };
    },
    github: { repos: [{ name: "app", slug: "octo/app" }, { name: "site", slug: "octo/site" }] },
    state: { me: { shares: [{ name: "notes" }] }, runs: [], projects: [] },
    console,
  };
  loadApp(sandbox);
  Object.assign(sandbox, { showAuthError: () => assert.fail("the agent refused the page's token") });
  vm.runInContext(source("docs.js"), sandbox, { filename: "docs.js" });
  const docsView = vm.runInContext("docsView", sandbox);
  mount(index, "dialog", 'id="docs-dialog"');
  const docsOpen = new Element("button");
  docsOpen.id = "docs-open";
  document.body.append(docsOpen);
  docsView.init();

  // Show documents is the form's one action, its primary button: no Cancel beside it.
  const buttons = $("#docs-form").querySelectorAll("button");
  assert.deepEqual(buttons.map((b) => [b.id, b.getAttribute("type"), b.className, b.textContent]),
    [["docs-submit", "submit", "btn primary", "Show documents"]]);
  assert.equal($("#docs-cancel"), null);
  // The dialog's head still closes it.
  await fire(docsOpen, "click");
  assert.ok($("#docs-dialog").open);
  await fire($("#docs-close"), "click");
  assert.ok(!$("#docs-dialog").open);

  // Nothing shown yet: the dialog opens on the shared folders, the repository's fields empty.
  const answerFor = (source) => () => ({ body: { url: "/preview/cap/", source, documents: ["README.md"] } });
  const reopen = async () => {
    $("#docs-dialog").close();
    await fire(docsOpen, "click");
  };
  await reopen();
  assert.equal($("#docs-source").value, "share");
  assert.equal($("#docs-at").value, "");

  // A repository's documents at a branch: the next time, they are filled in again.
  $("#docs-source").value = "repo";
  await fire($("#docs-source"), "change");
  $("#docs-repo").value = "site";
  $("#docs-at").value = " feature/list ";
  answer = answerFor("octo/site at feature/list");
  await fire($("#docs-form"), "submit");
  assert.deepEqual(requests.at(-1).body, { repo: "site", branch: "feature/list" });
  await reopen();
  assert.equal($("#docs-source").value, "repo");
  assert.ok(!$("#docs-repo-field").hidden && !$("#docs-at-field").hidden);
  assert.equal($("#docs-repo").value, "site");
  assert.equal($("#docs-at").value, "feature/list");

  // A pull request is remembered as it was typed.
  $("#docs-at").value = "#12";
  answer = answerFor("octo/site at pull request #12");
  await fire($("#docs-form"), "submit");
  assert.deepEqual(requests.at(-1).body, { repo: "site", pull: 12 });
  await reopen();
  assert.equal($("#docs-repo").value, "site");
  assert.equal($("#docs-at").value, "#12");

  // Documents that failed to show aren't remembered; the error is the server's, and what was
  // typed stays.
  $("#docs-repo").value = "app";
  $("#docs-at").value = "nope";
  answer = () => ({ status: 404, body: { error: "octo/app has no branch nope" } });
  await fire($("#docs-form"), "submit");
  assert.equal($("#docs-error").textContent, "octo/app has no branch nope");
  assert.equal($("#docs-at").value, "nope");
  assert.ok(!$("#docs-submit").disabled);
  await reopen();
  assert.equal($("#docs-repo").value, "site");
  assert.equal($("#docs-at").value, "#12");

  // Opening on a given repository shows its tracked branch, not the one last read.
  $("#docs-dialog").close();
  docsView.open({ repo: "app" });
  assert.equal($("#docs-repo").value, "app");
  assert.equal($("#docs-at").value, "");

  // Another kind of documents shown last: the dialog opens on it, and the repository and
  // branch last read are still there under A linked repository.
  answer = answerFor("shared folder notes");
  $("#docs-source").value = "share";
  await fire($("#docs-source"), "change");
  await fire($("#docs-form"), "submit");
  assert.deepEqual(requests.at(-1).body, { share: "notes" });
  await reopen();
  assert.equal($("#docs-source").value, "share");
  assert.equal($("#docs-repo").value, "site");
  assert.equal($("#docs-at").value, "#12");

  // A repository no longer linked isn't offered: its branch doesn't go to another one.
  sandbox.github.repos = [{ name: "app", slug: "octo/app" }];
  await reopen();
  assert.equal($("#docs-repo").value, "app");
  assert.equal($("#docs-at").value, "");
  console.log("ok: Show documents is the only action and the last repository and branch come back");
}

function stylesheet() {
  const css = source("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  // Every rule as [selector, declarations], @media blocks' inner rules included.
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap(([, sel, body]) => {
    const decls = {};
    for (const part of body.split(";")) {
      const i = part.indexOf(":");
      if (i > 0) decls[part.slice(0, i).trim()] = part.slice(i + 1).trim();
    }
    return sel.split(",").map((s) => [s.trim(), decls]);
  });
  const declsOf = (selector) => {
    const found = rules.filter(([s]) => s === selector);
    assert.ok(found.length, `no rule for ${selector}`);
    return Object.assign({}, ...found.map(([, d]) => d));
  };
  const px = (v) => parseFloat(v) || 0;
  const sides = (v) => {
    const [a, b = a] = String(v ?? "0").split(/\s+/).map(px);
    return { block: a, inline: b };
  };

  // The row aligns at the top: a hint under its field makes no other field move.
  const form = declsOf(".docs-form");
  assert.equal(form.display, "flex");
  assert.equal(form["flex-wrap"], "wrap");
  assert.equal(form["align-items"], "flex-start");

  // Inputs and the button have one height, which their text and padding fit in.
  const heights = [".docs-form select", ".docs-form input", ".docs-form .btn"].map((s) => declsOf(s).height);
  assert.ok(/^\d+px$/.test(heights[0]), "the form's controls have a height");
  assert.deepEqual(heights, [heights[0], heights[0], heights[0]]);
  const height = px(heights[0]);
  const fieldText = px(declsOf(".field")["font-size"]) * 1.5;
  assert.ok(2 * sides(declsOf("dialog select").padding).block + 2 + fieldText <= height, "an input's text fits");
  assert.equal(declsOf(".docs-form .btn")["padding-block"], "0");
  assert.ok(14 * 1.5 + 2 <= height, "the button's label fits");

  // The button starts where the inputs do: under a label's line and the field's gap.
  const labelLine = px(declsOf(".docs-form .field > span:first-child")["line-height"]);
  assert.ok(labelLine > 0, "the labels have a line height");
  const inputTop = labelLine + px(declsOf(".field").gap);
  assert.equal(px(declsOf(".docs-form .dialog-actions")["margin-top"]), inputTop);

  // Each kind of documents' row, at 1024, 1440 and 1920 px: its fields and its button fit on one
  // line, and each label fits on one line in its field, so every input is at inputTop. Text is
  // half its size wide a character: labels are 13 px text, the button's 14 px.
  mount(index, "dialog", 'id="docs-dialog"');
  const labelOf = (id) => $(`#${id}`).closest("label").children[0].textContent;
  const rows = {
    run: ["docs-source", "docs-run"],
    share: ["docs-source", "docs-share"],
    repo: ["docs-source", "docs-repo", "docs-at"],
    project: ["docs-source", "docs-project"],
  };
  // Hints hang under their field's input.
  for (const id of ["docs-at", "docs-project"]) {
    assert.equal($(`#${id}`).nextElementSibling.id, `${id}-hint`);
  }
  const width = /^min\((\d+)px, calc\(100vw - (\d+)px\)\)$/.exec(declsOf("#docs-dialog").width);
  assert.ok(width, "the dialog's width is min(N px, 100vw - M px)");
  const border = px(declsOf("dialog").border);
  const bodyPadding = sides(declsOf("dialog .dialog-body").padding).inline;
  const gap = px(String(form.gap).split(/\s+/).at(-1));
  const [grow, , basis] = declsOf(".docs-form .field").flex.split(/\s+/);
  const button = 14 * 0.5 * "Show documents".length + 2 * sides(declsOf(".btn").padding).inline + 2;
  for (const viewport of [1024, 1440, 1920]) {
    const content = Math.min(Number(width[1]), viewport - Number(width[2])) - 2 * border - 2 * bodyPadding;
    for (const [kind, fields] of Object.entries(rows)) {
      const used = fields.length * px(basis) + button + gap * fields.length;
      assert.ok(used <= content, `at ${viewport} px the ${kind} row wraps (${used} px in ${content} px)`);
      const each = px(basis) + (Number(grow) ? (content - used) / fields.length : 0);
      for (const id of fields) {
        const label = labelOf(id);
        assert.ok(13 * 0.5 * label.length <= each, `at ${viewport} px "${label}" wraps in ${each} px`);
      }
    }
  }
  console.log("ok: the Documents form's labels, inputs and button line up at one height");
}

const sections = { page, stylesheet };
assert.ok(sections[section], `unknown section ${section}`);
(async () => sections[section]())().catch((err) => {
  console.error(err);
  process.exit(1);
});
