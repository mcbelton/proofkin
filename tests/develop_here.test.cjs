// Cases for This agent under the Develop tab's Runs on (ui/develop.js, #1813), run by
// tests/ui.rs: as the agent says in `here` of GET /api/develop/sessions, This agent is listed
// first and chosen when the profile is signed in to Copilot or Claude, whether or not this
// agent serves tasks with it, with Model and Reasoning listing what the profile's account
// offers; when it isn't signed in, This agent is listed but can't be chosen, and says why and
// the sign-in command; Codex alone isn't offered; the peers are listed as before; Reasoning's
// first choice names where its default comes from (#2332). The page is
// ui/index.html's markup, app.js's own helpers and ui/models.js's model picker on the small
// fake page of tests/fake-page.cjs, with the agent played by a fake fetch.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the agent and its peers ----------
const gpt = { id: "gpt-5.5", vendor: "OpenAI", efforts: ["low", "medium", "high"] };
const sonnet = { id: "claude-sonnet-5.5", vendor: "Anthropic", efforts: ["low", "medium"] };
const signIn = "proofkin auth login copilot --profile boss";
// A lead on this agent, as the agent says: with the profile's Copilot sign-in, though this
// agent serves no tasks; or not, with why and the sign-in command.
const signedIn = {
  available: true, providers: ["copilot"], provider: "copilot",
  models: { copilot: { default: "gpt-5.5" } }, offers: { copilot: [gpt, sonnet] },
  model_lists: { listing: [], list_errors: {} },
};
const notSignedIn = {
  available: false, providers: [], provider: null,
  why: "profile 'boss' isn't signed in to Copilot or Claude, so a lead can't run on this agent: sign it in, or run the lead on a peer",
  sign_in: signIn,
};
const worker = { name: "worker", capabilities: ["copilot"], availability: {}, paused: false };
// The peers a lead may run on, as the agent lists them: `gone` ran a session, and is offline.
const leadPeers = [
  { name: "gone", providers: ["copilot"], folders: [], state: "offline" },
  { name: "worker", providers: ["copilot"], folders: [{ name: "docs", repo: "acme/docs" }], state: "ready" },
];
let listed = { sessions: [], limits: { sessions: 20 }, here: signedIn, peers: leadPeers };
const settings = { settings: { turns_per_day: 200, turn_minutes: 20, tool_calls: 30 }, turns_today: 0 };
const requests = [];
const routes = {
  "GET /api/develop/sessions": () => ({ body: listed }),
  "GET /api/develop/settings": () => ({ body: settings }),
};

// ---------- the page ----------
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
  localStorage: { getItem: () => null, setItem() {} },
  STATUS_TEXT: { running: "Running", done: "Done" },
  state: {
    // This agent serves no tasks (no --providers): its own lists have no models.
    me: { providers: [], model_lists: { listing: [] }, models: {}, offers: {} },
    peers: [worker],
    tasks: [],
  },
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
  providerLabel: (p) => ({ copilot: "Copilot", claude: "Claude", codex: "Codex" })[p] ?? p,
  planSuggestions: () => ({ on() {} }),
  chatRefs: () => ({}),
  updateComposer() {},
  submitComposer() {},
});
for (const file of ["models.js", "develop.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const D = vm.runInContext("({ developState, developComposer, developSend, developLead, loadDevelop, initDevelop })", sandbox);

mount(index, "div", 'class="segmented" role="radiogroup" aria-label="Send as"');
mount(index, "section", 'id="develop-pane"');
mount(index, "div", 'class="develop-view" id="develop-view"');
mount(index, "label", 'for="develop-input"');
mount(index, "textarea", 'id="develop-input"');
const editor = new Element("section");
editor.id = "plan-editor-page";
document.body.append(editor);
D.initDevelop();

const choices = (id) => $(id).querySelectorAll("option").map((o) => [o.value, o.textContent, o.disabled]);
const values = (id) => $(id).querySelectorAll("option").map((o) => o.value);
const hint = () => ($("#develop-where-why").hidden ? null : $("#develop-where-why").textContent);
const json = (value) => JSON.parse(JSON.stringify(value));
/** The page with what the agent says now: the lead settings of a new session. */
const shown = async (here, peers = leadPeers, me = {}) => {
  listed = { ...listed, here, peers };
  Object.assign(sandbox.state.me, me);
  await D.loadDevelop();
  await fire($("#develop-new"), "click");
  return D.developComposer(true);
};

async function thisAgentIsFirstAndChosenWhenSignedIn() {
  assert.equal(await shown(signedIn), "");
  assert.deepEqual(choices("#develop-provider"), [["copilot", "Copilot", false]]);
  assert.deepEqual(choices("#develop-where"), [
    ["local", "This agent", false], ["gone", "gone (offline)", true], ["worker", "worker", false],
  ], "This agent first, though it serves no tasks; the peers as before");
  assert.equal($("#develop-where").value, "local");
  assert.equal(hint(), null);
  // Model and Reasoning: what the profile's account offers, its default first.
  assert.deepEqual(values("#develop-model"), ["", "claude-sonnet-5.5", "*other*"]);
  assert.equal(choices("#develop-model")[0][1], "gpt-5.5 (default)");
  assert.deepEqual(values("#develop-effort").filter(Boolean), ["low", "medium", "high"]);
  $("#develop-model").value = "claude-sonnet-5.5";
  await fire($("#develop-model"), "change");
  assert.deepEqual(values("#develop-effort").filter(Boolean), ["low", "medium"]);

  // Chosen whatever the page chose before: a new session's lead with no other choice runs here.
  const lead = json(D.developLead({ provider: "", where: "", here: signedIn, local: [], peers: leadPeers, known: [], repos: [] }));
  assert.equal(lead.provider, "copilot");
  assert.equal(lead.where, "local");
  assert.equal(lead.peer, null);

  // Sending starts the session on this agent: no peer.
  routes["POST /api/develop/sessions"] = () => ({ body: { id: "s1", title: "Q", folder: "web", provider: "copilot", messages: [], mode: "ask_first" } });
  routes["POST /api/develop/sessions/s1/messages"] = routes["POST /api/develop/sessions"];
  routes["GET /api/develop/sessions/s1?limit=20"] = routes["POST /api/develop/sessions"];
  requests.length = 0;
  await D.developSend("Where is issue 7?");
  const made = requests.find((r) => r.method === "POST" && r.path === "/api/develop/sessions");
  assert.equal(made.body.peer, undefined);
  assert.equal(made.body.provider, "copilot");
  assert.equal(made.body.folder, "web");
  delete routes["GET /api/develop/sessions/s1?limit=20"];
  listed = { ...listed, sessions: [] };
}

async function thisAgentIsUnavailableWithTheSignInCommandWhenNot() {
  const why = `Profile 'boss' isn't signed in to Copilot or Claude, so a lead can't run on this agent: sign it in, or run the lead on a peer. To sign it in to Copilot, run: ${signIn}`;
  // A peer runs Copilot: This agent is listed, marked and not chosen; the peer is.
  assert.equal(await shown(notSignedIn), "");
  assert.deepEqual(choices("#develop-provider"), [["copilot", "Copilot", false]]);
  assert.deepEqual(choices("#develop-where"), [
    ["local", "This agent (not signed in)", true], ["gone", "gone (offline)", true], ["worker", "worker", false],
  ]);
  assert.equal($("#develop-where").value, "worker");
  assert.equal($("#develop-where").querySelector('option[value="local"]').getAttribute("title"), why);
  assert.equal(hint(), why, "Runs on says why, with the sign-in command");
  assert.equal($("#develop-folder").value, "docs");

  // No peer: still listed, and Send says why, with the command.
  assert.equal(await shown(notSignedIn, []), why);
  assert.deepEqual(choices("#develop-provider"), []);
  assert.deepEqual(choices("#develop-where"), [["", "None ready", false], ["local", "This agent (not signed in)", true]]);
  assert.equal($("#develop-where").value, "");
  assert.equal(hint(), why);
}

async function codexAloneIsntOffered() {
  // This agent serves Codex tasks and the profile is signed in to Codex alone: the agent says
  // a lead can't run here. Codex is listed and can't be chosen, as before.
  const why = await shown(notSignedIn, [], { providers: ["codex"] });
  assert.match(why, new RegExp(`${signIn}$`));
  assert.deepEqual(choices("#develop-provider"), [
    ["codex", "Codex (a lead reads through the lead tools, which Codex tasks can't use here)", true],
  ]);
  assert.deepEqual(choices("#develop-where"), [["", "None ready", false], ["local", "This agent (not signed in)", true]]);
  // With a peer that runs Copilot, the lead runs there.
  assert.equal(await shown(notSignedIn, leadPeers, { providers: ["codex"] }), "");
  assert.equal($("#develop-provider").value, "copilot");
  assert.equal($("#develop-where").value, "worker");
}

async function reasoningNamesWhereItsDefaultComesFrom() {
  // Reasoning's first choice says where the lead's reasoning comes from when the session asks for
  // none (#2332): the model's own while this agent's Models settings set no effort, this agent's
  // default once they do (the nearest the model takes, for one that doesn't take it), and on a
  // peer, the peer's.
  assert.equal(await shown(signedIn, leadPeers, { providers: [] }), "");
  $("#develop-where").value = "local";
  await fire($("#develop-where"), "change");
  assert.equal(choices("#develop-effort")[0][1], "The model's own default");
  const high = { ...signedIn, models: { copilot: { default: "gpt-5.5", effort: "high" } } };
  assert.equal(await shown(high), "");
  assert.equal($("#develop-where").value, "local");
  assert.equal(choices("#develop-effort")[0][1], "high (this agent's default)");
  $("#develop-model").value = "claude-sonnet-5.5";
  await fire($("#develop-model"), "change");
  assert.equal(choices("#develop-effort")[0][1], "medium (nearest to this agent's default, high)");
  Object.assign(worker, { models: { copilot: { effort: "low" } }, offers: { copilot: [gpt, sonnet] } });
  $("#develop-where").value = "worker";
  await fire($("#develop-where"), "change");
  assert.equal(choices("#develop-effort")[0][1], "low (worker's default)");
}

(async () => {
  await thisAgentIsFirstAndChosenWhenSignedIn();
  await thisAgentIsUnavailableWithTheSignInCommandWhenNot();
  await codexAloneIsntOffered();
  await reasoningNamesWhereItsDefaultComesFrom();
  console.log("ok: Runs on lists This agent first and chooses it when the profile is signed in, and marks it with the sign-in command when not; Codex alone isn't offered; the peers are listed as before; Reasoning names where its default comes from");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
