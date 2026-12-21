// Cases for each turn's cost line on the Develop tab (ui/develop.js, with app.js's usageText
// and premiumText), run by tests/ui.rs: beside the tokens in and out, what a premium request
// is for the turn's model (its multiplier, or that Proofkin doesn't know it) and the
// session's total so far, as the agent's session view gives them. The page is
// ui/index.html's markup, app.js's own helpers and ui/models.js's model picker on the small
// fake page of tests/fake-page.cjs, with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the agent ----------
const session = (more) => ({
  id: "s1", title: "A question", folder: "proofkin", provider: "copilot", model: "claude-opus-5.5", effort: "high",
  created_ms: 10, updated_ms: 20, mode: "ask_first", messages: [], turn: null, usage: null, waiting: null,
  follow: null, ...more,
});
const owner = (text, at_ms) => ({ role: "owner", text, at_ms });
const routes = {
  "GET /api/develop/sessions": () => ({ body: { sessions: [], limits: { sessions: 20 }, peers: [] } }),
  "GET /api/develop/settings": () => ({
    body: { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 0 },
  }),
};

// ---------- the page ----------
const boxes = new Map();
const sandbox = {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const method = options.method ?? "GET";
    const route = routes[`${method} ${p}`];
    assert.ok(route, `no answer for ${method} ${p}`);
    const { status = 200, body } = route();
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  localStorage: { getItem: () => null, setItem() {} },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: { me: { providers: ["copilot", "claude"], model_lists: { listing: [] }, models: {}, offers: {} }, peers: [], tasks: [] },
  github: { repos: [{ name: "proofkin", slug: "mcbelton/proofkin" }] },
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
const D = vm.runInContext("({ developOpen, loadDevelop, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

/** Each message's line above it, as the feed shows it. */
async function linesOf(view) {
  routes[`GET /api/develop/sessions/${view.id}?limit=20`] = () => ({ body: view });
  await D.developOpen(view.id);
  return $("#develop-feed").querySelectorAll(".develop-msg .meta").map((meta) => meta.textContent);
}

async function aCopilotTurnSaysItsModelsMultiplierAndTheSessionTotal() {
  await D.loadDevelop();
  const lines = await linesOf(session({
    messages: [
      owner("What does the parser do?", 100),
      {
        role: "lead", text: "It reads plans.", at_ms: 200, model: "claude-opus-5.5 (high reasoning)",
        usage: { input_tokens: 12345, cached_input_tokens: 10000, output_tokens: 678, premium_requests: 3 },
        cost: {
          session: { input_tokens: 12345, cached_input_tokens: 10000, output_tokens: 678, premium_requests: 3 },
          premium: { model: "claude-opus-5.5", multiplier: 3 },
        },
      },
      owner("And with a smaller model?", 300),
      {
        role: "lead", text: "The same.", at_ms: 400, model: "gpt-5.5-mini",
        usage: { input_tokens: 2000, output_tokens: 50, premium_requests: 0.33 },
        cost: {
          session: { input_tokens: 14345, output_tokens: 728, premium_requests: 3.33 },
          premium: { model: "gpt-5.5-mini", multiplier: 0.33 },
        },
      },
      {
        role: "lead", text: "Once more, on one Proofkin has no price for.", at_ms: 500, model: "gpt-6-preview",
        usage: { input_tokens: 1000, output_tokens: 20, premium_requests: 1 },
        cost: {
          session: { input_tokens: 15345, output_tokens: 748, premium_requests: 4.33 },
          premium: { model: "gpt-6-preview", multiplier: null },
        },
      },
    ],
  }));
  assert.deepEqual(lines, [
    "You · T100",
    "Lead · T200 · claude-opus-5.5 (high reasoning) · 12,345 tokens in (10,000 cached), 678 tokens out, "
      + "3 premium requests · each request to claude-opus-5.5 counts as 3 premium requests "
      + "· session total so far: 3 premium requests",
    "You · T300",
    "Lead · T400 · gpt-5.5-mini · 2,000 tokens in, 50 tokens out, 0.33 premium requests "
      + "· each request to gpt-5.5-mini counts as 0.33 premium requests · session total so far: 3.33 premium requests",
    "Lead · T500 · gpt-6-preview · 1,000 tokens in, 20 tokens out, 1 premium request "
      + "· Proofkin doesn't know how many premium requests a request to gpt-6-preview counts as "
      + "· session total so far: 4.33 premium requests",
  ].reverse());
}

async function aTurnOnTheDefaultModelOrOnClaudeSaysOnlyWhatIsKnown() {
  // The provider named no model and the session none: still not guessed.
  const stopped = await linesOf(session({
    id: "s2", model: null,
    messages: [{
      role: "lead", text: "It stopped.", at_ms: 200, ended: "failed",
      usage: { input_tokens: 1000, output_tokens: 10 },
      cost: { session: { input_tokens: 1000, output_tokens: 10 }, premium: { model: null, multiplier: null } },
    }],
  }));
  assert.equal(stopped[0], "Lead · T200 · 1,000 tokens in, 10 tokens out "
    + "· Proofkin doesn't know how many premium requests a request to the default model counts as "
    + "· session total so far: 1,000 tokens in, 10 tokens out");

  // Claude has no premium requests: its turns' cost, and the session's.
  const claude = await linesOf(session({
    id: "s3", provider: "claude",
    messages: [{
      role: "lead", text: "Done.", at_ms: 200, model: "claude-opus-5.5",
      usage: { input_tokens: 1000, output_tokens: 50, cost_usd: 0.25 },
      cost: { session: { input_tokens: 3000, output_tokens: 150, cost_usd: 0.75 } },
    }],
  }));
  assert.equal(claude[0],
    "Lead · T200 · claude-opus-5.5 · 1,000 tokens in, 50 tokens out, $0.25 · session total so far: $0.75");
}

(async () => {
  await aCopilotTurnSaysItsModelsMultiplierAndTheSessionTotal();
  await aTurnOnTheDefaultModelOrOnClaudeSaysOnlyWhatIsKnown();
  console.log("ok: each Develop turn's cost line says its model's premium request multiplier, or that it isn't known, and the session's total so far");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
