// Cases for the Develop tab putting the conversation first (ui/develop.js), run by
// tests/ui.rs: once a session has started, its lead settings fold into a one-line summary
// with Change, which opens them again (Changes, and the lead the session keeps); the help
// text is under an About disclosure, a short summary then a section card each for what a lead
// does, where it runs, its changes and its follow-through, in short bullets (#1849). The page
// is ui/index.html's markup, app.js's own helpers and ui/models.js's model picker on the small
// fake page of tests/fake-page.cjs, with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the agent and its peer ----------
const opus = { id: "claude-opus-5.5", vendor: "Anthropic", efforts: ["low", "medium", "high"] };
const office = {
  name: "belton-devbox-office", capabilities: ["copilot"], availability: {}, paused: false,
  models: { copilot: { default: "claude-opus-5.5" } }, offers: { copilot: [opus] },
};
const leadPeers = [{
  name: "belton-devbox-office", providers: ["copilot"], folders: [{ name: "proofkin", repo: "mcbelton/proofkin" }],
  state: "ready",
}];
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 0 };
const session = (more) => ({
  id: "s1", title: "A question", peer: "belton-devbox-office", folder: "proofkin", provider: "copilot",
  model: "claude-opus-5.5", effort: "high", created_ms: 10, updated_ms: 20, mode: "ask_first",
  messages: [], turn: null, usage: null, waiting: null, follow: null, ...more,
});
const requests = [];
const routes = {
  "GET /api/develop/sessions": () => ({ body: { sessions: [], limits: { sessions: 20 }, peers: leadPeers } }),
  "GET /api/develop/settings": () => ({ body: settings }),
};

// ---------- the page ----------
// The last session ran on belton-devbox-office: New session starts with its settings.
const stored = new Map([["proofkin-develop-lead", JSON.stringify({
  provider: "copilot", where: "belton-devbox-office", folder: "proofkin", model: "claude-opus-5.5", effort: "high",
  mode: "ask_first",
})]]);
const boxes = new Map();
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot"], model_lists: { listing: [] }, models: {}, offers: {} }, peers: [office], tasks: [] },
  github: { repos: [{ name: "web", slug: "acme/web" }] },
  tracker: { linked: false },
  composerBusy: false,
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }), note: (text) => sandbox.el("div", { class: "md", text }) },
  mdPreview: {
    attach() {},
    boxOf: (input) => {
      if (!boxes.has(input)) boxes.set(input, new Element("div"));
      return boxes.get(input);
    },
  },
  CHAT_SUGGEST_SOURCES: {},
  setTimeout, clearTimeout, console,
};
loadApp(sandbox);
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast() {},
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot", claude: "Claude" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  updateComposer() {},
  submitComposer() {},
});
for (const file of ["models.js", "develop.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const D = vm.runInContext("({ developComposer, developSend, developOpen, loadDevelop, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

const change = () => $("#develop-change");
const radios = () => document.querySelectorAll('input[name="develop-mode"]');
/** Whether `node` shows: neither it nor what holds it is hidden. */
const shown = (node) => {
  for (let n = node; n instanceof Element; n = n.parentNode) if (n.hidden) return false;
  return true;
};

async function theHelpIsUnderAbout() {
  await D.loadDevelop();
  assert.equal(D.developComposer(true), "");
  const about = $("#develop-about");
  assert.equal(about.localName, "details");
  assert.equal(about.querySelector("summary").textContent, "About");
  assert.ok(!about.open, "folded until the owner opens it");
  const hints = $("#develop-pane").querySelectorAll("[id]").filter((n) => n.id.endsWith("-hint"));
  // A field's own hint stays below it, as the forms rule has it; the rest is About's.
  const inField = (n) => Boolean(n.closest(".develop-field"));
  assert.deepEqual(hints.filter(inField).map((h) => h.id), ["develop-watch-runs-on-hint", "develop-watch-turns-hint"]);
  for (const hint of hints.filter(inField)) assert.ok(!about.contains(hint), `${hint.id} is below its field`);
  const help = hints.filter((n) => !inField(n));
  assert.deepEqual(help.map((h) => h.id), [
    "develop-session-hint", "develop-factory-hint", "develop-lead-hint", "develop-project-hint", "develop-mode-hint", "develop-follow-hint",
    "develop-watch-hint",
  ]);
  for (const hint of help) assert.ok(about.contains(hint), `${hint.id} is under About`);
  // The fields still name their help, as before.
  assert.equal($("#develop-folder").getAttribute("aria-describedby"), "develop-lead-hint");
  assert.equal(radios()[0].getAttribute("aria-describedby"), "develop-mode-hint");
  assert.equal($("#develop-follow-toggle").getAttribute("aria-describedby"), "develop-follow-hint");

  // About is a short summary, then a section card (#1849) for each of what a lead does, where
  // it runs, its changes and its follow-through, named by its heading: each holds its help, in
  // short bullets, under the ids its fields name.
  const summary = about.querySelector(".develop-about-summary");
  const sections = about.querySelectorAll("section");
  const inOrder = about.querySelectorAll("*");
  assert.ok(summary && inOrder.indexOf(summary) < inOrder.indexOf(sections[0]), "the summary comes first");
  assert.ok(summary.textContent.length <= 160, `a short summary: ${summary.textContent}`);
  const headingOf = (section) => document.getElementById(section.getAttribute("aria-labelledby"));
  assert.deepEqual(sections.map((s) => [s.matches(".form-section"), headingOf(s)?.localName, headingOf(s)?.textContent]), [
    [true, "h3", "What a lead does"],
    [true, "h3", "Where it runs"],
    [true, "h3", "Changes"],
    [true, "h3", "Follow-through"],
  ]);
  const holds = {
    "What a lead does": ["develop-session-hint", "develop-factory-hint"],
    "Where it runs": ["develop-lead-hint", "develop-project-hint"],
    Changes: ["develop-mode-hint"],
    "Follow-through": ["develop-follow-hint", "develop-watch-hint"],
  };
  for (const section of sections) {
    const name = headingOf(section).textContent;
    assert.ok(section.contains(headingOf(section)), `${name}: its own heading`);
    const hers = help.filter((h) => section.contains(h));
    assert.deepEqual(hers.map((h) => h.id), holds[name], `${name} holds its help`);
    for (const hint of hers) assert.ok(hint.querySelectorAll("li").length > 0, `${hint.id}: bullets`);
    assert.deepEqual(section.querySelectorAll("p"), [], `${name}: bullets, not paragraphs`);
  }
  for (const item of about.querySelectorAll("li")) assert.ok(item.textContent.length <= 120, `a short bullet: ${item.textContent}`);
  // A project's help (shown once the profile has one) and keeping watch's are parts with their own heading.
  assert.equal($("#develop-project-hint").querySelector("h4").textContent, "With a project");
  assert.equal($("#develop-watch-hint").querySelector("h4").textContent, "Keeping watch");
  // Where it runs names the lead's peer whole: a line never breaks at its hyphens.
  assert.ok($("#develop-lead-hint").querySelectorAll(".whole-word").some((w) => w.textContent === "belton-devbox-office"),
    "the peer's name is a whole word");
  // The pane's headings in order: its h2, then h3s and h4s, never skipping a level.
  const levels = $("#develop-pane").querySelectorAll("h1, h2, h3, h4, h5, h6").map((h) => Number(h.localName.slice(1)));
  assert.equal(levels[0], 2);
  levels.forEach((level, i) => assert.ok(i === 0 || level <= levels[i - 1] + 1, `headings in order: ${levels.join(", ")}`));
  // The keyboard as before: About's summary is the one thing in it to tab to.
  assert.deepEqual(about.querySelectorAll("a, button, input, select, textarea, [tabindex]").map((n) => n.localName), []);
}

async function theSettingsFoldIntoALineOnceASessionStarts() {
  // A new session: its settings, in full; no summary yet.
  assert.ok(shown($("#develop-lead")) && shown(radios()[0]));
  assert.ok($("#develop-summary").hidden);
  assert.equal($("#develop-where").value, "belton-devbox-office");

  // The first message starts it: its settings fold into a line, with Change.
  routes["POST /api/develop/sessions"] = () => ({ body: session() });
  routes["POST /api/develop/sessions/s1/messages"] = () => ({ body: session() });
  requests.length = 0;
  await D.developSend("What does the parser do?");
  assert.equal(requests[0].body.peer, "belton-devbox-office");
  assert.equal(requests[0].body.folder, "proofkin");
  assert.ok(shown($("#develop-summary")));
  assert.equal($("#develop-summary-text").textContent,
    "Copilot · belton-devbox-office · claude-opus-5.5 · high · proofkin · Ask me first");
  assert.equal($("#develop-summary-text").getAttribute("title"), $("#develop-summary-text").textContent,
    "the whole of it on hover too");
  assert.ok($("#develop-settings").hidden, "no Lead and no Changes under the line");
  assert.ok(!shown(radios()[0]));
  assert.equal(change().textContent, "Change");
  assert.equal(change().getAttribute("aria-expanded"), "false");
  assert.equal(change().getAttribute("aria-controls"), "develop-settings");
}

async function changeOpensTheSettingsAgain() {
  // Change: Changes, as the session has it, and the lead it keeps, in words.
  await fire(change(), "click");
  assert.equal(change().getAttribute("aria-expanded"), "true");
  assert.equal(change().textContent, "Done");
  assert.ok(shown(radios()[0]));
  assert.deepEqual(radios().map((r) => r.checked), [true, false]);
  assert.ok($("#develop-lead").hidden, "a session keeps its lead: no form to change it");
  assert.ok(shown($("#develop-lead-fixed")));
  assert.equal($("#develop-lead-fixed").textContent,
    "On belton-devbox-office · Copilot · claude-opus-5.5 · high reasoning · reads proofkin. A session keeps its lead: New session starts one with another.");

  // Act on its own is saved at once; the line says so, and the settings stay open.
  routes["POST /api/develop/sessions/s1/mode"] = (r) => ({ body: session({ mode: r.body.mode }) });
  radios()[1].checked = true;
  await fire(radios()[1], "change");
  assert.deepEqual(requests.at(-1).body, { mode: "on_its_own" });
  assert.equal($("#develop-summary-text").textContent,
    "Copilot · belton-devbox-office · claude-opus-5.5 · high · proofkin · Act on its own");
  assert.ok(shown(radios()[0]));
  assert.match($("#develop-mode-now").textContent, /acts on its own/);

  // Done folds them again.
  await fire(change(), "click");
  assert.ok($("#develop-settings").hidden);
  assert.equal(change().getAttribute("aria-expanded"), "false");
  assert.equal(change().textContent, "Change");

  // Another session opens folded, its line with the defaults it runs with; New session shows
  // the settings in full.
  await fire(change(), "click");
  routes["GET /api/develop/sessions/s2?limit=20"] = () => ({
    body: session({ id: "s2", peer: undefined, provider: "copilot", model: null, effort: null, folder: "web" }),
  });
  await fire($("#develop-sessions").querySelector('[data-session="s1"] .develop-item-open'), "click");
  assert.ok(shown(radios()[0]), "the same session: still open");
  await D.developOpen("s2");
  assert.ok($("#develop-settings").hidden, "another session: folded");
  assert.equal($("#develop-summary-text").textContent,
    "Copilot · This agent · default model · default reasoning · web · Ask me first");
  await fire($("#develop-new"), "click");
  assert.ok($("#develop-summary").hidden);
  assert.ok(shown($("#develop-lead")) && shown(radios()[0]));
}

(async () => {
  await theHelpIsUnderAbout();
  await theSettingsFoldIntoALineOnceASessionStarts();
  await changeOpensTheSettingsAgain();
  console.log("ok: once a Develop session starts its lead settings fold into a line, Change opens them again, and the help is under About, in sections of short bullets");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
