// Cases for how the Documents dialog's reader loads its documents (#1403), run by tests/ui.rs in
// node, a section each:
// - `page`: on the fake page of tests/fake-page.cjs, with ui/index.html's dialog, ui/docs.js and
//   app.js's own helpers, Show documents puts a progress state in the reader's place at once,
//   before the agent answers; the frame loads under it, out of sight, and shows in its place
//   once it has loaded. A failure puts back what was shown, with the server's error, and an
//   answer that comes after the dialog closed is dropped;
// - `reader`: ui/docs-reader.js, as the sandbox runs it, draws the first document at once and
//   its diagrams only after the page has loaded and the browser has had a turn; each other
//   document is drawn when it is opened from the list, not before.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const source = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
const section = process.argv[2];
const settle = () => new Promise((resolve) => setImmediate(resolve));

async function page() {
  const store = new Map();
  // Answers the request in flight: the agent takes its time until the test says.
  let answer = null;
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
    fetch: (p, options = {}) => new Promise((resolve) => {
      assert.equal(`${options.method} ${p}`, "POST /api/documents");
      answer = ({ status = 200, body }) => resolve({ ok: status < 400, status, statusText: "", json: async () => body });
    }),
    github: { repos: [] },
    state: { me: { shares: [{ name: "notes" }] }, runs: [], projects: [] },
    console,
  };
  loadApp(sandbox);
  Object.assign(sandbox, { showAuthError: () => assert.fail("the agent refused the page's token") });
  vm.runInContext(source("docs.js"), sandbox, { filename: "docs.js" });
  const docsView = vm.runInContext("docsView", sandbox);
  mount(source("index.html"), "dialog", 'id="docs-dialog"');
  const docsOpen = new Element("button");
  docsOpen.id = "docs-open";
  document.body.append(docsOpen);
  docsView.init();

  const box = () => $("#docs-loading");
  const frame = () => $("#docs-frame");
  const loadingFrame = () => frame().className.split(/\s+/).includes("loading");
  const asked = async () => {
    for (let i = 0; i < 100 && !answer; i += 1) await settle();
    assert.ok(answer, "the request went out");
  };
  const documents = Array.from({ length: 25 }, (_, i) => (i ? `docs/part-${i}.md` : "README.md"));

  await fire(docsOpen, "click");
  assert.ok(box().hidden && frame().hidden, "nothing to show yet");

  // Show documents: the reader's place says so at once, before the agent answers.
  answer = null;
  const shown = fire($("#docs-form"), "submit");
  assert.ok(!box().hidden);
  assert.ok($("#docs-main").contains(box()), "in the reader's place");
  assert.equal(box().getAttribute("role"), "status");
  assert.equal($("#docs-loading-text").textContent, "Reading the documents…");
  assert.ok(!$("#docs-submit").disabled && $("#docs-submit").getAttribute("aria-disabled") === "true",
    "busy, it keeps its focus (#2670)");
  assert.equal($("#docs-submit").textContent, "Opening…");

  // The answer: the frame loads the reader under the progress, out of sight, while the
  // progress says the first document is on its way.
  await asked();
  answer({ body: { url: "/preview/cap/", source: "octo/app at main", documents, review: false, findings: [] } });
  await shown;
  assert.equal($("#docs-status").textContent, "25 documents of octo/app at main");
  assert.ok(!box().hidden);
  assert.equal($("#docs-loading-text").textContent, "Showing the first of 25 documents…");
  assert.equal(frame().src, "/preview/cap/#theme=light");
  assert.ok(!frame().hidden && loadingFrame());
  assert.equal(frame().getAttribute("aria-busy"), "true");
  assert.ok(!$("#docs-submit").disabled && !$("#docs-submit").hasAttribute("aria-disabled"));
  assert.equal($("#docs-submit").textContent, "Show documents");
  assert.equal(frame().getAttribute("sandbox"), "allow-scripts", "the sandbox stays as it was");

  // Loaded, the reader shows its first document in the progress's place, and takes the focus.
  await fire(frame(), "load");
  assert.ok(box().hidden);
  assert.ok(!loadingFrame());
  assert.equal(frame().getAttribute("aria-busy"), null);
  assert.equal(document.activeElement, frame());
  // A later load (the frame following the theme) changes nothing and leaves the focus alone.
  $("#docs-source").focus();
  await fire(frame(), "load");
  assert.ok(box().hidden);
  assert.equal(document.activeElement, $("#docs-source"));

  // Other documents: the ones shown make way at once; when they fail to show, the ones shown
  // come back with the server's error.
  answer = null;
  const failed = fire($("#docs-form"), "submit");
  assert.ok(!box().hidden && loadingFrame());
  assert.equal($("#docs-loading-text").textContent, "Reading the documents…");
  await asked();
  answer({ status: 404, body: { error: "this agent shares no folder 'notes'" } });
  await failed;
  assert.ok(box().hidden && !loadingFrame() && !frame().hidden);
  assert.equal($("#docs-error").textContent, "this agent shares no folder 'notes'");

  // Closed while the agent reads them, the documents don't show when the answer comes.
  answer = null;
  const dropped = fire($("#docs-form"), "submit");
  await asked();
  $("#docs-dialog").close();
  answer({ body: { url: "/preview/late/", source: "shared folder notes", documents, review: false, findings: [] } });
  await dropped;
  assert.ok(box().hidden && frame().hidden);
  assert.ok(!String(frame().src).includes("/preview/late/"));
  await fire(docsOpen, "click");
  assert.equal($("#docs-status").textContent, "");
  assert.ok(!$("#docs-submit").disabled && !$("#docs-submit").hasAttribute("aria-disabled"));
  assert.equal($("#docs-submit").textContent, "Show documents");

  // The progress takes the reader's cell, over the frame, which loads out of sight.
  const css = source("app.css");
  assert.match(css, /\.docs-loading \{\s*grid-column: 1; grid-row: 1;/);
  assert.match(css, /\.docs-loading\[hidden\] \{ display: none; \}/);
  assert.match(css, /\.docs-frame\.loading \{ visibility: hidden; \}/);
  console.log("ok: Show documents shows the reader's progress at once, until the frame has loaded");
}

async function reader() {
  // The sandbox's page as it runs the reader: still loading (its deferred scripts run before it
  // has loaded), with timers the test runs.
  const timers = [];
  const listeners = new Map();
  const context = vm.createContext({
    document, console,
    setTimeout: (fn) => timers.push(fn),
    addEventListener: (type, fn) => listeners.set(type, [...(listeners.get(type) ?? []), fn]),
  });
  vm.runInContext(source("markdown.js"), context, { filename: "markdown.js" });
  vm.runInContext(source("docs-reader.js"), context, { filename: "docs-reader.js" });
  const docsReader = vm.runInContext("docsReader", context);
  // Each document drawn, as the reader asks ui/markdown.js to draw it.
  const rendered = [];
  const markdown = context.renderMarkdown;
  context.renderMarkdown = (text, refs) => {
    rendered.push(text);
    return markdown(text, refs);
  };
  const drawn = [];
  const renderer = {
    async render(code) {
      drawn.push(code);
      return new Element("svg");
    },
  };
  const documents = [
    { path: "README.md", text: "# Read me\n\nStart here.\n\n```mermaid\nflowchart LR\n  A --> B\n```\n" },
    { path: "design/architecture.md", text: "# Architecture\n\nThe parts and how they talk." },
    { path: "spec/SPEC.md", text: "# Spec\n\nUS-1: a member adds an item." },
  ];
  const texts = documents.map((d) => d.text);
  document.readyState = "interactive";
  const root = new Element("div");
  document.body.append(root);
  const view = docsReader.start(root, { title: "Wishlist", source: "shared folder app", documents }, { renderer });

  // At once, the first document only: its text shows, and the list names every document.
  assert.deepEqual(rendered, [texts[0]]);
  assert.equal(view.current.path, "README.md");
  assert.ok(root.querySelector("#doc").textContent.includes("Start here."));
  assert.deepEqual(root.querySelectorAll(".doc-link").map((b) => b.getAttribute("data-path")),
    ["README.md", "design/architecture.md", "spec/SPEC.md"]);
  assert.deepEqual(root.querySelectorAll(".doc-link-title").map((t) => t.textContent), ["Read me", "Architecture", "Spec"]);

  // Its diagram says it is on its way, and draws only once the page has loaded (the page that
  // opened the reader shows it then) and the browser has had a turn.
  const diagram = view.shown.diagrams[0];
  assert.equal(diagram.canvas.textContent, "Drawing the diagram…");
  await settle();
  assert.deepEqual(drawn, []);
  assert.equal(timers.length, 0);
  for (const fn of listeners.get("load") ?? []) fn();
  await settle();
  assert.deepEqual(drawn, [], "a turn after the page has loaded");
  for (const fn of timers.splice(0)) fn();
  await view.shown.drawn;
  assert.deepEqual(drawn, ["flowchart LR\n  A --> B"]);
  assert.equal(diagram.canvas.children[0].localName, "svg");
  assert.deepEqual(rendered, [texts[0]], "the others are still not drawn");

  // Another document is drawn when it is opened from the list, and only then.
  document.readyState = "complete";
  await fire(root.querySelector('.doc-link[data-path="spec/SPEC.md"]'), "click");
  assert.deepEqual(rendered, [texts[0], texts[2]]);
  assert.equal(view.current.path, "spec/SPEC.md");
  assert.equal(root.querySelector('[aria-current="page"]').getAttribute("data-path"), "spec/SPEC.md");
  assert.ok(root.querySelector("#doc").textContent.includes("US-1: a member adds an item."));
  // Search reads the documents' text without drawing them.
  assert.deepEqual(Array.from(view.search("talk"), (r) => r.doc.path), ["design/architecture.md"]);
  assert.deepEqual(rendered, [texts[0], texts[2]], "the architecture isn't drawn until it is opened");
  console.log("ok: the reader draws the first document at once, its diagrams after, the others when opened");
}

const sections = { page, reader };
assert.ok(sections[section], `unknown section ${section}`);
(async () => sections[section]())().catch((err) => {
  console.error(err);
  process.exit(1);
});
