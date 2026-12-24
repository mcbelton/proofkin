// Cases for a model's review of the documents (#1041), run by tests/ui.rs on the small fake
// page of tests/fake-page.cjs:
// - in the documents sandbox (ui/docs-reader.js), each finding of review/ai-review.md shows
//   beside its document, with its severity, where it is and its suggestion;
// - on the page (ui/docs.js, with app.js's own $, el, api and playbook fill step), the
//   findings are listed to pick: Improve fills in the improve-docs playbook with the picked
//   ones and the checks of their documents, and Review with a model fills in review-docs.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, newEvent } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const source = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = source("index.html");

const settle = async () => {
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

// The findings as the server sends them (docs_review::Finding::json).
const finding = (id, severity, document, place, title, suggestion, checks, product = false) => ({
  id, title, severity, document, place, suggestion, product, checks,
  named: `${id} (${severity}, ${document} › ${place}): ${title}. Suggestion: ${suggestion}${product ? " The product should change." : ""}`,
});
const findings = [
  finding("F1", "inconsistent", "design/architecture.md", "Components", "The diagram has a cache the code doesn't",
    "Take the cache out of the components diagram.", ["design:arch"]),
  finding("F2", "unclear", "design/workflows.md", "See my items", "Who sees the list is unclear",
    "Say that only the list's owner sees it.", ["design:arch"]),
  finding("F3", "missing", "spec/SPEC.md", "Acceptance criteria", "No criterion for an empty list",
    "Show a sentence when the list is empty.", ["spec:spec"], true),
];

(async () => {
  // ---------- the reader, in the documents sandbox ----------
  const context = vm.createContext({ document, console });
  vm.runInContext(source("markdown.js"), context);
  vm.runInContext(source("docs-reader.js"), context);
  const docsReader = vm.runInContext("docsReader", context);
  const root = new Element("div");
  document.body.append(root);
  const view = docsReader.start(root, {
    title: "Wishlist",
    source: "shared folder app",
    documents: [
      { path: "README.md", text: "# Wishlist\n\nSee the design." },
      { path: "design/architecture.md", text: "# Architecture\n\n## Context\n\nText.\n\n## Components\n\nA cache." },
      { path: "design/workflows.md", text: "# Workflows\n\n## See my items\n\nText." },
      { path: "spec/SPEC.md", text: "# Spec\n\n## Acceptance criteria\n\nText." },
      { path: "review/ai-review.md", text: "# Wishlist: review of the documents\n\n## Findings" },
    ],
    review: "review/ai-review.md",
    // One more that isn't a finding (no suggestion): it doesn't show.
    findings: [...findings, { id: "F9", title: "x", severity: "wrong", document: "README.md", place: "" }],
  }, { renderer: null });

  // The tree says how many findings each document has; the review has them all.
  const badge = (p) => root.querySelector(`.doc-link[data-path="${p}"]`).querySelector(".doc-link-findings")?.textContent;
  assert.equal(badge("design/architecture.md"), "1 review finding");
  assert.equal(badge("spec/SPEC.md"), "1 review finding");
  assert.equal(badge("review/ai-review.md"), "3 review findings");
  assert.equal(badge("README.md"), undefined);

  // The README has none: no findings beside it.
  const box = root.querySelector(".reader-findings");
  assert.equal(view.current.path, "README.md");
  assert.ok(box.hidden);

  // Beside its document: the severity, where it is, the suggestion, and a way to the section.
  view.open(view.search("cache")[0].doc);
  assert.ok(!box.hidden);
  assert.equal(box.querySelector("#findings-head").textContent, "Review findings (1)");
  const [f1] = box.querySelectorAll("li.finding");
  assert.equal(f1.dataset.severity, "inconsistent");
  assert.equal(f1.querySelector(".finding-severity").textContent, "inconsistent");
  assert.ok(f1.textContent.includes("F1: The diagram has a cache the code doesn't"));
  assert.ok(f1.textContent.includes("Where: design/architecture.md › Components"));
  assert.ok(f1.textContent.includes("Suggestion: Take the cache out of the components diagram."));
  const go = f1.querySelector("button");
  assert.equal(go.textContent, "Go to the section");
  await fire(go, "click");
  assert.equal(document.activeElement.textContent, "Components");

  // A finding that says the product should change says so.
  view.open(view.search("acceptance")[0].doc);
  assert.ok(box.querySelector("li.finding").textContent.includes("the product should change"));

  // On the review itself: every finding, each opening its document.
  view.open(view.search("review of the documents")[0].doc);
  assert.equal(box.querySelectorAll("li.finding").length, 3);
  const openSpec = box.querySelectorAll("button").find((b) => b.textContent === "Open spec/SPEC.md");
  assert.ok(openSpec);
  await fire(openSpec, "click");
  assert.equal(view.current.path, "spec/SPEC.md");
  root.remove();

  // ---------- the page: pick the findings, then Improve ----------
  const requests = [];
  let answer = () => assert.fail("no request was expected");
  const sandbox = {
    document, Node, HTMLElement: Element,
    HTMLSelectElement: class {
      static [Symbol.hasInstance](x) {
        return x instanceof Element && x.localName === "select";
      }
    },
    Event: function Event(type) {
      return newEvent(type);
    },
    MutationObserver: class {
      observe() {}
    },
    localStorage: {
      items: new Map(),
      getItem(key) {
        return this.items.get(key) ?? null;
      },
      setItem(key, value) {
        this.items.set(key, String(value));
      },
    },
    signIn: Promise.resolve(), authLost: false, token: "token",
    SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
    fetch: async (p, options = {}) => {
      const request = { method: options.method ?? "GET", path: p, body: JSON.parse(options.body ?? "null") };
      requests.push(request);
      const { status = 200, body } = answer(request);
      return { ok: status < 400, status, statusText: "", json: async () => body };
    },
    github: { repos: [] },
    state: {
      mode: "task",
      me: { shares: [{ name: "app" }, { name: "notes" }] },
      peers: [{ name: "bob", capabilities: ["copilot"], shares: [{ name: "app", checks: [] }, { name: "data", checks: [] }] }],
      trusted: [{ name: "bob" }],
      squads: [],
      runs: [],
    },
    console,
  };
  loadApp(sandbox, ...["let playbooks", "const playbookPicker", "const CHECK_VARS", "const APPROVER_VARS",
    "const VAR_HELP", "const PLAYBOOK_VAR_HELP", "const NO_WORKER"].map(statement));
  Object.assign(sandbox, {
    showAuthError: () => assert.fail("the agent refused the page's token"),
    folderChoiceLabel: (s) => s.name,
    providerLabel: (p) => p,
  });
  vm.runInContext(source("docs.js"), sandbox, { filename: "docs.js" });
  vm.runInContext(`playbooks = ${JSON.stringify([
    { name: "review-docs", description: "Review documents with a model",
      vars: [{ name: "peer", default: null }, { name: "folder", default: null }, { name: "docs", default: "all" }] },
    { name: "improve-docs", description: "Improve documents from their review",
      vars: [{ name: "approver", default: "me" }, { name: "peer", default: null }, { name: "folder", default: null },
        { name: "findings", default: null }, { name: "checks", default: "design:arch,design:data" }] },
  ])};`, sandbox);
  const docsView = vm.runInContext("docsView", sandbox);
  const picker = vm.runInContext("playbookPicker", sandbox);

  mount(index, "dialog", 'id="docs-dialog"');
  mount(index, "dialog", 'id="playbook-dialog"');
  const composer = new Element("textarea");
  composer.id = "composer-input";
  const planMode = new Element("button");
  planMode.setAttribute("data-mode", "plan");
  planMode.click = () => { sandbox.state.mode = "plan"; };
  const docsOpen = new Element("button");
  docsOpen.id = "docs-open";
  document.body.append(composer, planMode, docsOpen);
  docsView.init();

  const documents = ["README.md", "design/architecture.md", "design/workflows.md", "spec/SPEC.md", "review/ai-review.md"];
  answer = ({ method, path: p }) => {
    assert.equal(`${method} ${p}`, "POST /api/documents");
    return { body: { url: "/preview/cap/", source: "shared folder app", documents, review: true, findings } };
  };
  docsView.open({ share: "app" });
  await settle();
  assert.deepEqual(requests.at(-1).body, { share: "app" });
  assert.ok(!$("#docs-review").hidden && !$("#docs-findings").hidden);
  // What to review: all, or one document (not the review itself).
  assert.deepEqual($("#docs-review-docs").querySelectorAll("option").map((o) => o.value),
    ["all", "README.md", "design/architecture.md", "design/workflows.md", "spec/SPEC.md"]);

  // Each finding is a checkbox with its severity, id and title; where it is and its suggestion
  // describe it.
  const boxes = () => $("#docs-findings-list").querySelectorAll("input");
  assert.equal(boxes().length, 3);
  const label = (i) => $("#docs-findings-list").querySelector(`label[for="docs-finding-${i}"]`);
  assert.equal(label(0).textContent, "inconsistent F1: The diagram has a cache the code doesn't");
  assert.equal(label(0).querySelector(".badge").className, "badge warn");
  const more = (i) => $(`#${boxes()[i].getAttribute("aria-describedby")}`).textContent;
  assert.equal(more(0), "design/architecture.md › Components · Suggestion: Take the cache out of the components diagram.");
  assert.ok(more(2).includes("spec/SPEC.md › Acceptance criteria · the product should change"));

  // Improve with nothing picked says what to do and opens nothing.
  await fire($("#docs-improve"), "click");
  assert.equal($("#docs-review-error").textContent, "Pick the findings to apply first.");
  assert.equal(document.activeElement, boxes()[0]);
  assert.ok($("#docs-dialog").open && !$("#playbook-dialog").open);

  // The picked findings fill in the improve-docs playbook: they are named, with the checks of
  // the documents they change, in plan mode; the documents' view makes way for it.
  boxes()[0].checked = true;
  boxes()[2].checked = true;
  await fire(boxes()[2], "change");
  assert.equal($("#docs-review-error").textContent, "");
  await fire($("#docs-improve"), "click");
  assert.ok(!$("#docs-dialog").open && $("#playbook-dialog").open);
  assert.equal(sandbox.state.mode, "plan");
  assert.equal(picker.name, "improve-docs");
  assert.equal(picker.step, "fill");
  assert.ok(!$("#playbook-step-fill").hidden && $("#playbook-step-pick").hidden);
  assert.equal($("#playbook-h").textContent, "improve-docs: who and where");
  assert.equal($("#pb-var-findings").value, `${findings[0].named}; ${findings[2].named}`);
  assert.ok(!$("#pb-var-findings").value.includes("F2"));
  assert.equal($("#pb-var-checks").value, "design:arch,spec:spec");
  assert.equal($("#pb-var-folder").value, "app", "the folder the documents came from");
  assert.equal($("#pb-var-approver").value, "me");
  assert.equal(document.activeElement, $("#pb-var-approver"));
  $("#playbook-dialog").close();

  // Review with a model: the chosen document, in the review-docs playbook.
  docsView.open({ share: "app" });
  await settle();
  $("#docs-review-docs").value = "design/architecture.md";
  await fire($("#docs-review-start"), "click");
  assert.equal(picker.name, "review-docs");
  assert.equal($("#pb-var-docs").value, "design/architecture.md");
  assert.equal($("#pb-var-peer").value, "bob");
  $("#playbook-dialog").close();

  // Pick all picks every finding.
  docsView.open({ share: "app" });
  await settle();
  assert.ok(boxes().every((b) => !b.checked), "a new view starts with none picked");
  await fire($("#docs-findings-all"), "click");
  assert.ok(boxes().every((b) => b.checked));

  // A folder the share doesn't have keeps the peer's own; findings without checks keep the
  // playbook's default checks.
  assert.deepEqual({ ...docsView.improveValues([{ named: "F1 (wrong, x.md): X. Suggestion: Y.", checks: [] }]) },
    { findings: "F1 (wrong, x.md): X. Suggestion: Y." });
  answer = () => ({ body: { url: "/preview/cap2/", source: "shared folder notes", documents, review: true, findings } });
  $("#docs-dialog").close();
  docsView.open({ share: "notes" });
  await settle();
  boxes()[1].checked = true;
  await fire($("#docs-improve"), "click");
  assert.equal($("#pb-var-folder").value, "app");
  assert.equal($("#pb-var-checks").value, "design:arch");
  $("#playbook-dialog").close();

  // Without a review there are no findings to pick, only the review to start.
  answer = () => ({ body: { url: "/preview/cap3/", source: "shared folder app", documents: ["README.md"], review: false, findings: [] } });
  docsView.open({ share: "app" });
  await settle();
  assert.ok(!$("#docs-review").hidden);
  assert.ok($("#docs-findings").hidden);

  // A review that can't be read says why, beside the documents, not that it has no findings.
  answer = () => ({ body: { url: "/preview/cap4/", source: "shared folder app", documents, review: true, findings: [], findings_error: "access denied" } });
  docsView.open({ share: "app" });
  await settle();
  assert.equal($("#docs-error").textContent, "");
  assert.ok(!$("#docs-frame").hidden && !$("#docs-findings").hidden && $("#docs-improve").hidden);
  assert.equal($("#docs-findings-list").textContent, "Couldn't read the findings of review/ai-review.md: access denied");

  // Nothing of the review is drawn as HTML on the page.
  assert.ok(!/innerHTML|outerHTML|insertAdjacentHTML/.test(source("docs.js")));
  console.log("ok: docs findings");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
