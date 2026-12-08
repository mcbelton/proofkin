// Cases for the Documents dialog's reader layout (#1403), run by tests/ui.rs in node, a section
// each:
// - `page`: on the fake page of tests/fake-page.cjs, with ui/index.html's dialog, ui/docs.js
//   and app.js's own helpers, Full screen is a toggle in the dialog's head, kept in the browser,
//   and Escape still closes the dialog; the reader and Review with a model share the row under
//   the form, the panel beside the reader and nothing under them; the panel's heading collapses
//   it to a rail and back, kept in the browser, and its Review with a model… starts review-docs;
// - `stylesheet`: ui/app.css lets the reader fill the dialog (full screen, the window), and at
//   1024, 1440 and 1920 px wide, with the panel open or collapsed and full screen or not, the
//   reader is wide enough that ui/docs-reader.css keeps its documents list beside the document.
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
  const started = [];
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
      assert.equal(`${options.method} ${p}`, "POST /api/documents");
      const body = { url: "/preview/cap/", source: "shared folder notes", documents: ["README.md", "spec/SPEC.md"],
        review: false, findings: [] };
      return { ok: true, status: 200, statusText: "", json: async () => body };
    },
    github: { repos: [] },
    state: { me: { shares: [{ name: "notes" }] }, runs: [], projects: [] },
    console,
  };
  loadApp(sandbox);
  Object.assign(sandbox, {
    showAuthError: () => assert.fail("the agent refused the page's token"),
    openPlaybookFill: (name, preset, { before } = {}) => {
      before?.();
      started.push({ name, preset: { ...preset } });
      return null;
    },
  });
  vm.runInContext(source("docs.js"), sandbox, { filename: "docs.js" });
  const docsView = vm.runInContext("docsView", sandbox);

  // The page as a browser loads it: the dialog of ui/index.html, the button that opens it,
  // docs.js started and app.js's guard on the dialog (Escape closes it).
  let docsOpen = null;
  const load = () => {
    $("#docs-dialog")?.remove();
    docsOpen?.remove();
    mount(index, "dialog", 'id="docs-dialog"');
    docsOpen = new Element("button");
    docsOpen.id = "docs-open";
    document.body.append(docsOpen);
    docsView.init();
    sandbox.guardDialog($("#docs-dialog"));
  };
  const show = async () => {
    if (!$("#docs-dialog").open) await fire(docsOpen, "click");
    await fire($("#docs-form"), "submit");
    assert.equal($("#docs-status").textContent, "2 documents of shared folder notes");
    await fire($("#docs-frame"), "load");
  };
  const classes = (id) => $(`#${id}`).className.split(/\s+/);

  // ---------- full screen ----------
  load();
  // A toggle in the dialog's head, named for what it does; off at first.
  const head = $("#docs-dialog").querySelector(".card-head");
  assert.ok(head.contains($("#docs-full")));
  assert.equal($("#docs-full").getAttribute("type"), "button");
  assert.equal($("#docs-full").textContent, "Full screen");
  assert.equal($("#docs-full").getAttribute("aria-pressed"), "false");
  assert.ok(!classes("docs-dialog").includes("full"));

  // On, the dialog takes the window with the documents still in it.
  await show();
  await fire($("#docs-full"), "click");
  assert.equal($("#docs-full").getAttribute("aria-pressed"), "true");
  assert.ok(classes("docs-dialog").includes("full"));
  assert.ok(!$("#docs-frame").hidden && $("#docs-dialog").open);

  // Escape still closes it; it opens full screen again, after a reload as well.
  await fire($("#docs-dialog"), "keydown", { key: "Escape" });
  assert.ok(!$("#docs-dialog").open);
  await fire(docsOpen, "click");
  assert.ok(classes("docs-dialog").includes("full"));
  load();
  assert.equal($("#docs-full").getAttribute("aria-pressed"), "true");
  assert.ok(classes("docs-dialog").includes("full"));

  // Off again, and so it stays.
  await fire(docsOpen, "click");
  await fire($("#docs-full"), "click");
  assert.equal($("#docs-full").getAttribute("aria-pressed"), "false");
  assert.ok(!classes("docs-dialog").includes("full"));
  assert.ok(classes("docs-dialog").includes("tall"), "the dialog keeps its own classes");
  load();
  assert.equal($("#docs-full").getAttribute("aria-pressed"), "false");
  assert.ok(!classes("docs-dialog").includes("full"));

  // ---------- Review with a model, beside the reader ----------
  await show();
  assert.ok(!$("#docs-frame").hidden && !$("#docs-review").hidden);
  // The reader (its progress in its place while the documents load) and the panel share one row
  // under the form, the panel after the reader, and nothing comes under them.
  const main = $("#docs-main");
  assert.deepEqual(main.children.map((c) => c.id), ["docs-frame", "docs-loading", "docs-review"]);
  assert.equal(main.parentNode.className, "dialog-body docs-body");
  assert.equal(main.nextElementSibling, null);
  assert.equal(main.previousElementSibling.id, "docs-status");

  // Its heading is the toggle that collapses it; all of the review is in what it collapses.
  const toggle = () => $("#docs-review-toggle");
  assert.equal($("#docs-review").getAttribute("aria-labelledby"), "docs-review-h");
  assert.deepEqual($("#docs-review-h").children, [toggle()]);
  assert.equal(toggle().getAttribute("type"), "button");
  assert.equal(toggle().textContent, "Review with a model");
  assert.equal(toggle().getAttribute("aria-controls"), "docs-review-body");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(!$("#docs-review-body").hidden);
  for (const id of ["docs-review-docs", "docs-review-hint", "docs-review-start", "docs-findings", "docs-review-error"]) {
    assert.ok($("#docs-review-body").contains($(`#${id}`)), `${id} is in the panel`);
  }

  // Review with a model… starts review-docs with the documents chosen there; the playbook's
  // dialog takes this one's place.
  $("#docs-review-docs").value = "spec/SPEC.md";
  await fire($("#docs-review-start"), "click");
  assert.deepEqual(started, [{ name: "review-docs", preset: { folder: "notes", docs: "spec/SPEC.md" } }]);
  assert.ok(!$("#docs-dialog").open);

  // Collapsed, the panel is a rail with its toggle only, and the reader takes the room.
  await show();
  await fire(toggle(), "click");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.ok($("#docs-review-body").hidden);
  assert.ok(classes("docs-review").includes("collapsed"));
  assert.ok(!$("#docs-review").hidden, "the rail stays, to open it again");

  // It stays collapsed when other documents show, and after a reload.
  await fire($("#docs-form"), "submit");
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.ok($("#docs-review-body").hidden);
  load();
  assert.equal(toggle().getAttribute("aria-expanded"), "false");
  assert.ok($("#docs-review-body").hidden && classes("docs-review").includes("collapsed"));

  // Open again, and so it stays.
  await show();
  await fire(toggle(), "click");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(!$("#docs-review-body").hidden && !classes("docs-review").includes("collapsed"));
  load();
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  assert.ok(!$("#docs-review-body").hidden);
  console.log("ok: Full screen and Review with a model beside the reader, each kept in the browser");
}

/** A stylesheet's rules in order, as { media, selector, decls }: `media` is the max-width (px)
 * of the @media block a rule is in (its condition's text without one), else null. */
function rulesOf(file) {
  const css = source(file).replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  const add = (text, media) => {
    for (const [, selectors, body] of text.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const decls = {};
      for (const part of body.split(";")) {
        const i = part.indexOf(":");
        if (i > 0) decls[part.slice(0, i).trim()] = part.slice(i + 1).trim();
      }
      for (const selector of selectors.split(",")) rules.push({ media, selector: selector.trim(), decls });
    }
  };
  let top = "";
  let i = 0;
  for (let at; (at = css.indexOf("@media", i)) >= 0;) {
    top += css.slice(i, at);
    const open = css.indexOf("{", at);
    let end = open;
    let depth = 0;
    do {
      if (css[end] === "{") depth += 1;
      else if (css[end] === "}") depth -= 1;
      end += 1;
    } while (depth > 0);
    const condition = css.slice(at, open);
    const max = /max-width:\s*(\d+)px/.exec(condition);
    add(css.slice(open + 1, end - 1), max ? Number(max[1]) : condition.trim());
    i = end;
  }
  add(top + css.slice(i), null);
  return rules;
}

/** What `selector` declares in a window `width` px wide: its own rules, then those of the
 * max-width @media blocks that apply. */
function declared(rules, selector, width = Infinity) {
  const own = rules.filter((r) => r.selector === selector && r.media === null);
  const narrow = rules.filter((r) => r.selector === selector && typeof r.media === "number" && width <= r.media);
  assert.ok(own.length, `no rule for ${selector}`);
  return Object.assign({}, ...own.map((r) => r.decls), ...narrow.map((r) => r.decls));
}

function stylesheet() {
  const app = rulesOf("app.css");
  const reader = rulesOf("docs-reader.css");
  const px = (v) => parseFloat(v) || 0;
  const inline = (v) => {
    const [a, b = a] = String(v ?? "0").split(/\s+/).map(px);
    return b;
  };

  // Full screen, the dialog takes the window edge to edge.
  const full = declared(app, "#docs-dialog.full");
  assert.deepEqual([full.width, full.height, full["max-width"], full["max-height"], full.margin, full.border],
    ["100%", "100%", "none", "none", "0", "0"]);

  // The reader fills the dialog: the dialog's body is its height, a column whose last part, the
  // row of the reader and the panel, takes the rest; the reader fills its cell, and the panel
  // scrolls in itself so it never takes the reader's height.
  assert.equal(declared(app, "dialog.tall").height, "calc(100vh - 64px)");
  assert.equal(declared(app, "dialog.tall .dialog-body").height, "100%");
  assert.equal(declared(app, "dialog .dialog-body")["flex-direction"], "column");
  const row = declared(app, ".docs-main");
  assert.deepEqual([row.flex, row.display, row["grid-template-columns"], row["grid-template-rows"]],
    ["1 1 auto", "grid", "minmax(0, 1fr) auto", "minmax(0, 1fr)"]);
  const frame = declared(app, ".docs-frame");
  assert.deepEqual([frame["grid-column"], frame["grid-row"], frame.width, frame.height], ["1", "1", "100%", "100%"]);
  const panel = declared(app, ".docs-review");
  assert.deepEqual([panel["grid-column"], panel["grid-row"], panel.overflow, panel["min-height"]], ["2", "1", "auto", "0"]);
  // Collapsed, a rail no narrower than a 24 px target.
  assert.ok(px(declared(app, ".docs-review.collapsed").width) >= 24);

  // The documents list is beside the document in the reader (ui/docs-reader.css) when its
  // layout's grid has a row with "side" just before "main".
  const listBeside = (width) => {
    const root = declared(reader, "#docs-root", width);
    return root.display === "grid" && [...String(root["grid-template-areas"]).matchAll(/"([^"]+)"/g)]
      .some(([, areas]) => {
        const names = areas.trim().split(/\s+/);
        return names.indexOf("main") === names.indexOf("side") + 1 && names.includes("side");
      });
  };
  assert.ok(listBeside(1200) && !listBeside(400), "docs-reader.css puts the list beside only when there is room");

  const fixed = /^min\((\d+)px, calc\(100vw - (\d+)px\)\)$/.exec(declared(app, "#docs-dialog").width);
  assert.ok(fixed, "the dialog's width is min(N px, 100vw - M px)");
  for (const viewport of [1024, 1440, 1920]) {
    for (const fullScreen of [false, true]) {
      for (const open of [true, false]) {
        const dialogWidth = fullScreen ? viewport : Math.min(Number(fixed[1]), viewport - Number(fixed[2]));
        const border = px((fullScreen ? full : declared(app, "dialog", viewport)).border);
        const padding = inline(declared(app, "dialog .dialog-body", viewport).padding);
        const content = dialogWidth - 2 * border - 2 * padding;
        const side = declared(app, open ? ".docs-review" : ".docs-review.collapsed", viewport);
        const rowNow = declared(app, ".docs-main", viewport);
        assert.equal(rowNow["grid-template-columns"], "minmax(0, 1fr) auto", `at ${viewport} px the panel is beside the reader`);
        const inside = content - px(rowNow.gap) - px(side.width) - 2 * px(declared(app, ".docs-frame", viewport).border);
        const what = `at ${viewport} px${fullScreen ? ", full screen" : ""}, the panel ${open ? "open" : "collapsed"}`;
        assert.ok(listBeside(inside), `${what}, the reader is ${inside} px wide: its list goes above the document`);
      }
    }
  }
  console.log("ok: the reader fills the Documents dialog with its list beside it at 1024, 1440 and 1920 px");
}

const sections = { page, stylesheet };
assert.ok(sections[section], `unknown section ${section}`);
(async () => sections[section]())().catch((err) => {
  console.error(err);
  process.exit(1);
});
