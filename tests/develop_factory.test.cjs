// Cases for the Lead's agent suggestions (ui/develop-factory.js, #3047), run by tests/ui.rs:
// Suggest an agent for this work asks the Factory for the agent that fits the session's work, by
// its reuse rules (#3046); the card in the conversation shows the release picked, what it covers
// and why, and Use… asks first, then shows the plan step with Open in the Factory; when several
// may fit, it lists them with their gaps, each usable one with its own Use…, which names the
// agent, and offers a draft too; with no agent that fits, it offers a draft prefilled from the
// goal, which Create draft… creates by the name typed in its dialog only once sent, keeping the
// name on a refusal; Dismiss answers it as dismissed, the focus staying on it while it goes. The
// conversation's messages stay as they were. The page is ui/index.html's markup and app.js's own
// helpers on the small fake page of tests/fake-page.cjs, with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// In a suggestion's card, querySelectorAll answers as a browser's does: a NodeList, which has
// no array methods such as find or map.
const querySelectorAll = Element.prototype.querySelectorAll;
Element.prototype.querySelectorAll = function (selector) {
  const found = querySelectorAll.call(this, selector);
  const inCard = this.className?.split(/\s+/).includes("develop-factory-item") || this.closest?.(".develop-factory-item");
  if (!inCard) return found;
  for (const method of ["find", "filter", "map", "some", "every", "reduce", "at", "findIndex", "includes"]) {
    Object.defineProperty(found, method, { value: undefined });
  }
  return found;
};
const all = (root, selector) => [...root.querySelectorAll(selector)];

// ---------- the page ----------
const requests = [];
let routes = {};
// The answer the agent holds back until the test lets it go.
let held = null;
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    if (held) await held.promise;
    const { status = 200, body } = route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  localStorage: { getItem: () => null, setItem() {} },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot"], model_lists: { listing: [] }, models: {}, offers: {} }, peers: [], tasks: [] },
  github: { repos: [{ name: "proofkin", slug: "mcbelton/proofkin" }] },
  tracker: { linked: false },
  composerBusy: false,
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }), note: (text) => sandbox.el("div", { class: "md", text }) },
  mdPreview: { attach() {}, boxOf: () => new Element("div") },
  CHAT_SUGGEST_SOURCES: {},
  setTimeout, clearTimeout, console,
};
loadApp(sandbox);
// What the confirm dialog was asked, and its answers in turn.
const asked = [];
const answers = [];
// Where Open in the Factory went: the agent, the tab, and the button it was opened from.
const opened = [];
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: () => assert.fail("a suggestion's errors show inline, never in a toast"),
  stamp: (ms) => `T${ms}`,
  providerLabel: (p) => ({ copilot: "Copilot" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  updateComposer() {},
  submitComposer() {},
  confirmDialog: async (options) => {
    asked.push(options);
    assert.ok(answers.length, `nothing answers ${options.title}`);
    return answers.shift();
  },
  openFactoryAgent: (name, opener, tab) => opened.push({ name, tab, opener }),
});
for (const file of ["models.js", "develop.js", "develop-factory.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const D = vm.runInContext("({ developShow, developState, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
mount(index, "dialog", 'id="develop-factory-dialog"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();
// As the page guards its dialogs (app.js's init).
sandbox.guardDialog($("#develop-factory-dialog"));

// ---------- the agent's session ----------
const owner = (text, at) => ({ role: "owner", text, at_ms: at });
const lead = (text, at) => ({ role: "lead", text, at_ms: at });
const GOAL = "Analyze the quarterly reports and flag risks.";
const MESSAGES = [owner(GOAL, 300), lead("I can help with that.", 400)];
const view = (factory, more = {}) => ({
  id: "s1", title: "Quarterly reports", folder: "proofkin", provider: "copilot", model: "gpt-5.5", effort: "high",
  created_ms: 100, updated_ms: 200, mode: "ask", messages: MESSAGES, turn: null, usage: null, waiting: null,
  follow: null, ...(factory ? { factory } : {}), ...more,
});
const FIT = {
  agent: "fin-analyst", version: "1.2.0", title: "Financial analyst", purpose: "Analyze financial reports.",
  standing: "usable", usable: true,
  covered: [{ need: "Analyze the quarterly reports and flag risks", by: "R1 and R2", pass_rate: 100 }],
  evaluation: "e-1", evaluated_here: true, pass_rate: 100, cases: 4,
  why: "fin-analyst 1.2.0 covers your goal by R1 and R2; its release passed evaluation e-1 here, 100% of its 4 cases' runs passing.",
};
const AGENT = { kind: "agent", ...FIT };
const DRAFT = {
  kind: "draft", name: "analyze-quarterly-reports", title: "Analyze quarterly reports",
  purpose: GOAL, requirements: [{ id: "R1", text: GOAL }],
};
const SUMMARIZER = {
  ...FIT, agent: "summarizer", version: "2.0.0", title: "Summarizer", purpose: "Summarize reports.",
  covered: [], gaps: [{ need: "Analyze the quarterly reports and flag risks", why: "only in part: nothing it says covers flag, risks" }],
  why: "summarizer 2.0.0 covers none of your goal's 1 needs in full; its release passed evaluation e-2 here, 90% of its 3 cases' runs passing.",
};
const IMPORTED = {
  ...FIT, agent: "risk-reader", version: "0.3.0", title: "risk-reader", purpose: "", standing: "needs-evaluation", usable: false,
  notes: ["evaluate it here before it is used (proofkin factory evaluate risk-reader), or accept bob's report on purpose"],
  why: "risk-reader 0.3.0 covers your goal by R1; its release rests on report e-3, not an evaluation here.",
};
const CHOICE = { kind: "choice", agents: [{ ...FIT, gaps: [{ need: "x", why: "it asks for read-only access, less than full access" }] }, SUMMARIZER, IMPORTED], draft: DRAFT };
const suggestion = (id, offer, outcome = { state: "shown" }) => ({ id, at_ms: 500, offer, outcome });
const SUGGEST = "POST /api/develop/sessions/s1/factory";

const feed = $("#develop-feed");
const card = () => feed.querySelector(".develop-factory-card");
const button = (root, text) => all(root, "button").find((b) => b.textContent === text);
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const tick = () => new Promise((resolve) => setImmediate(resolve));
/** A part's facts: each term with what its description says. */
const facts = (root) => all(root, ".develop-facts dt").map((dt) => [dt.textContent, words(dt.nextElementSibling)]);
/** The conversation's messages as drawn, without the suggestion. */
const messages = () => feed.children.filter((c) => !c.getAttribute("data-key")?.startsWith("factory:")).map(words);

async function suggestCases() {
  // A new session with nothing said has nothing to match: no Suggest.
  D.developShow(view(null, { messages: [] }));
  assert.ok($("#develop-factory").hidden, "no message: nothing to suggest for");
  D.developShow(view(null));
  assert.ok(!$("#develop-factory").hidden);
  const drawn = messages();
  assert.equal(drawn.length, 2);

  // The agent can't match yet: its words, inline, and the button as it was.
  routes = { [SUGGEST]: () => ({ status: 400, body: { error: "there is no work to match yet: describe it in a message, or send it as goal" } }) };
  await fire($("#develop-factory-suggest"), "click");
  assert.equal($("#develop-factory-error").textContent,
    "Couldn't suggest an agent: there is no work to match yet: describe it in a message, or send it as goal");
  assert.equal($("#develop-factory-suggest").textContent, "Suggest an agent for this work");
  assert.equal($("#develop-factory-suggest").getAttribute("aria-disabled"), null);

  // It asks without a goal of its own (the latest message is the work), and is busy meanwhile.
  routes = { [SUGGEST]: () => ({ body: view({ suggestion: suggestion("f1", AGENT) }) }) };
  const before = requests.length;
  const going = fire($("#develop-factory-suggest"), "click");
  assert.equal($("#develop-factory-suggest").textContent, "Looking for an agent…");
  assert.equal($("#develop-factory-suggest").getAttribute("aria-disabled"), "true");
  await going;
  assert.deepEqual(requests.slice(before).map((r) => [r.method, r.path, r.body]), [["POST", "/api/develop/sessions/s1/factory", {}]]);
  assert.equal($("#develop-factory-error").textContent, "");
  assert.deepEqual(messages(), drawn, "the conversation stays as it was");
  assert.equal(document.activeElement, $("#develop-factory-f1-h"), "the card's heading has the focus");
}

async function reuseCases() {
  // The release picked: its name, release, what it covers and why, after the message it was
  // asked from.
  D.developShow(view({ suggestion: suggestion("f1", AGENT) }));
  const shown = card();
  assert.equal(words(shown.querySelector("h3")), "A Factory agent fits this work");
  assert.deepEqual(facts(shown), [
    ["Agent", "Financial analyst (fin-analyst)"],
    ["Release", "1.2.0"],
    ["What it is for", "Analyze financial reports."],
    ["Why it fits", AGENT.why],
    ["What it covers", "Analyze the quarterly reports and flag risks: R1 and R2 (100% of its runs passed)"],
  ]);
  assert.equal(feed.children.at(-1).getAttribute("data-key"), "factory:f1", "it comes after the messages said before it");
  const use = button(shown, "Use fin-analyst 1.2.0…");
  assert.match(use.className, /\bprimary\b/);
  assert.ok(button(shown, "Dismiss"));

  // Use… asks first; Cancel sends nothing.
  const before = requests.length;
  answers.push(false);
  await fire(use, "click");
  assert.equal(asked.at(-1).title, "Use fin-analyst 1.2.0 for this work?");
  assert.equal(asked.at(-1).confirm, "Use fin-analyst 1.2.0");
  assert.match(asked.at(-1).body, /grants no access, and releases or deploys nothing/);
  assert.equal(requests.length, before, "cancelled, nothing is sent");

  // A refusal shows in the agent's words, with what to do next, on the card.
  routes = { "POST /api/develop/sessions/s1/factory/use": () => ({ status: 409, body: { error: "fin-analyst's active release is now 1.3.0, not 1.2.0: ask for a new suggestion" } }) };
  answers.push(true);
  await fire(button(card(), "Use fin-analyst 1.2.0…"), "click");
  assert.equal(card().querySelector(".form-error").textContent,
    "Using fin-analyst 1.2.0 failed: fin-analyst's active release is now 1.3.0, not 1.2.0: ask for a new suggestion");
  assert.equal(card().querySelector(".form-error").getAttribute("role"), "alert");

  // Confirmed, it sends the confirmation (no agent: the one picked) and shows the release
  // chosen, its plan step, and a link to the agent's releases in the Factory, which has the focus.
  const used = suggestion("f1", AGENT, { state: "used", agent: "fin-analyst", version: "1.2.0", at_ms: 900 });
  routes = { "POST /api/develop/sessions/s1/factory/use": () => ({ body: {
    session: view({ suggestion: used }), agent: "fin-analyst", version: "1.2.0", step: "agent=fin-analyst@1.2.0",
  } }) };
  answers.push(true);
  await fire(button(card(), "Use fin-analyst 1.2.0…"), "click");
  assert.deepEqual(requests.at(-1).body, { suggestion: "f1", confirm: true });
  const done = card();
  assert.equal(words(done.querySelector("h3")), "You chose fin-analyst 1.2.0 for this work");
  assert.match(words(done), /You chose release 1\.2\.0 of fin-analyst · T900/);
  assert.equal(done.querySelector("code").textContent, "agent=fin-analyst@1.2.0");
  assert.equal(done.querySelectorAll(".develop-actions button").length, 1, "nothing left to answer");
  const open = button(done, "Open fin-analyst in the Factory");
  assert.equal(document.activeElement, open);
  await fire(open, "click");
  assert.deepEqual(opened.map(({ name, tab }) => [name, tab]), [["fin-analyst", "releases"]]);
  assert.equal(opened[0].opener, open);
  assert.deepEqual(messages().length, 2, "the conversation stays as it was");
}

async function choiceCases() {
  // Several may fit: each with what it covers and doesn't, and what stands before its use; a
  // Use… only on those that may be used now, and the draft too.
  D.developShow(view({ suggestion: suggestion("f4", CHOICE) }));
  const shown = card();
  assert.equal(words(shown.querySelector("h3")), "Factory agents may fit this work: choose one");
  const candidates = all(shown, ".develop-factory-candidate");
  assert.deepEqual(candidates.map((c) => words(c.querySelector("h4"))),
    ["Financial analyst (fin-analyst) 1.2.0", "Summarizer (summarizer) 2.0.0", "risk-reader 0.3.0"]);
  assert.deepEqual(facts(candidates[1]).map(([term]) => term), ["What it is for", "Why it fits", "What it doesn't cover"]);
  assert.match(words(candidates[1]), /only in part: nothing it says covers flag, risks/);
  assert.deepEqual(facts(candidates[2]).at(-1), ["Before it can be used", IMPORTED.notes[0]]);
  assert.equal(all(candidates[2], "button").length, 0, "an import not evaluated here can't be used");
  assert.ok(button(shown, "Create draft…"), "a new agent instead");
  assert.match(words(shown), /None was picked/);

  // Using one names it, after asking.
  const used = suggestion("f4", CHOICE, { state: "used", agent: "summarizer", version: "2.0.0", at_ms: 920 });
  routes = { "POST /api/develop/sessions/s1/factory/use": () => ({ body: {
    session: view({ suggestion: used }), agent: "summarizer", version: "2.0.0", step: "agent=summarizer@2.0.0",
  } }) };
  answers.push(true);
  await fire(button(candidates[1], "Use summarizer 2.0.0…"), "click");
  assert.equal(asked.at(-1).title, "Use summarizer 2.0.0 for this work?");
  assert.deepEqual(requests.at(-1).body, { suggestion: "f4", confirm: true, agent: "summarizer" });
  const done = card();
  assert.equal(words(done.querySelector("h3")), "You chose summarizer 2.0.0 for this work");
  assert.equal(done.querySelector("code").textContent, "agent=summarizer@2.0.0");
  assert.ok(button(done, "Open summarizer in the Factory"));
}

async function draftCases() {
  // No agent fits: a draft prefilled from the goal.
  D.developShow(view({ suggestion: suggestion("f2", DRAFT) }));
  const shown = card();
  assert.equal(words(shown.querySelector("h3")), "No Factory agent fits this work");
  assert.deepEqual(facts(shown), [
    ["Name", "analyze-quarterly-reports"],
    ["What it is for", GOAL],
    ["What it must do", `R1: ${GOAL}`],
  ]);
  const create = button(shown, "Create draft…");
  const dialog = $("#develop-factory-dialog");
  const askedBefore = asked.length;

  // Create draft… opens the dialog with the name prefilled; Cancel closes it, sending nothing.
  const before = requests.length;
  await fire(create, "click");
  assert.ok(dialog.open);
  assert.equal($("#develop-factory-name").value, "analyze-quarterly-reports");
  assert.equal(document.activeElement, $("#develop-factory-name"));
  assert.equal($("#develop-factory-purpose").textContent, GOAL);
  assert.deepEqual($("#develop-factory-requirements").children.map(words), [GOAL]);
  await fire($("#develop-factory-cancel"), "click");
  assert.ok(!dialog.open);
  assert.equal(requests.length, before, "cancelled, nothing is created");
  assert.equal(document.activeElement, create);

  // A name the factory has: the agent's words inline, the name kept and marked.
  await fire(create, "click");
  routes = { "POST /api/develop/sessions/s1/factory/draft": () => ({ status: 409, body: { error: "'quarterly' is already another agent or draft of the factory: pick another name and send it as name" } }) };
  $("#develop-factory-name").value = "quarterly";
  await fire($("#develop-factory-name"), "input");
  await fire($("#develop-factory-form"), "submit");
  assert.deepEqual(requests.at(-1).body, { suggestion: "f2", confirm: true, name: "quarterly" });
  assert.ok(dialog.open);
  assert.equal($("#develop-factory-dialog-error").textContent,
    "Creating the draft failed: 'quarterly' is already another agent or draft of the factory: pick another name and send it as name");
  assert.equal($("#develop-factory-name").value, "quarterly");
  assert.equal($("#develop-factory-name").getAttribute("aria-invalid"), "true");
  assert.equal($("#develop-factory-submit").textContent, "Create draft");

  // Created: the dialog closes, and the card shows the draft, what is left to write and a link.
  const drafted = suggestion("f2", DRAFT, { state: "drafted", name: "quarterly-risks", at_ms: 950 });
  routes = { "POST /api/develop/sessions/s1/factory/draft": () => ({ status: 201, body: {
    session: view({ suggestion: drafted }), name: "quarterly-risks", draft: "/api/factory/drafts/quarterly-risks",
    problems: [{ code: "no_cases", error: true, message: "It has no eval cases.", fix: "Write at least one case." }],
  } }) };
  $("#develop-factory-name").value = "quarterly-risks";
  await fire($("#develop-factory-name"), "input");
  await fire($("#develop-factory-form"), "submit");
  assert.deepEqual(requests.at(-1).body, { suggestion: "f2", confirm: true, name: "quarterly-risks" });
  assert.ok(!dialog.open);
  const done = card();
  assert.equal(words(done.querySelector("h3")), "You created draft quarterly-risks");
  assert.match(words(done), /Draft quarterly-risks is in your Factory · T950/);
  assert.match(words(done), /It has no eval cases\. Write at least one case\./);
  const open = button(done, "Open quarterly-risks in the Factory");
  assert.equal(document.activeElement, open);
  await fire(open, "click");
  assert.deepEqual(opened.at(-1).name, "quarterly-risks");
  assert.deepEqual(opened.at(-1).tab, "overview");
  assert.equal(asked.length, askedBefore, "Create draft asks in its own dialog, nothing more");
}

async function dismissCases() {
  D.developShow(view({ suggestion: suggestion("f3", AGENT) }));
  const before = requests.length;
  const askedBefore = asked.length;
  const dismissed = suggestion("f3", AGENT, { state: "dismissed", at_ms: 990 });
  routes = { "POST /api/develop/sessions/s1/factory/dismiss": () => ({ body: view({ suggestion: dismissed, dismissed: ["fin-analyst"] }) }) };
  // While its answer is on its way, the card is drawn again busy, and the focus stays on it.
  let release;
  held = { promise: new Promise((resolve) => (release = resolve)) };
  const dismiss = button(card(), "Dismiss");
  dismiss.focus();
  const going = fire(dismiss, "click");
  await tick();
  const busy = button(card(), "Dismissing…");
  assert.ok(busy, "it says it is dismissing");
  assert.equal(document.activeElement, busy, "the focus stays on the button");
  held = null;
  release();
  await going;
  assert.deepEqual(requests.slice(before).map((r) => [r.path, r.body]), [["/api/develop/sessions/s1/factory/dismiss", { suggestion: "f3" }]]);
  assert.equal(asked.length, askedBefore, "dismissing asks nothing");
  const done = card();
  assert.equal(words(done.querySelector("h3")), "You dismissed this suggestion");
  assert.match(done.className, /\brejected\b/);
  assert.match(words(done), /fin-analyst isn't suggested again in this session/);
  assert.equal(done.querySelectorAll("button").length, 0);
  assert.equal(document.activeElement, done.querySelector("h3"));
  assert.equal(messages().length, 2, "the conversation stays as it was");
  // Suggest stays, for other work.
  assert.ok(!$("#develop-factory").hidden);
}

async function otherSessionCases() {
  // Another session opened while one's answer is on its way: its card is held meanwhile, and
  // let go once the answer comes.
  D.developShow(view({ suggestion: suggestion("f5", AGENT) }));
  routes = { "POST /api/develop/sessions/s1/factory/dismiss": () => ({ body: view({ suggestion: suggestion("f5", AGENT, { state: "dismissed", at_ms: 995 }) }) }) };
  let release;
  held = { promise: new Promise((resolve) => (release = resolve)) };
  const going = fire(button(card(), "Dismiss"), "click");
  await tick();
  D.developShow(view({ suggestion: suggestion("f6", AGENT) }, { id: "s2" }));
  assert.equal(button(card(), "Dismiss").getAttribute("aria-disabled"), "true", "held while the other answer is on its way");
  held = null;
  release();
  await going;
  assert.equal(D.developState.open.id, "s2");
  assert.equal(button(card(), "Dismiss").getAttribute("aria-disabled"), null, "let go once it came");
  assert.equal(button(card(), "Dismiss").getAttribute("data-busy"), null);
}

(async () => {
  await suggestCases();
  await reuseCases();
  await choiceCases();
  await draftCases();
  await dismissCases();
  await otherSessionCases();
  await tick();
  console.log("ok: develop factory suggestions");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
